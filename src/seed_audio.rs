use crate::{
    media::SAMPLE_RATE,
    providers::{Provider, Usage},
    rate_limit, storage,
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(crate) const FOLDER: &str = "seed-audio-1-5";
pub(crate) const BACKGROUND: &str = "music-and-effects.wav";
const MODEL: &str = "dola-seed-audio-1-5-261128";
const ENDPOINT: &str = "https://ark.ap-southeast.bytepluses.com/api/v3/contents/generations";
const RATE_PER_OUTPUT_MINUTE_USD: f64 = 0.05;
const CHUNK_MS: u64 = 240_000;
const PADDING_MS: u64 = 500;
const MIN_INPUT_MS: u64 = 2_100;
const MAX_INPUT_BYTES: u64 = 90_000_000;
const SAMPLE_RATE_PER_MS: u64 = SAMPLE_RATE as u64 / 1000;
const MAX_DOWNLOAD_BYTES: u64 = 128_000_000;
const PROMPT: &str = "Separate this recording into two synchronized tracks: all spoken dialogue in the first, and all original music, ambience, and sound effects together in the second. Preserve timing and leave silence where a track has no sound.";

pub(crate) struct SeedAudio {
    client: Client,
    offline: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Receipt {
    pub usage: Usage,
    background_url: Option<String>,
    expires: u64,
}

impl Receipt {
    pub fn downloadable(&self) -> bool {
        self.background_url.is_some() && self.expires > now().as_secs()
    }
}

impl SeedAudio {
    pub fn new(offline: bool) -> Result<Self> {
        Ok(Self {
            client: Client::builder()
                .timeout(Duration::from_secs(600))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            offline,
        })
    }

    fn require_online(&self) -> Result<()> {
        ensure!(
            !self.offline,
            "Seed Audio 1.5 needs internet for audio separation. Resume online or select BandIt."
        );
        Ok(())
    }

    pub async fn separate(&self, input: &Path, project: &Path) -> Result<Receipt> {
        self.require_online()?;
        let provider = Provider::Byteplus;
        let key = provider.key().context(
            "Save your BytePlus ModelArk key in API Keys and activate Seed Audio 1.5 in ModelArk",
        )?;
        let request = self
            .client
            .post(ENDPOINT)
            .bearer_auth(key)
            .json(&separation_body(input)?);
        let reply: Value = rate_limit::send(provider, MODEL, request, Some(project))
            .await?
            .json()
            .await
            .context("Read the Seed Audio 1.5 response")?;
        Ok(receipt(reply, now()))
    }

    pub async fn download(&self, receipt: &Receipt, output: &Path) -> Result<()> {
        self.require_online()?;
        let url = receipt
            .background_url
            .as_deref()
            .context("Seed Audio 1.5 did not return a single music-and-effects track")?;
        let url = Url::parse(url).context("Invalid Seed Audio 1.5 track URL")?;
        ensure!(
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url.domain().is_some_and(|host| {
                    [
                        ".volces.com",
                        ".bytepluses.com",
                        ".byteplus.com",
                        ".bytepluscdn.com",
                    ]
                    .iter()
                    .any(|&suffix| host.ends_with(suffix))
                }),
            "Seed Audio 1.5 returned a track URL outside BytePlus"
        );
        let mut response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Download the Seed Audio 1.5 soundtrack")?;
        ensure!(
            response.status().is_success(),
            "Download the Seed Audio 1.5 soundtrack returned HTTP {}",
            response.status()
        );
        ensure!(
            response.content_length().unwrap_or(0) <= MAX_DOWNLOAD_BYTES,
            "Seed Audio 1.5 track exceeds the download size limit"
        );
        let mut file = BufWriter::new(File::create(output)?);
        let mut received = 0_u64;
        while let Some(bytes) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            received += bytes.len() as u64;
            ensure!(
                received <= MAX_DOWNLOAD_BYTES,
                "Seed Audio 1.5 track exceeds the download size limit"
            );
            file.write_all(&bytes)?;
        }
        file.flush()?;
        Ok(())
    }
}

fn separation_body(input: &Path) -> Result<Value> {
    let format = input
        .extension()
        .and_then(|value| value.to_str())
        .filter(|value| matches!(*value, "mp3" | "wav"))
        .context("Seed Audio 1.5 expects a WAV or MP3 upload")?;
    let size = input.metadata()?.len();
    ensure!(
        size > 0 && size <= MAX_INPUT_BYTES,
        "Seed Audio 1.5 upload must be between 1 byte and 90 MB"
    );
    let audio = std::fs::read(input)?;
    Ok(json!({
        "model": MODEL,
        "content": [
            {"type": "text", "text": PROMPT},
            {"type": "audio_url", "role": "separate_audio", "audio_url": {
                "url": format!("data:audio/{format};base64,{}", STANDARD.encode(audio))
            }}
        ],
        "output_format": "wav",
        "audio_config": {"sample_rate": 44_100}
    }))
}

fn receipt(reply: Value, timestamp: Duration) -> Receipt {
    let metrics = reply["usage"].clone();
    let estimated_usd = metrics["duration_ms"]
        .as_u64()
        .map(|ms| ms as f64 / 60_000.0 * RATE_PER_OUTPUT_MINUTE_USD);
    let mut beds = reply
        .pointer("/content/audios")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|track| track["type"] != "speaker");
    let background_url = beds
        .next()
        .filter(|track| matches!(track["type"].as_str(), Some("composite" | "bgm" | "sfx")))
        .and_then(|track| track["url"].as_str());
    Receipt {
        usage: Usage {
            provider: Provider::Byteplus,
            model: MODEL.to_owned(),
            request_id: reply["id"].as_str().map(str::to_owned),
            metrics,
            received_at_ns: Some(timestamp.as_nanos().to_string()),
            stage: None,
            estimated_usd,
        },
        background_url: if beds.next().is_none() {
            background_url.map(str::to_owned)
        } else {
            None
        },
        expires: timestamp.as_secs() + 24 * 60 * 60,
    }
}

fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

pub(crate) struct Chunk {
    pub start_ms: u64,
    pub length_ms: u64,
}

impl Chunk {
    pub fn input_ms(&self) -> u64 {
        self.length_ms.max(MIN_INPUT_MS)
    }

    pub fn validate_download(&self, path: &Path) -> Result<()> {
        let wav = WavReader::open(path).context("Seed Audio 1.5 returned an invalid WAV")?;
        let duration_ms =
            u64::from(wav.duration()) * 1000 / u64::from(wav.spec().sample_rate.max(1));
        ensure!(
            duration_ms > 0 && duration_ms.abs_diff(self.input_ms()) <= 500,
            "Seed Audio 1.5 returned {duration_ms} ms for a {} ms chunk",
            self.input_ms()
        );
        Ok(())
    }
}

pub(crate) fn chunks(duration_ms: u64) -> Result<Vec<Chunk>> {
    ensure!(
        duration_ms > 0 && duration_ms < (u64::from(u32::MAX) - 64) / (SAMPLE_RATE_PER_MS * 8),
        "Video exceeds the Seed Audio soundtrack WAV size limit"
    );
    let step = duration_ms.div_ceil(duration_ms.div_ceil(CHUNK_MS));
    Ok((0..duration_ms)
        .step_by(step as usize)
        .map(|offset| {
            let start_ms = offset.saturating_sub(PADDING_MS);
            let end_ms = (offset + step + PADDING_MS).min(duration_ms);
            Chunk {
                start_ms,
                length_ms: end_ms - start_ms,
            }
        })
        .collect())
}

pub(crate) fn validate(path: &Path, duration_ms: u64) -> Result<()> {
    let wav = WavReader::open(path).context("Read the saved Seed Audio 1.5 soundtrack")?;
    let spec = wav.spec();
    ensure!(
        spec == output_spec() && u64::from(wav.duration()) == duration_ms * SAMPLE_RATE_PER_MS,
        "Saved Seed Audio 1.5 soundtrack has the wrong format or duration"
    );
    Ok(())
}

pub(crate) fn stitch(chunks: &[(Chunk, PathBuf)], target: &Path) -> Result<()> {
    storage::atomic_write(target, |file| {
        let mut writer = WavWriter::new(BufWriter::new(file), output_spec())?;
        let mut previous = Vec::<i16>::new();
        for (index, (chunk, path)) in chunks.iter().enumerate() {
            let mut wav = WavReader::open(path)?;
            let spec = wav.spec();
            let samples = (chunk.length_ms * SAMPLE_RATE_PER_MS * 2) as usize;
            ensure!(
                spec.sample_rate == SAMPLE_RATE
                    && spec.channels == 2
                    && spec.bits_per_sample == 16
                    && spec.sample_format == SampleFormat::Int
                    && u64::from(wav.duration()) * 2 >= samples as u64,
                "Cached Seed Audio 1.5 chunk has the wrong format or duration"
            );
            let overlap_ms = chunks.get(index + 1).map_or(0, |(next, _)| {
                chunk.start_ms + chunk.length_ms - next.start_ms
            });
            let trailing = (overlap_ms * SAMPLE_RATE_PER_MS * 2) as usize;
            let head = previous.len();
            let mut input = wav.samples::<i16>();
            for (sample_index, old) in previous.drain(..).enumerate() {
                let new = input
                    .next()
                    .context("Seed Audio 1.5 chunk ended during crossfade")??;
                let fraction = (sample_index / 2 + 1) as f32 / (head / 2 + 1) as f32;
                let value = f32::from(old) * (1.0 - fraction) + f32::from(new) * fraction;
                writer.write_sample(value / 32768.0)?;
            }
            for _ in head..(samples - trailing) {
                let sample = input.next().context("Seed Audio 1.5 chunk ended early")??;
                writer.write_sample(f32::from(sample) / 32768.0)?;
            }
            for _ in 0..trailing {
                previous.push(input.next().context("Seed Audio 1.5 chunk ended early")??);
            }
        }
        writer.finalize()?;
        Ok(())
    })
}

fn output_spec() -> WavSpec {
    WavSpec {
        channels: 2,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_only_separation_fields_and_the_correct_inline_media_type() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        for format in ["mp3", "wav"] {
            let input = scratch.path().join(format!("input.{format}"));
            std::fs::write(&input, [1, 2, 3])?;
            let request = separation_body(&input)?;
            assert_eq!(request["model"], MODEL);
            assert_eq!(request["content"].as_array().unwrap().len(), 2);
            assert_eq!(request["content"][1]["type"], "audio_url");
            assert_eq!(request["content"][1]["role"], "separate_audio");
            assert_eq!(
                request["content"][1]["audio_url"]["url"].as_str(),
                Some(format!("data:audio/{format};base64,AQID").as_str())
            );
            assert_eq!(request["output_format"], "wav");
            assert_eq!(request["audio_config"], json!({"sample_rate": 44100}));
        }
        Ok(())
    }
}
