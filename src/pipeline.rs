use crate::{
    cost::CostStage,
    dialogue, mdx,
    media::{self, Clip},
    project::{
        self, Progress, Project, Segment, SoundtrackMode, Stage, TranslatedSegment, Translation,
    },
    providers::{
        BanditDevice, Inference, InferenceEngine, Provider, ResponseError, SeparationModel,
        Settings, Speech, Usage, Utterance,
    },
    seed_audio::{self, Receipt, SeedAudio},
    separation::{self, Layers, LegacyStems, Separator, SetupProgress},
    storage,
    tools::MediaTools,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

mod space;
mod speech;
pub use space::{ProjectSpace, project_space};
pub use speech::{VoiceTake, line_preview, regenerate_line, voice_takes};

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

/// Separated audio saved in a project for one separation model.
pub struct SavedLayers {
    /// The isolated voices of the original soundtrack, once saved.
    pub vocals: Option<PathBuf>,
    /// The tracks that together form the music-and-effects background.
    pub background: Vec<PathBuf>,
}

/// Finds the separated vocals and background saved for `model`, including the
/// three-stem BandIt layout written by earlier versions.
pub fn saved_layers(path: &Path, model: SeparationModel) -> Option<SavedLayers> {
    let folder = soundtrack_cache(path, model);
    let layers = Layers::new(&folder);
    let legacy = matches!(model, SeparationModel::Bandit).then(|| LegacyStems::new(&folder));
    let vocals = std::iter::once(&layers.vocals)
        .chain(legacy.as_ref().map(|stems| &stems.speech))
        .find(|track| track.is_file())
        .cloned();
    if layers.background.is_file() {
        return Some(SavedLayers {
            vocals,
            background: vec![layers.background],
        });
    }
    let legacy = legacy?;
    (legacy.speech.is_file() && legacy.music.is_file() && legacy.effects.is_file()).then(|| {
        SavedLayers {
            vocals,
            background: vec![legacy.music, legacy.effects],
        }
    })
}

pub fn has_separated_soundtrack(path: &Path, model: SeparationModel) -> bool {
    saved_layers(path, model).is_some()
}

/// Saves a vocals layer for separators that only returned the background,
/// computed as the original soundtrack minus that background.
fn derive_missing_vocals(path: &Path, model: SeparationModel, original: &Path) -> Result<()> {
    let saved = saved_layers(path, model).context("Separate the audio layers first")?;
    if saved.vocals.is_some() {
        return Ok(());
    }
    let mut inputs = vec![(original, 1.0)];
    inputs.extend(saved.background.iter().map(|track| (track.as_path(), -1.0)));
    media::combine_tracks(
        &inputs,
        &soundtrack_cache(path, model).join(separation::VOCALS),
    )
}

/// The separated voices limited to the spoken dialogue that the dub replaces,
/// saved once both the transcript and the separated layers exist.
pub struct DialogueLayers {
    /// Speech that overlaps a transcribed line: what the dub replaces.
    pub speech: PathBuf,
    /// The music and effects plus every voice away from the dialogue, such
    /// as laughter, crowds or songs: what plays under the dub.
    pub bed: PathBuf,
    /// Where the original voices are replaced, in milliseconds.
    pub windows: Vec<(u64, u64)>,
}

#[derive(Serialize, Deserialize)]
struct DialogueIndex {
    fingerprint: String,
    windows: Vec<(u64, u64)>,
}

fn dialogue_folder(path: &Path, model: SeparationModel) -> PathBuf {
    soundtrack_cache(path, model).join("dialogue-only")
}

/// Identifies the separated layers and line timings the dialogue-only layers
/// were made from, or `None` before a vocals layer exists.
fn dialogue_fingerprint(saved: &SavedLayers, transcript: &[Segment]) -> Result<Option<String>> {
    let Some(vocals) = &saved.vocals else {
        return Ok(None);
    };
    let tracks = std::iter::once(vocals)
        .chain(&saved.background)
        .map(|track| {
            let metadata = fs::metadata(track)?;
            let modified = metadata
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos();
            Ok((metadata.len(), modified))
        })
        .collect::<Result<Vec<_>>>()?;
    let lines: Vec<_> = transcript
        .iter()
        .map(|line| (line.start_ms, line.end_ms))
        .collect();
    fingerprint(&("dialogue-only-v1", tracks, lines)).map(Some)
}

/// Returns the dialogue-only layers saved for `model` when they still match
/// the separated layers and the timing of `transcript`.
pub fn dialogue_layers(
    path: &Path,
    model: SeparationModel,
    transcript: &[Segment],
) -> Option<DialogueLayers> {
    let saved = saved_layers(path, model)?;
    let expected = dialogue_fingerprint(&saved, transcript).ok()??;
    let folder = dialogue_folder(path, model);
    let index: DialogueIndex = storage::load(&folder.join("index.json")).ok()?;
    let layers = DialogueLayers {
        speech: folder.join("speech.wav"),
        bed: folder.join("bed.wav"),
        windows: index.windows,
    };
    (index.fingerprint == expected && layers.speech.is_file() && layers.bed.is_file())
        .then_some(layers)
}

/// Saves the dialogue-only layers for `model` unless they are current.
/// Returns `None` without a transcript or a separated vocals layer.
fn save_dialogue_layers(
    path: &Path,
    model: SeparationModel,
    transcript: &[Segment],
) -> Result<Option<DialogueLayers>> {
    if transcript.is_empty() {
        return Ok(None);
    }
    if let Some(layers) = dialogue_layers(path, model, transcript) {
        return Ok(Some(layers));
    }
    let Some(saved) = saved_layers(path, model) else {
        return Ok(None);
    };
    let (Some(vocals), Some(fingerprint)) =
        (&saved.vocals, dialogue_fingerprint(&saved, transcript)?)
    else {
        return Ok(None);
    };
    let (levels, frames) = dialogue::voice_levels(vocals)?;
    let lines = transcript
        .iter()
        .map(|line| Ok((media::frames(line.start_ms)?, media::frames(line.end_ms)?)))
        .collect::<Result<Vec<_>>>()?;
    let windows = dialogue::dialogue_windows(&levels, &lines, frames);
    let folder = dialogue_folder(path, model);
    fs::create_dir_all(&folder)?;
    let layers = DialogueLayers {
        speech: folder.join("speech.wav"),
        bed: folder.join("bed.wav"),
        windows: windows
            .iter()
            .map(|(start, end)| (start / 48, end.div_ceil(48)))
            .collect(),
    };
    dialogue::split_dialogue(
        vocals,
        &saved.background,
        &windows,
        &layers.speech,
        &layers.bed,
    )?;
    // The index is written last: it marks the pair of files as complete.
    storage::save(
        &folder.join("index.json"),
        &DialogueIndex {
            fingerprint,
            windows: layers.windows.clone(),
        },
    )?;
    Ok(Some(layers))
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
        let dub_only = project.soundtrack_mode == SoundtrackMode::DubOnly;
        if dub_only && matches!(mode, RunMode::Only(ManualStage::Separate)) {
            return Ok(());
        }
        if matches!(
            mode,
            RunMode::Through(Through::Export)
                | RunMode::Only(ManualStage::Separate)
                | RunMode::Only(ManualStage::Dub)
        ) {
            let transcript = self.saved_transcript(project).ok();
            let budget = project_space(
                self.path,
                project,
                settings.separation_model,
                transcript.as_deref(),
            )?;
            let required = if matches!(mode, RunMode::Only(ManualStage::Separate)) {
                budget.separation_bytes
            } else {
                budget.render_bytes
            };
            if let Err(error) = budget.check(required) {
                let stage = if dub_only || matches!(mode, RunMode::Only(ManualStage::Dub)) {
                    Stage::Rendering
                } else {
                    Stage::PreparingSoundtrack
                };
                self.checkpoint(stage, 0, 0)?;
                return Err(error);
            }
        }
        if !dub_only
            && matches!(
                mode,
                RunMode::Through(Through::Export) | RunMode::Only(ManualStage::Separate)
            )
        {
            let previous = std::mem::take(&mut self.progress);
            self.prepare_soundtrack(project, settings).await?;
            if let Ok(transcript) = self.saved_transcript(project) {
                self.refresh_dialogue(settings.separation_model, &transcript)
                    .await;
            }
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
                if !dub_only {
                    self.refresh_dialogue(settings.separation_model, &transcript)
                        .await;
                }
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
        write_translation_subtitles(self.path, project, &transcript, &translated)?;
        if matches!(
            mode,
            RunMode::Through(Through::Translation) | RunMode::Only(ManualStage::Translate)
        ) {
            return self.checkpoint(Stage::TranslationReady, transcript.len(), transcript.len());
        }

        self.synthesize(project, &transcript, &translated, settings, inference)
            .await?;
        self.render_timeline(project, &transcript, &translated, settings)
            .await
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
        let model = settings.separation_model;
        let folder = soundtrack_cache(self.path, model);
        if let Some(saved) = saved_layers(self.path, model) {
            Self::validate_layers(&saved, &folder, project.duration_ms)?;
            if saved.vocals.is_some() {
                return Ok(());
            }
        }
        let tools = self.media_tools()?;
        let original = self.path.join(&project.original);
        if !media::has_audio(tools, &original).await? {
            return storage::atomic_write(&self.path.join("audio/no-source-audio"), |_| Ok(()));
        }
        let scratch = tempfile::tempdir_in(self.path.join(".work"))?;
        let normalized = scratch.path().join("soundtrack.wav");
        self.checkpoint_detail(
            Stage::PreparingSoundtrack,
            0,
            0,
            Some("Reading the original soundtrack".into()),
        )?;
        media::normalize_background(tools, &original, &normalized, project.duration_ms).await?;
        if saved_layers(self.path, model).is_none() {
            self.separate_layers(&normalized, &folder, project.duration_ms, settings, true)
                .await?;
        }
        self.derive_vocals(&normalized, model).await
    }

    /// Prepares the dialogue-only layers for listening once both the transcript
    /// and the separated layers exist. A failure here only delays them: the
    /// render makes them again and reports any error.
    async fn refresh_dialogue(&mut self, model: SeparationModel, transcript: &[Segment]) {
        let path = self.path.to_owned();
        let transcript = transcript.to_vec();
        let _ =
            tokio::task::spawn_blocking(move || save_dialogue_layers(&path, model, &transcript))
                .await;
    }

    async fn derive_vocals(&mut self, original: &Path, model: SeparationModel) -> Result<()> {
        let path = self.path.to_owned();
        let original = original.to_owned();
        tokio::task::spawn_blocking(move || derive_missing_vocals(&path, model, &original)).await?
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
                // Transcription always hears the original soundtrack, so it does
                // not depend on separation and never inherits separation artifacts.
                media::extract_dialogue_input(tools, &source, &wav, project.duration_ms).await?;
                storage::copy(&wav, &original)?;
            }

            // Keep diarization across longer scenes while bounding request memory.
            let chunk_ms = if matches!(settings.transcription_provider, Provider::Assemblyai) {
                15 * 60 * 1000
            } else {
                CHUNK_MS
            };
            let total = usize::try_from(project.duration_ms.div_ceil(chunk_ms))?;
            let mut transcript = Vec::new();
            self.checkpoint(Stage::Transcribing, 0, total)?;
            for (index, offset) in (0..project.duration_ms)
                .step_by(chunk_ms as usize)
                .enumerate()
            {
                let length = (project.duration_ms - offset).min(chunk_ms);
                let key = fingerprint(&(
                    "transcribe-v3",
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
                            assigned_voice: utterance.assigned_voice,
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
                        Provider::Assemblyai => {
                            anyhow::bail!("AssemblyAI is available for transcription")
                        }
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
        write_translation_subtitles(self.path, project, &transcript, &translation)?;
        self.render_timeline(project, &transcript, &translation, settings)
            .await
    }

    async fn render_timeline(
        &mut self,
        project: &Project,
        transcript: &[Segment],
        translation: &Translation,
        settings: &Settings,
    ) -> Result<()> {
        let tools = self.media_tools()?;
        let speakers = storage::load_or_default(&self.path.join("speakers.json"))?;
        let casting = crate::voice::assign(transcript, &speakers, &settings.default_voice);
        let takes = voice_takes(
            self.path,
            project,
            transcript,
            translation,
            &casting,
            settings,
        )?;
        for line in transcript {
            ensure!(
                takes.get(&line.id).is_some_and(|take| take.current()),
                "Generate a current voice for line {} before rendering",
                line.id
            );
        }
        let budget = project_space(
            self.path,
            project,
            settings.separation_model,
            Some(transcript),
        )?;
        budget.check(budget.render_bytes)?;
        let scratch = tempfile::tempdir_in(self.path.join(".work"))?;
        let soundtrack = self
            .soundtrack(project, transcript, scratch.path(), settings)
            .await?;
        self.checkpoint(Stage::Rendering, 0, transcript.len() + 1)?;
        let mut clips = Vec::new();
        for (index, segment) in transcript.iter().enumerate() {
            let input = &takes[&segment.id].path;
            let output = scratch.path().join(format!("aligned-{}.wav", segment.id));
            media::align_speech(tools, input, &output, segment.end_ms - segment.start_ms)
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
        transcript: &[Segment],
        scratch: &Path,
        settings: &Settings,
    ) -> Result<Option<media::Soundtrack>> {
        if project.soundtrack_mode == SoundtrackMode::DubOnly {
            let music = self.path.join(project::CUSTOM_MUSIC);
            return Ok(music.try_exists()?.then_some(media::Soundtrack::Bed(music)));
        }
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
        if transcript.is_empty() {
            media::normalize_background(tools, &original, &normalized, project.duration_ms).await?;
            return Ok(Some(media::Soundtrack::Bed(normalized)));
        }

        let model = settings.separation_model;
        let folder = soundtrack_cache(self.path, model);
        let saved = saved_layers(self.path, model);
        if let Some(saved) = &saved {
            Self::validate_layers(saved, &folder, project.duration_ms)?;
        }
        if saved.as_ref().is_none_or(|layers| layers.vocals.is_none()) {
            media::normalize_background(tools, &original, &normalized, project.duration_ms).await?;
            if saved.is_none() {
                self.separate_layers(&normalized, &folder, project.duration_ms, settings, false)
                    .await?;
            }
            self.derive_vocals(&normalized, model).await?;
            fs::remove_file(&normalized)?;
        }
        self.checkpoint_detail(
            Stage::Rendering,
            0,
            0,
            Some("Keeping only the spoken dialogue to replace".into()),
        )?;
        let path = self.path.to_owned();
        let lines = transcript.to_vec();
        let layers =
            tokio::task::spawn_blocking(move || save_dialogue_layers(&path, model, &lines))
                .await??
                .context("Separated voices are missing")?;
        // Only the speech in dialogue lines is replaced. Music, effects and
        // voices away from the lines, such as laughter or songs, stay.
        Ok(Some(media::Soundtrack::Bed(layers.bed)))
    }

    fn validate_layers(saved: &SavedLayers, folder: &Path, duration_ms: u64) -> Result<()> {
        saved
            .vocals
            .iter()
            .chain(&saved.background)
            .try_for_each(|track| separation::validate_track(track, duration_ms))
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
        let model = settings.separation_model;
        let label = model.label();
        self.checkpoint_detail(
            preparing,
            0,
            0,
            Some(format!("Checking the {label} model on this device")),
        )?;
        if matches!(model, SeparationModel::SeedAudio) {
            return self
                .separate_seed_audio(normalized, folder, duration_ms, separating)
                .await;
        }
        let staging = self.path.join(".work").join(
            folder
                .file_name()
                .context("Missing soundtrack folder name")?,
        );
        fs::create_dir_all(&staging)?;
        let output = Layers::new(&staging);
        let working = Some(format!(
            "Splitting the voices from the music and effects with {label}"
        ));
        if let Some(entry) = mdx::model(model) {
            let separator =
                mdx::Separator::prepare(entry, settings.mdx_device, tools.offline, |update| {
                    let _ = self.setup_checkpoint(preparing, label, update);
                })
                .await?;
            self.checkpoint_detail(separating, 0, 0, working.clone())?;
            separator
                .separate(normalized, &output, |done, total| {
                    self.checkpoint_detail(separating, done, total, working.clone())
                })
                .await?;
        } else {
            let separator =
                Separator::prepare_with_progress(tools.offline, settings.bandit_device, |update| {
                    let _ = self.setup_checkpoint(preparing, label, update);
                })
                .await?;
            self.checkpoint_detail(separating, 0, 0, working.clone())?;
            separator
                .separate(normalized, &output, |done, total| {
                    self.checkpoint_detail(separating, done, total, working.clone())
                })
                .await?;
        }
        for track in output.paths() {
            separation::validate_track(track, duration_ms)?;
        }
        fs::create_dir_all(folder)?;
        let saved = Layers::new(folder);
        // The background is written last: its presence marks a complete cache.
        fs::rename(&output.vocals, &saved.vocals)?;
        fs::rename(&output.background, &saved.background)?;
        let _ = fs::remove_dir_all(staging);
        Ok(())
    }

    fn setup_checkpoint(&mut self, stage: Stage, label: &str, update: SetupProgress) -> Result<()> {
        match update {
            SetupProgress::DownloadingModel { downloaded, total } => self.checkpoint_detail(
                stage,
                usize::try_from(downloaded)?,
                usize::try_from(total)?,
                Some(format!("Downloading the {label} model (first run only)")),
            ),
            SetupProgress::InstallingRuntime => self.checkpoint_detail(
                stage,
                0,
                0,
                Some("Installing the local audio runtime (first run only, a few minutes)".into()),
            ),
        }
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
        seed_audio::validate(&folder.join(seed_audio::BACKGROUND), duration_ms)?;
        // The final WAV replaces the per-chunk cache once published.
        let _ = fs::remove_dir_all(work);
        Ok(())
    }

    fn generated_audio(&self, id: u32) -> PathBuf {
        self.path
            .join(format!("audio/generated/segment_{id:03}.wav"))
    }

    fn checkpoint(&mut self, stage: Stage, completed: usize, total: usize) -> Result<()> {
        self.checkpoint_detail(stage, completed, total, None)
    }

    fn checkpoint_detail(
        &mut self,
        stage: Stage,
        completed: usize,
        total: usize,
        detail: Option<String>,
    ) -> Result<()> {
        self.progress = Progress {
            stage,
            completed,
            total,
            last_error: None,
            rate_limit: None,
            detail,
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

fn write_translation_subtitles(
    path: &Path,
    project: &Project,
    transcript: &[Segment],
    translation: &Translation,
) -> Result<()> {
    let mut texts = BTreeMap::new();
    for segment in transcript {
        let entry = current_translation(project, segment, translation).with_context(|| {
            format!("Translate line {} before writing its subtitles", segment.id)
        })?;
        texts.insert(segment.id, entry.text.as_str());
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
        &path.join(format!("subtitles/{name}.srt")),
        transcript,
        |segment| texts[&segment.id],
    )
}

/// Edit dialogue under the project lock. Timing edits retain an existing, current
/// translation so the editor can audition the new slot without calling a provider.
pub fn edit_line(
    path: &Path,
    id: u32,
    translated: bool,
    text: &str,
    timing: Option<(u64, u64)>,
) -> Result<()> {
    let _lock = project::lock(path)?;
    let text = text.trim();
    ensure!(!text.is_empty(), "Dialogue cannot be empty");
    let project = project::open(path)?;
    let transcript_path = path.join("transcript.json");
    let translation_path = path.join("translation.json");
    let mut lines: Vec<Segment> = storage::load(&transcript_path)?;
    let mut translation: Translation = storage::load_or_default(&translation_path)?;
    let line = lines
        .iter_mut()
        .find(|line| line.id == id)
        .context("Dialogue line was not found")?;
    let previous_source = translation_source(&project, line)?;
    let source_changed = !translated && line.text != text;
    let time_changed = timing.is_some_and(|times| times != (line.start_ms, line.end_ms));
    if let Some((start, end)) = timing {
        ensure!(
            start < end && end <= project.duration_ms,
            "Choose a start before the end, inside the video"
        );
        line.start_ms = start;
        line.end_ms = end;
    }
    let mut translation_changed = false;
    if translated || time_changed {
        let entry = translation
            .segments
            .get_mut(&id)
            .filter(|entry| entry.source_fingerprint == previous_source);
        ensure!(
            !translated || entry.is_some(),
            "Translate the updated transcript before editing this line"
        );
        if let Some(entry) = entry {
            if translated {
                translation_changed = entry.text != text;
                entry.text = text.to_owned();
            }
            if time_changed && !source_changed {
                entry.source_fingerprint = translation_source(&project, line)?;
                translation_changed = true;
            }
        }
    }
    if source_changed {
        line.text = text.to_owned();
    }
    if !source_changed && !time_changed && !translation_changed {
        return Ok(());
    }
    project::validate_transcript(&mut lines, project.duration_ms)?;
    let ready = lines
        .iter()
        .all(|line| current_translation(&project, line, &translation).is_some());
    storage::save(
        &path.join("progress.json"),
        &Progress {
            stage: if ready {
                Stage::TranslationReady
            } else {
                Stage::TranscriptReady
            },
            completed: lines.len(),
            total: lines.len(),
            ..Progress::default()
        },
    )?;
    if source_changed || time_changed {
        storage::save(&transcript_path, &lines)?;
        media::subtitles(&path.join("subtitles/original.srt"), &lines, |line| {
            &line.text
        })?;
    }
    if translation_changed {
        storage::save(&translation_path, &translation)?;
    }
    if ready {
        write_translation_subtitles(path, &project, &lines, &translation)?;
    }
    Ok(())
}

pub fn current_translation<'a>(
    project: &Project,
    line: &Segment,
    translation: &'a Translation,
) -> Option<&'a TranslatedSegment> {
    translation.segments.get(&line.id).filter(|entry| {
        !entry.text.trim().is_empty()
            && translation_source(project, line).is_ok_and(|key| key == entry.source_fingerprint)
    })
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
