use crate::{
    providers::{ASSEMBLYAI_MODEL, ASSEMBLYAI_UNIVERSAL_2, Inference, Provider, Usage, Utterance},
    rate_limit, storage, voice,
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, RequestBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path, time::Duration};

const API: &str = "https://api.assemblyai.com/v2";

fn request_body(audio_url: &str, model: &str, language: &str) -> Value {
    let models = if model == ASSEMBLYAI_UNIVERSAL_2 {
        vec![model]
    } else {
        vec![model, ASSEMBLYAI_UNIVERSAL_2]
    };
    let mut body = json!({
        "audio_url": audio_url, "speech_models": models, "speaker_labels": true,
        "format_text": true, "punctuate": true,
    });
    let language = language.trim().to_ascii_lowercase();
    let code = match language.as_str() {
        "english" => Some("en"),
        "swahili" | "kiswahili" => Some("sw"),
        "french" => Some("fr"),
        "spanish" => Some("es"),
        "german" => Some("de"),
        "italian" => Some("it"),
        "portuguese" => Some("pt"),
        "arabic" => Some("ar"),
        "hindi" => Some("hi"),
        "russian" => Some("ru"),
        "japanese" => Some("ja"),
        "korean" => Some("ko"),
        "chinese" | "mandarin" => Some("zh"),
        other if other.len() == 2 && other.bytes().all(|b| b.is_ascii_lowercase()) => Some(other),
        _ => None,
    };
    if let Some(code) = code {
        body["language_code"] = json!(code);
    } else {
        body["language_detection"] = json!(true);
    }
    body
}

#[derive(Deserialize)]
struct Upload {
    upload_url: String,
}

#[derive(Deserialize)]
struct Job {
    id: String,
    status: Status,
    error: Option<String>,
    speech_model_used: Option<String>,
    audio_duration: Option<f64>,
    utterances: Option<Vec<Turn>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Queued,
    Processing,
    Completed,
    Error,
}

#[derive(Deserialize)]
struct Turn {
    start: u64,
    end: u64,
    speaker: String,
    text: String,
    #[serde(default)]
    words: Vec<Word>,
}

#[derive(Deserialize)]
struct Word {
    start: u64,
    end: u64,
    text: String,
}

fn utterances(turns: Vec<Turn>) -> Vec<Utterance> {
    let mut output = Vec::new();
    let mut cast = BTreeMap::new();
    let voices: Vec<_> = voice::ai_voice_names()
        .into_iter()
        .filter(|name| *name != "none")
        .collect();
    for turn in turns {
        let next = cast.len();
        let voice_hint = *cast
            .entry(turn.speaker.clone())
            .or_insert(voices[next % voices.len()]);
        let mut add = |start_ms, end_ms, text: String| {
            if end_ms > start_ms && !text.trim().is_empty() {
                output.push(Utterance {
                    start_ms,
                    end_ms,
                    speaker: turn.speaker.clone(),
                    text,
                    voice_profile: None,
                    voice_hint: None,
                    assigned_voice: Some(voice_hint.into()),
                });
            }
        };
        if turn.end.saturating_sub(turn.start) <= 15_000 || turn.words.is_empty() {
            add(turn.start, turn.end, turn.text);
            continue;
        }
        let mut start = 0;
        for (index, word) in turn.words.iter().enumerate() {
            let duration = word.end.saturating_sub(turn.words[start].start);
            let pause = turn
                .words
                .get(index + 1)
                .is_some_and(|next| next.start.saturating_sub(word.end) >= 500);
            if index + 1 == turn.words.len()
                || duration >= 15_000
                || (duration >= 4_000
                    && (pause || word.text.ends_with(['.', '!', '?', '。', '！', '？'])))
            {
                let text = turn.words[start..=index]
                    .iter()
                    .map(|word| word.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                add(turn.words[start].start, word.end, text);
                start = index + 1;
            }
        }
    }
    output
}

async fn request<T: serde::de::DeserializeOwned>(
    model: &str,
    template: RequestBuilder,
    project: Option<&Path>,
) -> Result<T> {
    rate_limit::send(Provider::Assemblyai, model, template, project)
        .await?
        .json()
        .await
        .context("Read AssemblyAI response")
}

pub(crate) async fn transcribe(
    client: &Client,
    project: Option<&Path>,
    model: &str,
    wav: &[u8],
    language: &str,
) -> Result<Inference<Vec<Utterance>>> {
    ensure!(
        matches!(model, ASSEMBLYAI_MODEL | ASSEMBLYAI_UNIVERSAL_2),
        "Choose an AssemblyAI transcription model in Models"
    );
    let key = Provider::Assemblyai
        .key()
        .context("Save your AssemblyAI API key in API Keys")?;
    let checkpoint = project.map(|path| {
        let hash = Sha256::new()
            .chain_update(model.as_bytes())
            .chain_update([0])
            .chain_update(language.as_bytes())
            .chain_update([0])
            .chain_update(wav)
            .finalize();
        path.join(".work").join(format!("assemblyai-{hash:x}.json"))
    });
    let saved = match checkpoint.as_deref() {
        Some(path) => storage::load_or_default::<Option<String>>(path)?,
        None => None,
    };
    let id = if let Some(id) = saved {
        id
    } else {
        let uploaded: Upload = request(
            model,
            client
                .post(format!("{API}/upload"))
                .header("authorization", &key)
                .header("content-type", "application/octet-stream")
                .body(wav.to_vec()),
            project,
        )
        .await?;
        let job: Job = request(
            model,
            client
                .post(format!("{API}/transcript"))
                .header("authorization", &key)
                .json(&request_body(&uploaded.upload_url, model, language)),
            project,
        )
        .await?;
        validate_id(&job.id)?;
        if let Some(path) = &checkpoint {
            storage::save(path, &Some(job.id.clone()))?;
        }
        job.id
    };
    validate_id(&id)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30 * 60);
    let url = format!("{API}/transcript/{id}");
    loop {
        let job: Job = request(
            model,
            client.get(&url).header("authorization", &key),
            project,
        )
        .await?;
        ensure!(
            job.id == id,
            "AssemblyAI returned a different transcription job"
        );
        match job.status {
            Status::Queued | Status::Processing => {
                ensure!(
                    tokio::time::Instant::now() < deadline,
                    "AssemblyAI is still transcribing. Resume to check the same job."
                );
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
            Status::Error => {
                if let Some(path) = &checkpoint {
                    storage::save(path, &Option::<String>::None)?;
                }
                bail!(
                    "AssemblyAI transcription failed: {}",
                    job.error
                        .unwrap_or_default()
                        .chars()
                        .take(300)
                        .collect::<String>()
                );
            }
            Status::Completed => {
                let used = job.speech_model_used.unwrap_or_else(|| model.into());
                let rate = match used.as_str() {
                    ASSEMBLYAI_MODEL => Some(0.23),
                    ASSEMBLYAI_UNIVERSAL_2 => Some(0.17),
                    _ => None,
                };
                let usage = Usage {
                    provider: Provider::Assemblyai,
                    model: used,
                    request_id: Some(id),
                    metrics: json!({ "audio_duration_seconds": job.audio_duration }),
                    received_at_ns: None,
                    stage: None,
                    estimated_usd: job
                        .audio_duration
                        .zip(rate)
                        .map(|(seconds, rate)| seconds * rate / 3600.0),
                };
                return Ok(Inference {
                    data: utterances(job.utterances.unwrap_or_default()),
                    usage,
                });
            }
        }
    }
}

fn validate_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 128
            && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "AssemblyAI returned an invalid transcription ID"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_latest_with_language_fallback_and_speaker_labels() {
        let auto = request_body("https://example.org/audio", ASSEMBLYAI_MODEL, "auto");
        assert_eq!(
            auto["speech_models"],
            json!([ASSEMBLYAI_MODEL, ASSEMBLYAI_UNIVERSAL_2])
        );
        assert_eq!(auto["speaker_labels"], true);
        assert_eq!(auto["language_detection"], true);
        let selected = request_body(
            "https://example.org/audio",
            ASSEMBLYAI_UNIVERSAL_2,
            "Kiswahili",
        );
        assert_eq!(selected["speech_models"], json!([ASSEMBLYAI_UNIVERSAL_2]));
        assert_eq!(selected["language_code"], "sw");
    }

    #[test]
    fn preserves_speaker_turns_and_gives_each_speaker_a_voice() -> Result<()> {
        let turns = serde_json::from_value(json!([
            {"start": 250, "end": 1000, "speaker": "A", "text": "Hello"},
            {"start": 1100, "end": 2000, "speaker": "B", "text": "Good morning"},
            {"start": 2100, "end": 2600, "speaker": "A", "text": "Welcome"}
        ]))?;
        let segments = utterances(turns);
        assert_eq!(
            (
                segments[1].speaker.as_str(),
                segments[1].start_ms,
                segments[1].end_ms
            ),
            ("B", 1100, 2000)
        );
        let lines: Vec<_> = segments
            .into_iter()
            .enumerate()
            .map(|(index, segment)| crate::project::Segment {
                id: index as u32 + 1,
                speaker: segment.speaker,
                text: segment.text,
                start_ms: segment.start_ms,
                end_ms: segment.end_ms,
                voice_profile: segment.voice_profile,
                voice_hint: segment.voice_hint,
                assigned_voice: segment.assigned_voice,
            })
            .collect();
        let casting = voice::assign(&lines, &crate::project::Speakers::default(), "Kore");
        assert_ne!(casting["A"].voice, casting["B"].voice);
        assert_eq!(lines[0].assigned_voice, lines[2].assigned_voice);
        Ok(())
    }
}
