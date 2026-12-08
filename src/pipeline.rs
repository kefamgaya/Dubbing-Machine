use crate::{
    cost::CostStage,
    mdx,
    media::{self, Clip},
    project::{self, Progress, Project, Segment, Speakers, Stage, TranslatedSegment, Translation},
    providers::{
        BanditDevice, Inference, InferenceEngine, Provider, ResponseError, SeparationModel,
        Settings, Speech, Usage, Utterance,
    },
    seed_audio::{self, Receipt, SeedAudio},
    separation::{Separator, Stems},
    storage,
    tools::MediaTools,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const CHUNK_MS: u64 = 90_000;

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Through {
    Transcript,
    Translation,
    Export,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ManualStage {
    Separate,
    Transcribe,
    Translate,
    Dub,
}

#[derive(Clone, Copy)]
pub enum RunMode {
    Through(Through),
    Only(ManualStage),
}

impl RunMode {
    pub fn needs_media(self) -> bool {
        !matches!(self, Self::Only(ManualStage::Translate))
    }
}

pub async fn run(
    path: &Path,
    settings: &Settings,
    inference: &impl InferenceEngine,
    mode: RunMode,
    media_tools: Option<&MediaTools>,
) -> Result<()> {
    run_with_refresh(path, settings, inference, mode, media_tools, false).await
}

pub async fn run_with_refresh(
    path: &Path,
    settings: &Settings,
    inference: &impl InferenceEngine,
    mode: RunMode,
    media_tools: Option<&MediaTools>,
    refresh: bool,
) -> Result<()> {
    let path = path.canonicalize()?;
    let _lock = project::lock(&path)?;
    let project = project::open(&path)?;
    let mut job = Job::open(&path, media_tools)?;
    let result = job
        .process(&project, settings, inference, mode, refresh)
        .await;
    job.finish(result)
}

pub async fn render(path: &Path, media_tools: &MediaTools) -> Result<()> {
    render_with_device(path, media_tools, BanditDevice::default()).await
}

pub async fn render_with_device(
    path: &Path,
    media_tools: &MediaTools,
    device: BanditDevice,
) -> Result<()> {
    render_with_settings(
        path,
        media_tools,
        &Settings {
            bandit_device: device,
            ..Settings::default()
        },
    )
    .await
}

pub async fn render_with_settings(
    path: &Path,
    media_tools: &MediaTools,
    settings: &Settings,
) -> Result<()> {
    let path = path.canonicalize()?;
    let _lock = project::lock(&path)?;
    let project = project::open(&path)?;
    let mut job = Job::open(&path, Some(media_tools))?;
    let result = job.render_saved(&project, settings).await;
    job.finish(result)
}

pub fn has_separated_soundtrack(path: &Path, model: SeparationModel) -> bool {
    let folder = soundtrack_cache(path, model);
    match model {
        SeparationModel::Bandit => {
            let stems = Stems::new(&folder);
            [stems.speech, stems.music, stems.effects]
                .iter()
                .all(|path| path.is_file())
        }
        SeparationModel::SeedAudio => folder.join(seed_audio::BACKGROUND).is_file(),
        _ => folder.join(mdx::BACKGROUND).is_file(),
    }
}

fn soundtrack_cache(path: &Path, model: SeparationModel) -> PathBuf {
    path.join("audio").join(match model {
        SeparationModel::Bandit => "bandit-v2",
        SeparationModel::SeedAudio => seed_audio::FOLDER,
        model => {
            mdx::model(model)
                .expect("MDX-Net model catalog entry")
                .folder
        }
    })
}

#[derive(Default, Serialize, Deserialize)]
struct SpeechResume {
    pending: bool,
    clips: BTreeMap<u32, SpeechClip>,
}

#[derive(Serialize, Deserialize)]
struct SpeechClip {
    input: String,
    cache: String,
}

struct Job<'a> {
    path: &'a Path,
    progress: Progress,
    legacy_speech_resume: bool,
    usage: BTreeMap<String, Usage>,
    tools: Option<&'a MediaTools>,
}

impl<'a> Job<'a> {
    fn open(path: &'a Path, tools: Option<&'a MediaTools>) -> Result<Self> {
        for directory in ["audio/generated", ".work", "subtitles", "exports"] {
            fs::create_dir_all(path.join(directory))?;
        }
        let progress: Progress = storage::load_or_default(&path.join("progress.json"))?;
        Ok(Self {
            path,
            tools,
            legacy_speech_resume: progress.stage == Stage::Synthesizing,
            progress,
            usage: storage::load_or_default(&path.join("usage.json"))?,
        })
    }

    async fn process(
        &mut self,
        project: &Project,
        settings: &Settings,
        inference: &impl InferenceEngine,
        mode: RunMode,
        refresh: bool,
    ) -> Result<()> {
        if matches!(
            mode,
            RunMode::Through(Through::Export) | RunMode::Only(ManualStage::Separate)
        ) {
            let previous = std::mem::take(&mut self.progress);
            self.prepare_soundtrack(project, settings).await?;
            if matches!(mode, RunMode::Only(ManualStage::Separate)) {
                if matches!(
                    previous.stage,
                    Stage::Imported
                        | Stage::PreparingSoundtrack
                        | Stage::SeparatingSoundtrack
                        | Stage::SoundtrackReady
                ) {
                    return self.checkpoint(Stage::SoundtrackReady, 1, 1);
                }
                self.progress = previous;
                return storage::save(&self.path.join("progress.json"), &self.progress);
            }
        }
        let transcript = match mode {
            RunMode::Through(_) | RunMode::Only(ManualStage::Transcribe) => {
                let transcript = self
                    .transcribe(project, settings, inference, refresh)
                    .await?;
                media::subtitles(
                    &self.path.join("subtitles/original.srt"),
                    &transcript,
                    |segment| &segment.text,
                )?;
                if matches!(
                    mode,
                    RunMode::Through(Through::Transcript) | RunMode::Only(ManualStage::Transcribe)
                ) {
                    return self.checkpoint(
                        Stage::TranscriptReady,
                        transcript.len(),
                        transcript.len(),
                    );
                }
                transcript
            }
            _ => self
                .saved_transcript(project)
                .context("Run the transcription stage first")?,
        };

        let translated = if matches!(mode, RunMode::Only(ManualStage::Dub)) {
            let translation: Translation = storage::load(&self.path.join("translation.json"))?;
            for segment in &transcript {
                let expected = translation_source(project, segment)?;
                ensure!(
                    translation
                        .segments
                        .get(&segment.id)
                        .is_some_and(|entry| entry.source_fingerprint == expected
                            && !entry.text.trim().is_empty()),
                    "Run the translation stage first. Segment {} is missing a current translation.",
                    segment.id
                );
            }
            translation
        } else {
            self.translate(project, &transcript, settings, inference, refresh)
                .await?
        };
        self.translation_subtitles(project, &transcript, &translated)?;
        if matches!(
            mode,
            RunMode::Through(Through::Translation) | RunMode::Only(ManualStage::Translate)
        ) {
            return self.checkpoint(Stage::TranslationReady, transcript.len(), transcript.len());
        }

        self.synthesize(project, &transcript, &translated, settings, inference)
            .await?;
        self.render_timeline(project, &transcript, settings).await
    }

    fn saved_transcript(&self, project: &Project) -> Result<Vec<Segment>> {
        let mut transcript: Vec<Segment> = storage::load(&self.path.join("transcript.json"))?;
        project::validate_transcript(&mut transcript, project.duration_ms)?;
        Ok(transcript)
    }

    fn media_tools(&self) -> Result<&'a MediaTools> {
        self.tools.context("This stage requires FFmpeg and FFprobe")
    }

    async fn prepare_soundtrack(&mut self, project: &Project, settings: &Settings) -> Result<()> {
        self.checkpoint(Stage::PreparingSoundtrack, 0, 0)?;
        if self.path.join("audio/background.wav").try_exists()?
            || self.path.join("audio/no-source-audio").try_exists()?
            || self
                .saved_transcript(project)
                .is_ok_and(|lines| lines.is_empty())
        {
            return Ok(());
        }
        let folder = soundtrack_cache(self.path, settings.separation_model);
        if has_separated_soundtrack(self.path, settings.separation_model) {
            return Self::validate_soundtrack(
                &folder,
                settings.separation_model,
                project.duration_ms,
            );
        }
        let tools = self.media_tools()?;
        let original = self.path.join(&project.original);
        if !media::has_audio(tools, &original).await? {
            return storage::atomic_write(&self.path.join("audio/no-source-audio"), |_| Ok(()));
        }
        let scratch = tempfile::tempdir_in(self.path.join(".work"))?;
        let normalized = scratch.path().join("soundtrack.wav");
        media::normalize_background(tools, &original, &normalized, project.duration_ms).await?;
        self.separate_layers(&normalized, &folder, project.duration_ms, settings, true)
            .await
    }

    async fn transcribe(
        &mut self,
        project: &Project,
        settings: &Settings,
        inference: &impl InferenceEngine,
        refresh: bool,
    ) -> Result<Vec<Segment>> {
        let transcript_path = self.path.join("transcript.json");
        let mut transcript = if !refresh
            && (transcript_path.try_exists()?
                || self.path.join("transcript.json.bak").try_exists()?)
        {
            let transcript: Vec<Segment> = storage::load(&transcript_path)?;
            self.checkpoint(Stage::Transcribing, 1, 1)?;
            transcript
        } else {
            let tools = self.media_tools()?;
            let source = self.path.join(&project.original);
            if !media::has_audio(tools, &source).await? {
                let empty: Vec<Segment> = Vec::new();
                storage::save(&transcript_path, &empty)?;
                return Ok(empty);
            }
            let work = self.path.join(".work");
            let original = self.path.join("audio/original.wav");
            let scratch = tempfile::tempdir_in(&work)?;
            if !original.try_exists()? {
                self.checkpoint(Stage::Extracting, 0, 1)?;
                let wav = scratch.path().join("original.wav");
                media::extract_dialogue_input(tools, &source, &wav, project.duration_ms).await?;
                storage::copy(&wav, &original)?;
            }

            let total = usize::try_from(project.duration_ms.div_ceil(CHUNK_MS))?;
            let mut transcript = Vec::new();
            self.checkpoint(Stage::Transcribing, 0, total)?;
            for (index, offset) in (0..project.duration_ms)
                .step_by(CHUNK_MS as usize)
                .enumerate()
            {
                let length = (project.duration_ms - offset).min(CHUNK_MS);
                let key = fingerprint(&(
                    "transcribe-v2",
                    &project.source_language,
                    settings.transcription_provider,
                    settings.transcription_model(),
                    offset,
                    length,
                ))?;
                let cached = work.join(format!("{key}.json"));
                let reply: Inference<Vec<Utterance>> = if cached.try_exists()? {
                    storage::load(&cached)?
                } else {
                    let chunk = scratch.path().join("chunk.wav");
                    media::audio_chunk(tools, &original, &chunk, offset, length).await?;
                    let bytes = fs::read(chunk)?;
                    let response = inference
                        .transcribe(&bytes, &project.source_language, length)
                        .await;
                    let reply = self.record_response(&key, CostStage::Transcription, response)?;
                    storage::save(&cached, &reply)?;
                    reply
                };
                self.record(key, reply.usage, CostStage::Transcription)?;
                for utterance in reply.data {
                    let start = utterance.start_ms.min(length);
                    let end = utterance.end_ms.min(length);
                    if start < end && !utterance.text.trim().is_empty() {
                        transcript.push(Segment {
                            id: u32::try_from(transcript.len() + 1)?,
                            start_ms: offset + start,
                            end_ms: offset + end,
                            speaker: format!("chunk-{}:{}", index + 1, utterance.speaker.trim()),
                            text: utterance.text.trim().into(),
                            voice_profile: utterance.voice_profile,
                            voice_hint: utterance.voice_hint,
                        });
                    }
                }
                self.checkpoint(Stage::Transcribing, index + 1, total)?;
            }
            project::validate_transcript(&mut transcript, project.duration_ms)?;
            storage::save(&transcript_path, &transcript)?;
            transcript
        };
        project::validate_transcript(&mut transcript, project.duration_ms)?;
        Ok(transcript)
    }

    async fn translate(
        &mut self,
        project: &Project,
        transcript: &[Segment],
        settings: &Settings,
        inference: &impl InferenceEngine,
        refresh: bool,
    ) -> Result<Translation> {
        let path = self.path.join("translation.json");
        let mut translation: Translation = storage::load_or_default(&path)?;
        self.checkpoint(Stage::Translating, 0, transcript.len())?;
        for (index, segment) in transcript.iter().enumerate() {
            let slot = segment.end_ms - segment.start_ms;
            let source = translation_source(project, segment)?;
            if refresh
                || !translation.segments.get(&segment.id).is_some_and(|entry| {
                    entry.source_fingerprint == source && !entry.text.trim().is_empty()
                })
            {
                let key = fingerprint(&(
                    match settings.translation_provider {
                        Provider::Gemini => "translation-gemini",
                        Provider::OpenRouter => "translation-request",
                        Provider::Byteplus => {
                            anyhow::bail!("BytePlus is available for soundtrack separation")
                        }
                    },
                    segment.id,
                    &source,
                    settings.translation_model(),
                ))?;
                let cache = self.path.join(".work").join(format!("{key}.json"));
                let reply: Inference<String> = if cache.try_exists()? {
                    storage::load(&cache)?
                } else {
                    let response = inference
                        .translate(
                            &segment.text,
                            &project.source_language,
                            &project.target_language,
                            slot,
                        )
                        .await;
                    let reply = self.record_response(&key, CostStage::Translation, response)?;
                    ensure!(
                        !reply.data.trim().is_empty(),
                        "Segment {} has an empty translation",
                        segment.id
                    );
                    storage::save(&cache, &reply)?;
                    reply
                };
                self.record(key, reply.usage, CostStage::Translation)?;
                translation.segments.insert(
                    segment.id,
                    TranslatedSegment {
                        source_fingerprint: source,
                        text: reply.data,
                    },
                );
                storage::save(&path, &translation)?;
            }
            self.checkpoint(Stage::Translating, index + 1, transcript.len())?;
        }
        let entries = translation.segments.len();
        let ids: std::collections::BTreeSet<_> =
            transcript.iter().map(|segment| segment.id).collect();
        translation.segments.retain(|id, _| ids.contains(id));
        if entries != translation.segments.len() {
            storage::save(&path, &translation)?;
        }
        Ok(translation)
    }

    async fn synthesize(
        &mut self,
        project: &Project,
        transcript: &[Segment],
        translation: &Translation,
        settings: &Settings,
        inference: &impl InferenceEngine,
    ) -> Result<()> {
        let speakers: Speakers = storage::load_or_default(&self.path.join("speakers.json"))?;
        let casting = crate::voice::assign(transcript, &speakers, &settings.default_voice);
        let work = self.path.join(".work");
        let progress_path = work.join("speech-resume.json");
        let mut resume: SpeechResume = storage::load_or_default(&progress_path)?;
        let allow_legacy_resume = self.legacy_speech_resume && !progress_path.try_exists()?;
        if !resume.pending {
            resume.clips.clear();
            resume.pending = true;
            storage::save(&progress_path, &resume)?;
        }
        self.checkpoint(Stage::Synthesizing, 0, transcript.len())?;
        for (index, segment) in transcript.iter().enumerate() {
            let voice = &casting[&segment.speaker].voice;
            let text = translated_text(translation, segment)?;
            let input = fingerprint(&(segment.id, text, voice, &project.target_language))?;
            let legacy = fingerprint(&(
                "speech-v1",
                segment.id,
                text,
                voice,
                &project.target_language,
                &settings.speech_model,
            ))?;
            let selected_key = match settings.speech_provider {
                Provider::Gemini => legacy.clone(),
                Provider::OpenRouter => {
                    fingerprint(&("speech-openrouter-v1", &input, settings.speech_model()))?
                }
                Provider::Byteplus => {
                    anyhow::bail!("BytePlus is available for soundtrack separation")
                }
            };
            let mut key = selected_key;
            if let Some(saved) = resume.clips.get(&segment.id)
                && saved.input == input
                && saved.cache.len() == 64
                && saved.cache.bytes().all(|byte| byte.is_ascii_hexdigit())
                && work.join(format!("{}.wav", saved.cache)).try_exists()?
            {
                key = saved.cache.clone();
            } else if allow_legacy_resume && work.join(format!("{legacy}.wav")).try_exists()? {
                key = legacy;
            }
            let wav = work.join(format!("{key}.wav"));
            if !wav.try_exists()? {
                let scratch = tempfile::tempdir_in(&work)?;
                let pending = scratch.path().join("speech.wav");
                let response = inference.speak(text, &project.target_language, voice).await;
                let reply = self
                    .record_response(&key, CostStage::Dubbing, response)
                    .with_context(|| format!("Generate speech for segment {}", segment.id))?;
                match reply.data {
                    Speech::Wav(bytes) => {
                        storage::atomic_write(&pending, |file| Ok(file.write_all(&bytes)?))?
                    }
                    Speech::Pcm { bytes, rate } => media::write_pcm_wav(&pending, &bytes, rate)?,
                }
                ensure!(
                    hound::WavReader::open(&pending)?.duration() > 0,
                    "Empty speech WAV for segment {}",
                    segment.id
                );
                storage::copy(&pending, &wav)?;
            }
            resume
                .clips
                .insert(segment.id, SpeechClip { input, cache: key });
            storage::save(&progress_path, &resume)?;
            storage::copy(&wav, &self.generated_audio(segment.id))?;
            self.checkpoint(Stage::Synthesizing, index + 1, transcript.len())?;
        }
        resume.pending = false;
        storage::save(&progress_path, &resume)?;
        Ok(())
    }

    async fn render_saved(&mut self, project: &Project, settings: &Settings) -> Result<()> {
        self.checkpoint(Stage::Rendering, 0, 1)?;
        let transcript = self.saved_transcript(project)?;
        let translation: Translation =
            storage::load_or_default(&self.path.join("translation.json"))?;
        media::subtitles(
            &self.path.join("subtitles/original.srt"),
            &transcript,
            |segment| &segment.text,
        )?;
        self.translation_subtitles(project, &transcript, &translation)?;
        self.render_timeline(project, &transcript, settings).await
    }

    async fn render_timeline(
        &mut self,
        project: &Project,
        transcript: &[Segment],
        settings: &Settings,
    ) -> Result<()> {
        let tools = self.media_tools()?;
        let scratch = tempfile::tempdir_in(self.path.join(".work"))?;
        let soundtrack = self
            .soundtrack(project, transcript.is_empty(), scratch.path(), settings)
            .await?;
        self.checkpoint(Stage::Rendering, 0, transcript.len() + 1)?;
        let mut clips = Vec::new();
        for (index, segment) in transcript.iter().enumerate() {
            let input = self.generated_audio(segment.id);
            let output = scratch.path().join(format!("aligned-{}.wav", segment.id));
            media::align_speech(tools, &input, &output, segment.end_ms - segment.start_ms)
                .await
                .with_context(|| format!("Align speech for segment {}", segment.id))?;
            clips.push(Clip {
                start_ms: segment.start_ms,
                end_ms: segment.end_ms,
                path: output,
            });
            self.checkpoint(Stage::Rendering, index + 1, transcript.len() + 1)?;
        }

        let mix = scratch.path().join("mix.wav");
        let destination = mix.clone();
        let duration_ms = project.duration_ms;
        tokio::task::spawn_blocking(move || {
            media::mix_timeline(&clips, soundtrack, &destination, duration_ms)
        })
        .await??;

        let output = scratch.path().join("dubbed.mp4");
        media::mux(
            tools,
            &self.path.join(&project.original),
            &mix,
            &output,
            duration_ms,
        )
        .await?;
        storage::copy(&output, &self.path.join("exports/dubbed.mp4"))?;
        self.checkpoint(Stage::Complete, transcript.len() + 1, transcript.len() + 1)
    }

    async fn soundtrack(
        &mut self,
        project: &Project,
        no_dialogue: bool,
        scratch: &Path,
        settings: &Settings,
    ) -> Result<Option<media::Soundtrack>> {
        let tools = self.media_tools()?;
        let override_track = self.path.join("audio/background.wav");
        let original = self.path.join(&project.original);
        let normalized = scratch.join("soundtrack.wav");
        if override_track.try_exists()? {
            media::normalize_background(tools, &override_track, &normalized, project.duration_ms)
                .await?;
            return Ok(Some(media::Soundtrack::Bed(normalized)));
        }
        if !media::has_audio(tools, &original).await? {
            return Ok(None);
        }
        media::normalize_background(tools, &original, &normalized, project.duration_ms).await?;
        if no_dialogue {
            return Ok(Some(media::Soundtrack::Bed(normalized)));
        }

        let folder = soundtrack_cache(self.path, settings.separation_model);
        if has_separated_soundtrack(self.path, settings.separation_model) {
            Self::validate_soundtrack(&folder, settings.separation_model, project.duration_ms)?;
        } else {
            self.separate_layers(&normalized, &folder, project.duration_ms, settings, false)
                .await?;
        }
        let (background, effects) = match settings.separation_model {
            SeparationModel::Bandit => {
                let stems = Stems::new(&folder);
                (stems.music, Some(stems.effects))
            }
            SeparationModel::SeedAudio => (folder.join(seed_audio::BACKGROUND), None),
            _ => (folder.join(mdx::BACKGROUND), None),
        };
        Ok(Some(media::Soundtrack::Separated {
            original: normalized,
            background,
            effects,
        }))
    }

    fn validate_soundtrack(folder: &Path, model: SeparationModel, duration_ms: u64) -> Result<()> {
        match model {
            SeparationModel::Bandit => Stems::new(folder).validate(duration_ms),
            SeparationModel::SeedAudio => {
                seed_audio::validate(&folder.join(seed_audio::BACKGROUND), duration_ms)
            }
            _ => mdx::validate(&folder.join(mdx::BACKGROUND), duration_ms),
        }
        .with_context(|| {
            format!(
                "Move the invalid soundtrack cache at {} out of the project and retry",
                folder.display()
            )
        })
    }

    async fn separate_layers(
        &mut self,
        normalized: &Path,
        folder: &Path,
        duration_ms: u64,
        settings: &Settings,
        first_step: bool,
    ) -> Result<()> {
        let tools = self.media_tools()?;
        let (preparing, separating) = if first_step {
            (Stage::PreparingSoundtrack, Stage::SeparatingSoundtrack)
        } else {
            (Stage::PreparingSeparator, Stage::SeparatingAudio)
        };
        self.checkpoint(preparing, 0, 0)?;
        if matches!(settings.separation_model, SeparationModel::SeedAudio) {
            return self
                .separate_seed_audio(normalized, folder, duration_ms, separating)
                .await;
        }
        if let Some(model) = mdx::model(settings.separation_model) {
            let separator =
                mdx::Separator::prepare(model, settings.mdx_device, tools.offline, |_| {}).await?;
            let staging = self.path.join(".work").join(model.folder);
            fs::create_dir_all(&staging)?;
            let background = staging.join(mdx::BACKGROUND);
            self.checkpoint(separating, 0, 0)?;
            separator
                .separate(normalized, &background, |done, total| {
                    self.checkpoint(separating, done, total)
                })
                .await?;
            mdx::validate(&background, duration_ms)?;
            fs::create_dir_all(folder)?;
            fs::rename(background, folder.join(mdx::BACKGROUND))?;
            return Ok(());
        }
        ensure!(
            !folder.try_exists()?,
            "Move the incomplete BandIt cache at {} out of the project and retry",
            folder.display()
        );
        let separator = Separator::prepare(tools.offline, settings.bandit_device).await?;
        self.checkpoint(separating, 0, 0)?;
        let staging = self.path.join(".work/bandit-v2");
        fs::create_dir_all(&staging)?;
        let new_stems = Stems::new(&staging);
        separator
            .separate(normalized, &new_stems, |done, total| {
                self.checkpoint(separating, done, total)
            })
            .await?;
        new_stems.validate(duration_ms)?;
        fs::rename(staging, folder)?;
        Ok(())
    }

    async fn separate_seed_audio(
        &mut self,
        normalized: &Path,
        folder: &Path,
        duration_ms: u64,
        stage: Stage,
    ) -> Result<()> {
        let tools = self.media_tools()?;
        let client = SeedAudio::new(tools.offline)?;
        let work = self.path.join(".work").join(seed_audio::FOLDER);
        fs::create_dir_all(&work)?;
        let plan = seed_audio::chunks(duration_ms)?;
        let total = plan.len();
        let mut pieces = Vec::with_capacity(total);
        self.checkpoint(stage, 0, total)?;
        for (index, chunk) in plan.into_iter().enumerate() {
            let key = format!("seed-audio-1-5-{}-{}", chunk.start_ms, chunk.length_ms);
            let piece = work.join(format!("{key}.wav"));
            if !piece.try_exists()? {
                let receipt_path = work.join(format!("{key}.json"));
                let cached: Option<Receipt> = storage::load_or_default(&receipt_path)?;
                if let Some(receipt) = &cached {
                    self.record(key.clone(), receipt.usage.clone(), CostStage::Separation)?;
                }
                let scratch = tempfile::tempdir_in(&work)?;
                let receipt = if let Some(receipt) = cached.filter(Receipt::downloadable) {
                    receipt
                } else {
                    let input = media::seed_audio_input(
                        tools,
                        normalized,
                        scratch.path(),
                        chunk.start_ms,
                        chunk.input_ms(),
                    )
                    .await?;
                    let receipt = client.separate(&input, self.path).await.with_context(|| {
                        format!(
                            "Seed Audio separation failed on chunk {} of {total} ({} ms of input)",
                            index + 1,
                            chunk.input_ms()
                        )
                    })?;
                    storage::save(&receipt_path, &receipt)?;
                    self.record(key.clone(), receipt.usage.clone(), CostStage::Separation)?;
                    receipt
                };
                let output = scratch.path().join("download.wav");
                client.download(&receipt, &output).await?;
                chunk.validate_download(&output)?;
                let ready = scratch.path().join("ready.wav");
                media::normalize_background(tools, &output, &ready, chunk.length_ms).await?;
                fs::rename(ready, &piece)?;
            }
            pieces.push((chunk, piece));
            self.checkpoint(stage, index + 1, total)?;
        }
        fs::create_dir_all(folder)?;
        let destination = folder.join(seed_audio::BACKGROUND);
        tokio::task::spawn_blocking(move || seed_audio::stitch(&pieces, &destination)).await??;
        Self::validate_soundtrack(folder, SeparationModel::SeedAudio, duration_ms)?;
        // The final WAV replaces the per-chunk cache once published.
        let _ = fs::remove_dir_all(work);
        Ok(())
    }

    fn translation_subtitles(
        &self,
        project: &Project,
        transcript: &[Segment],
        translation: &Translation,
    ) -> Result<()> {
        let mut texts = BTreeMap::new();
        for segment in transcript {
            texts.insert(segment.id, translated_text(translation, segment)?);
        }
        let name = project.target_language.to_lowercase();
        let name = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>();
        let name = name.trim_matches('-');
        let name = if name.is_empty() || name == "original" {
            "dubbed"
        } else {
            name
        };
        media::subtitles(
            &self.path.join(format!("subtitles/{name}.srt")),
            transcript,
            |segment| texts[&segment.id],
        )
    }

    fn generated_audio(&self, id: u32) -> PathBuf {
        self.path
            .join(format!("audio/generated/segment_{id:03}.wav"))
    }

    fn checkpoint(&mut self, stage: Stage, completed: usize, total: usize) -> Result<()> {
        self.progress = Progress {
            stage,
            completed,
            total,
            last_error: None,
            rate_limit: None,
        };
        storage::save(&self.path.join("progress.json"), &self.progress)
    }

    fn record_response<T>(
        &mut self,
        key: &str,
        stage: CostStage,
        response: Result<Inference<T>>,
    ) -> Result<Inference<T>> {
        match &response {
            Ok(reply) => self.record(key.to_owned(), reply.usage.clone(), stage)?,
            Err(error) => {
                if let Some(error) = error.downcast_ref::<ResponseError>() {
                    self.record(key.to_owned(), error.usage.clone(), stage)?;
                }
            }
        }
        response
    }

    fn record(&mut self, key: String, usage: Usage, stage: CostStage) -> Result<()> {
        if let Some(id) = usage.request_id.as_ref().or(usage.received_at_ns.as_ref()) {
            if self
                .usage
                .get(&key)
                .is_some_and(|previous| previous.request_id.as_ref() == Some(id))
            {
                return Ok(());
            }
            return self.record_entry(fingerprint(&(&key, id))?, usage, stage);
        }
        self.record_entry(key, usage, stage)
    }

    fn record_entry(&mut self, key: String, mut usage: Usage, stage: CostStage) -> Result<()> {
        usage.stage = Some(stage);
        if let std::collections::btree_map::Entry::Vacant(entry) = self.usage.entry(key) {
            entry.insert(usage);
            storage::save(&self.path.join("usage.json"), &self.usage)?;
        }
        Ok(())
    }

    fn finish(&mut self, result: Result<()>) -> Result<()> {
        if let Err(error) = &result {
            self.progress.last_error = Some(format!("{error:#}"));
            storage::save(&self.path.join("progress.json"), &self.progress).with_context(|| {
                format!("Job failed ({error:#}) and progress could not be saved")
            })?;
        }
        result
    }
}

fn translated_text<'a>(translation: &'a Translation, segment: &Segment) -> Result<&'a str> {
    translation
        .segments
        .get(&segment.id)
        .map(|entry| entry.text.as_str())
        .filter(|text| !text.trim().is_empty())
        .with_context(|| format!("Missing translation for segment {}", segment.id))
}

pub fn translation_source(project: &Project, segment: &Segment) -> Result<String> {
    fingerprint(&(
        "translate-v1",
        &segment.text,
        &project.source_language,
        &project.target_language,
        segment.end_ms - segment.start_ms,
    ))
}

fn fingerprint(input: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(input)?)))
}
