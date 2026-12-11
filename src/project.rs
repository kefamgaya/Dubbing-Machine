use crate::{
    media,
    providers::{Settings, Usage},
    storage,
    tools::MediaTools,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize, Deserialize)]
pub struct Project {
    pub schema_version: u32,
    pub name: String,
    pub original: String,
    pub duration_ms: u64,
    pub source_language: String,
    pub target_language: String,
    #[serde(default)]
    pub soundtrack_mode: SoundtrackMode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundtrackMode {
    #[default]
    Preserve,
    DubOnly,
}

pub const CUSTOM_MUSIC: &str = "audio/custom-music.wav";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Segment {
    pub id: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: String,
    pub text: String,
    #[serde(default)]
    pub voice_profile: Option<crate::voice::VoiceProfile>,
    #[serde(default)]
    pub voice_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_voice: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Translation {
    pub segments: BTreeMap<u32, TranslatedSegment>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TranslatedSegment {
    pub source_fingerprint: String,
    pub text: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Speakers {
    pub voices: BTreeMap<String, String>,
    #[serde(default)]
    pub links: BTreeMap<String, String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Progress {
    pub stage: Stage,
    pub completed: usize,
    pub total: usize,
    pub last_error: Option<String>,
    #[serde(default)]
    pub rate_limit: Option<crate::rate_limit::Wait>,
    /// A short description of the work in progress, such as a model download.
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    #[default]
    Imported,
    PreparingSoundtrack,
    SeparatingSoundtrack,
    SoundtrackReady,
    Extracting,
    Transcribing,
    TranscriptReady,
    Translating,
    TranslationReady,
    Synthesizing,
    PreparingSeparator,
    SeparatingAudio,
    Rendering,
    Complete,
}

pub async fn import(
    tools: &MediaTools,
    root: &Path,
    name: &str,
    source: &Path,
    source_language: &str,
    target_language: &str,
) -> Result<PathBuf> {
    import_with_metadata(
        tools,
        root,
        name,
        source,
        source_language,
        target_language,
        |_, _| Ok(()),
    )
    .await
}

pub async fn import_with_metadata(
    tools: &MediaTools,
    root: &Path,
    name: &str,
    source: &Path,
    source_language: &str,
    target_language: &str,
    write_metadata: impl FnOnce(&Path, &mut Project) -> Result<()> + Send,
) -> Result<PathBuf> {
    validate_project_name(name)?;
    ensure!(
        !source_language.trim().is_empty() && !target_language.trim().is_empty(),
        "Language names must be nonempty"
    );
    let projects = root.join("projects");
    fs::create_dir_all(&projects)?;
    fs::create_dir_all(root.join("presets"))?;
    let root = root.canonicalize()?;
    let projects = root.join("projects");
    let _lock = lock(&root)?;
    let settings = root.join("settings.json");
    if !settings.try_exists()? && !root.join("settings.json.bak").try_exists()? {
        storage::save(&settings, &Settings::default())?;
    }
    let destination = projects.join(name);
    ensure!(
        !destination.try_exists()?,
        "Project already exists at {}",
        destination.display()
    );

    let extension = source
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| {
            !ext.is_empty() && ext.len() <= 12 && ext.bytes().all(|c| c.is_ascii_alphanumeric())
        })
        .context("The source video must have a file extension")?;
    let source = source.canonicalize()?;
    let staging = tempfile::tempdir_in(&projects)?;
    let path = staging.path();
    let original = format!("original.{}", extension.to_ascii_lowercase());
    let copied_source = path.join(&original);
    storage::copy(&source, &copied_source)?;
    let duration_ms = media::video_duration(tools, &copied_source).await?;
    for directory in ["audio/generated", "subtitles", "exports", ".work"] {
        fs::create_dir_all(path.join(directory))?;
    }
    if !media::has_audio(tools, &copied_source).await? {
        storage::atomic_write(&path.join("audio/no-source-audio"), |_| Ok(()))?;
    }
    let mut record = Project {
        schema_version: 1,
        name: name.into(),
        original,
        duration_ms,
        source_language: source_language.into(),
        target_language: target_language.into(),
        soundtrack_mode: SoundtrackMode::Preserve,
    };
    write_metadata(path, &mut record)?;
    storage::save(&path.join("project.json"), &record)?;
    storage::save(&path.join("progress.json"), &Progress::default())?;
    storage::save(&path.join("speakers.json"), &Speakers::default())?;
    storage::save(&path.join("translation.json"), &Translation::default())?;
    storage::save(&path.join("usage.json"), &BTreeMap::<String, Usage>::new())?;
    fs::rename(path, &destination)?;
    Ok(destination)
}

pub fn open(path: &Path) -> Result<Project> {
    let project: Project = storage::load(&path.join("project.json"))?;
    ensure!(project.schema_version == 1, "Unsupported project schema");
    let relative = Path::new(&project.original);
    ensure!(
        matches!(
            (relative.components().next(), relative.components().count()),
            (Some(std::path::Component::Normal(_)), 1)
        ),
        "Invalid original media filename"
    );
    ensure!(project.duration_ms > 0, "Invalid video duration");
    Ok(project)
}

pub fn set_soundtrack_mode(path: &Path, mode: SoundtrackMode) -> Result<()> {
    let _lock = lock(path)?;
    let mut project = open(path)?;
    if project.soundtrack_mode == mode {
        return Ok(());
    }
    invalidate_soundtrack(path, &project)?;
    project.soundtrack_mode = mode;
    storage::save(&path.join("project.json"), &project)
}

pub async fn set_background_music(
    path: &Path,
    tools: Option<&MediaTools>,
    source: Option<&Path>,
) -> Result<()> {
    let _lock = lock(path)?;
    let project = open(path)?;
    ensure!(
        project.soundtrack_mode == SoundtrackMode::DubOnly,
        "Choose Dub only to add your own background music"
    );
    let music = path.join(CUSTOM_MUSIC);
    if let Some(source) = source {
        ensure!(
            source.is_absolute() && source.is_file(),
            "Choose a local audio file"
        );
        ensure!(
            fs2::available_space(path)?
                >= project.duration_ms.saturating_mul(384).saturating_add(4096),
            "Free up space on the project drive to prepare the music"
        );
        let scratch = tempfile::tempdir_in(path.join("audio"))?;
        let ready = scratch.path().join("music.wav");
        media::prepare_music(
            tools.context("FFmpeg is required to prepare background music")?,
            source,
            &ready,
            project.duration_ms,
        )
        .await?;
        invalidate_soundtrack(path, &project)?;
        storage::copy(&ready, &music)?;
    } else if music.try_exists()? {
        invalidate_soundtrack(path, &project)?;
        fs::remove_file(music)?;
    }
    Ok(())
}

fn invalidate_soundtrack(path: &Path, project: &Project) -> Result<()> {
    let file = path.join("transcript.json");
    let mut progress = Progress::default();
    if file.is_file() || path.join("transcript.json.bak").is_file() {
        let mut lines: Vec<Segment> = storage::load(&file)?;
        validate_transcript(&mut lines, project.duration_ms)?;
        let translation = storage::load_or_default(&path.join("translation.json"))?;
        let translated = lines.iter().all(|line| {
            crate::pipeline::current_translation(project, line, &translation).is_some()
        });
        progress.stage = if translated {
            Stage::TranslationReady
        } else {
            Stage::TranscriptReady
        };
        progress.completed = lines.len();
        progress.total = lines.len();
    }
    storage::save(&path.join("progress.json"), &progress)
}

pub fn lock(root: &Path) -> Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join(".sautidub.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .with_context(|| format!("Could not obtain an exclusive lock on {}", root.display()))?;
    Ok(lock)
}

pub fn validate_transcript(segments: &mut [Segment], duration_ms: u64) -> Result<()> {
    let mut ids = BTreeSet::new();
    for segment in segments.iter() {
        ensure!(
            segment.id > 0 && ids.insert(segment.id),
            "Duplicate or invalid segment ID {}",
            segment.id
        );
        ensure!(
            segment.start_ms < segment.end_ms && segment.end_ms <= duration_ms,
            "Segment {} is outside the media timeline",
            segment.id
        );
        ensure!(
            !segment.text.trim().is_empty() && !segment.speaker.trim().is_empty(),
            "Segment {} requires a speaker and text",
            segment.id
        );
    }
    segments.sort_by_key(|segment| (segment.start_ms, segment.end_ms, segment.id));
    Ok(())
}

pub fn validate_project_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 100
            && name.trim() == name
            && !name.starts_with('.')
            && !name.ends_with('.')
            && !name
                .chars()
                .any(|c| c.is_control() || "/\\:*?\"<>|".contains(c)),
        "Invalid project folder name"
    );
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let numbered = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    ensure!(
        !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            && !matches!(
                numbered,
                Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
            ),
        "Reserved project folder name"
    );
    Ok(())
}
