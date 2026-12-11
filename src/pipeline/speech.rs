use super::*;
use crate::voice::VoiceMatch;

#[derive(Default, Serialize, Deserialize)]
struct SpeechResume {
    pending: bool,
    clips: BTreeMap<u32, SpeechClip>,
}

#[derive(Serialize, Deserialize)]
struct SpeechClip {
    input: String,
    cache: String,
    #[serde(default)]
    model_key: Option<String>,
}

struct SpeechInput {
    fingerprint: String,
    selected: String,
    legacy: String,
}

impl SpeechInput {
    fn new(id: u32, text: &str, voice: &str, language: &str, settings: &Settings) -> Result<Self> {
        let fingerprint = super::fingerprint(&(id, text, voice, language))?;
        let legacy = super::fingerprint(&(
            "speech-v1",
            id,
            text,
            voice,
            language,
            &settings.speech_model,
        ))?;
        let selected = match settings.speech_provider {
            Provider::Gemini => legacy.clone(),
            Provider::OpenRouter => super::fingerprint(&(
                "speech-openrouter-v1",
                &fingerprint,
                settings.speech_model(),
            ))?,
            Provider::Assemblyai => anyhow::bail!("AssemblyAI is available for transcription"),
            Provider::Byteplus => anyhow::bail!("BytePlus is available for soundtrack separation"),
        };
        Ok(Self {
            fingerprint,
            selected,
            legacy,
        })
    }
}

fn valid_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Serialize)]
pub struct VoiceTake {
    pub speed: Option<f64>,
    #[serde(skip)]
    pub(super) path: PathBuf,
    #[serde(skip)]
    key: String,
}

impl VoiceTake {
    pub fn current(&self) -> bool {
        self.speed.is_some()
    }
}

/// A missing entry has never been generated. An entry without a speed needs a new take.
pub fn voice_takes(
    path: &Path,
    project: &Project,
    transcript: &[Segment],
    translation: &Translation,
    casting: &BTreeMap<String, VoiceMatch>,
    settings: &Settings,
) -> Result<BTreeMap<u32, VoiceTake>> {
    let work = path.join(".work");
    let resume: SpeechResume = storage::load_or_default(&work.join("speech-resume.json"))?;
    let mut takes = BTreeMap::new();
    for line in transcript {
        let generated = path.join(format!("audio/generated/segment_{:03}.wav", line.id));
        let saved = resume.clips.get(&line.id);
        let mut take = VoiceTake {
            speed: None,
            path: generated.clone(),
            key: String::new(),
        };
        if let Some(entry) = current_translation(project, line, translation) {
            let input = SpeechInput::new(
                line.id,
                &entry.text,
                &casting[&line.speaker].voice,
                &project.target_language,
                settings,
            )?;
            let key = match saved {
                Some(clip) if clip.input == input.fingerprint && valid_key(&clip.cache) => {
                    Some(clip.cache.as_str())
                }
                // Projects predating the resume manifest still have content-addressed speech.
                None if work.join(format!("{}.wav", input.selected)).is_file() => {
                    Some(input.selected.as_str())
                }
                _ => None,
            };
            if let Some(key) = key {
                let cached = work.join(format!("{key}.wav"));
                if cached.is_file() {
                    take.path = cached;
                }
                if let Ok(reader) = hound::WavReader::open(&take.path) {
                    let samples = reader.duration();
                    let rate = reader.spec().sample_rate;
                    if samples > 0 && rate > 0 {
                        take.speed = Some(
                            (f64::from(samples) * 1000.0
                                / f64::from(rate)
                                / (line.end_ms - line.start_ms) as f64)
                                .max(1.0),
                        );
                        take.key = key.to_owned();
                    }
                }
            }
        }
        if take.current() || generated.is_file() || saved.is_some() {
            takes.insert(line.id, take);
        }
    }
    Ok(takes)
}

impl Job<'_> {
    pub(super) async fn synthesize(
        &mut self,
        project: &Project,
        transcript: &[Segment],
        translation: &Translation,
        settings: &Settings,
        inference: &impl InferenceEngine,
    ) -> Result<()> {
        let speakers = storage::load_or_default(&self.path.join("speakers.json"))?;
        let casting = crate::voice::assign(transcript, &speakers, &settings.default_voice);
        let manifest = self.path.join(".work/speech-resume.json");
        let mut resume: SpeechResume = storage::load_or_default(&manifest)?;
        let interrupted = resume.pending;
        let legacy_resume = self.legacy_speech_resume && !manifest.try_exists()?;
        resume.pending = true;
        storage::save(&manifest, &resume)?;
        self.checkpoint(Stage::Synthesizing, 0, transcript.len())?;
        for (index, line) in transcript.iter().enumerate() {
            let text = translated_text(translation, line)?;
            let voice = &casting[&line.speaker].voice;
            let input = SpeechInput::new(line.id, text, voice, &project.target_language, settings)?;
            let work = self.path.join(".work");
            let key = match resume.clips.get(&line.id) {
                Some(saved)
                    if saved.input == input.fingerprint
                        && valid_key(&saved.cache)
                        && (interrupted
                            || saved.model_key.as_ref().unwrap_or(&saved.cache)
                                == &input.selected)
                        && work.join(format!("{}.wav", saved.cache)).is_file() =>
                {
                    saved.cache.clone()
                }
                _ if legacy_resume && work.join(format!("{}.wav", input.legacy)).is_file() => {
                    input.legacy.clone()
                }
                _ => input.selected.clone(),
            };
            let previous_model = resume
                .clips
                .get(&line.id)
                .filter(|saved| saved.cache == key)
                .map(|saved| saved.model_key.as_ref().unwrap_or(&saved.cache).clone());
            let mut clip = self
                .generate(
                    line.id,
                    text,
                    voice,
                    &project.target_language,
                    input,
                    key,
                    inference,
                )
                .await?;
            if let Some(original_model) = previous_model {
                clip.model_key = Some(original_model);
            }
            resume.clips.insert(line.id, clip);
            storage::save(&manifest, &resume)?;
            self.checkpoint(Stage::Synthesizing, index + 1, transcript.len())?;
        }
        resume.pending = false;
        storage::save(&manifest, &resume)
    }

    async fn generate(
        &mut self,
        id: u32,
        text: &str,
        voice: &str,
        language: &str,
        input: SpeechInput,
        key: String,
        inference: &impl InferenceEngine,
    ) -> Result<SpeechClip> {
        let work = self.path.join(".work");
        let wav = work.join(format!("{key}.wav"));
        if !wav.try_exists()? {
            let scratch = tempfile::tempdir_in(&work)?;
            let pending = scratch.path().join("speech.wav");
            let response = inference.speak(text, language, voice).await;
            let reply = self
                .record_response(&key, CostStage::Dubbing, response)
                .with_context(|| format!("Generate speech for segment {id}"))?;
            match reply.data {
                Speech::Wav(bytes) => fs::write(&pending, bytes)?,
                Speech::Pcm { bytes, rate } => media::write_pcm_wav(&pending, &bytes, rate)?,
            }
            ensure!(
                hound::WavReader::open(&pending)?.duration() > 0,
                "Empty speech WAV for segment {id}"
            );
            fs::rename(pending, &wav)?;
        }
        storage::copy(&wav, &self.generated_audio(id))?;
        Ok(SpeechClip {
            input: input.fingerprint,
            model_key: Some(input.selected),
            cache: key,
        })
    }
}

pub async fn regenerate_line(
    path: &Path,
    id: u32,
    settings: &Settings,
    inference: &impl InferenceEngine,
) -> Result<()> {
    let _lock = project::lock(path)?;
    let project = project::open(path)?;
    let mut job = Job::open(path, None)?;
    let lines = job.saved_transcript(&project)?;
    let line = lines
        .iter()
        .find(|line| line.id == id)
        .context("Dialogue line was not found")?;
    let translation: Translation = storage::load(&path.join("translation.json"))?;
    let entry = current_translation(&project, line, &translation)
        .context("Translate the updated line first")?;
    let speakers = storage::load_or_default(&path.join("speakers.json"))?;
    let casting = crate::voice::assign(&lines, &speakers, &settings.default_voice);
    let voice = &casting[&line.speaker].voice;
    let input = SpeechInput::new(id, &entry.text, voice, &project.target_language, settings)?;
    let work = path.join(".work");
    let manifest = work.join("speech-resume.json");
    let mut resume: SpeechResume = storage::load_or_default(&manifest)?;
    let nonce = tempfile::tempdir_in(&work)?;
    let key = fingerprint(&("retake", &input.selected, nonce.path().file_name()))?;
    job.checkpoint(Stage::Synthesizing, 0, 1)?;
    let result = async {
        let clip = job
            .generate(
                id,
                &entry.text,
                voice,
                &project.target_language,
                input,
                key,
                inference,
            )
            .await?;
        resume.clips.insert(id, clip);
        storage::save(&manifest, &resume)?;
        let ready = lines
            .iter()
            .filter(|line| current_translation(&project, line, &translation).is_some())
            .count();
        let stage = if ready == lines.len() {
            Stage::TranslationReady
        } else {
            Stage::TranscriptReady
        };
        job.checkpoint(stage, ready, lines.len())
    }
    .await;
    job.finish(result)
}

pub async fn line_preview(
    path: &Path,
    id: u32,
    settings: &Settings,
    tools: &MediaTools,
) -> Result<PathBuf> {
    let _lock = project::lock(path)?;
    let project = project::open(path)?;
    let mut lines: Vec<Segment> = storage::load(&path.join("transcript.json"))?;
    project::validate_transcript(&mut lines, project.duration_ms)?;
    let line = lines
        .iter()
        .find(|line| line.id == id)
        .context("Dialogue line was not found")?;
    let translation = storage::load_or_default(&path.join("translation.json"))?;
    let speakers = storage::load_or_default(&path.join("speakers.json"))?;
    let casting = crate::voice::assign(&lines, &speakers, &settings.default_voice);
    let takes = voice_takes(
        path,
        &project,
        std::slice::from_ref(line),
        &translation,
        &casting,
        settings,
    )?;
    let take = takes
        .get(&id)
        .filter(|take| take.current())
        .context("Generate a current voice for this line first")?;
    let slot = line.end_ms - line.start_ms;
    let folder = path.join(".work/line-previews");
    fs::create_dir_all(&folder)?;
    let output = folder.join(format!("{}-{slot}.wav", take.key));
    if !output.is_file() {
        let staging = tempfile::tempdir_in(&folder)?;
        let aligned = staging.path().join("aligned.wav");
        media::align_speech(tools, &take.path, &aligned, slot).await?;
        fs::rename(aligned, &output)?;
    }
    Ok(output)
}
