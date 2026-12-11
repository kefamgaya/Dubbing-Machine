#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context, Result, ensure};
use dubbing_machine::{
    cost::{self, CostReport},
    mdx, media,
    media_server::MediaServer,
    pipeline::{self, ManualStage, RunMode, Through},
    project::{self, Progress, Project, Segment, SoundtrackMode, Speakers, Stage, Translation},
    providers::{BanditDevice, CloudInference, Provider, SeparationModel, Settings, Workflow},
    separation, storage,
    tools::ToolManager,
    updates,
    voice::{self, VoiceMatch},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;
mod app_updates;
mod batch;
mod project_library;
mod system_usage;
use app_updates::{AppUpdates, allow_work};

type Ipc<T> = std::result::Result<T, String>;

struct Library {
    root: PathBuf,
    data: PathBuf,
}

impl Library {
    fn new() -> Result<Self> {
        let data = updates::data_directory()?;
        let root = env::var_os("DUBBING_MACHINE_PROJECT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| dirs_path(&data));
        ensure!(
            root.is_absolute(),
            "Project library must use an absolute path"
        );
        fs::create_dir_all(root.join("projects"))?;
        fs::create_dir_all(root.join("presets"))?;
        Ok(Self {
            root: root.canonicalize()?,
            data,
        })
    }

    fn project(&self, id: &str) -> Result<PathBuf> {
        let path = Path::new(id);
        ensure!(
            !id.starts_with('.')
                && matches!(
                    (path.components().next(), path.components().count()),
                    (Some(Component::Normal(_)), 1)
                ),
            "Invalid project ID"
        );
        let root = self.root.join("projects").canonicalize()?;
        ensure!(
            fs::symlink_metadata(root.join(path))?.is_dir(),
            "Project folder could not be found"
        );
        let result = root.join(path).canonicalize()?;
        ensure!(
            result.parent() == Some(root.as_path()),
            "Project is outside the library"
        );
        Ok(result)
    }

    fn settings(&self) -> Result<Settings> {
        storage::load_or_default(&self.root.join("settings.json"))
    }

    fn defaults(&self) -> Result<ImportDefaults> {
        storage::load_or_default(&self.root.join("presets/translation.json"))
    }
}

fn dirs_path(data: &Path) -> PathBuf {
    dirs::document_dir()
        .unwrap_or_else(|| data.to_owned())
        .join("Dubbing Machine")
}

fn ipc<T>(result: Result<T>) -> Ipc<T> {
    result.map_err(|error| format!("{error:#}"))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
struct ImportDefaults {
    source: String,
    target: String,
}

impl Default for ImportDefaults {
    fn default() -> Self {
        Self {
            source: "auto".into(),
            target: "Swahili".into(),
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
struct ProjectPreferences {
    workflow: Option<Workflow>,
    models: Option<ModelConfig>,
    separation_model: Option<SeparationModel>,
    folder: Option<String>,
    batch_item: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
struct ModelConfig {
    separation_model: Option<SeparationModel>,
    transcription_provider: Provider,
    assemblyai_transcription_model: String,
    gemini_transcription_model: String,
    openrouter_transcription_model: String,
    translation_provider: Provider,
    gemini_translation_model: String,
    translation_model: String,
    speech_provider: Provider,
    speech_model: String,
    openrouter_speech_model: String,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            separation_model: None,
            ..Self::from_settings(&Settings::default())
        }
    }
}

impl ModelConfig {
    fn from_settings(settings: &Settings) -> Self {
        Self {
            separation_model: Some(settings.separation_model),
            transcription_provider: settings.transcription_provider,
            assemblyai_transcription_model: settings.assemblyai_transcription_model.clone(),
            gemini_transcription_model: settings.gemini_transcription_model.clone(),
            openrouter_transcription_model: settings.openrouter_transcription_model.clone(),
            translation_provider: settings.translation_provider,
            gemini_translation_model: settings.gemini_translation_model.clone(),
            translation_model: settings.translation_model.clone(),
            speech_provider: settings.speech_provider,
            speech_model: settings.speech_model.clone(),
            openrouter_speech_model: settings.openrouter_speech_model.clone(),
        }
    }

    fn apply(self, settings: &mut Settings) -> Result<()> {
        let gemini = |value: &str| {
            !value.is_empty()
                && value.len() <= 100
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        };
        let router = |value: &str| {
            !value.is_empty()
                && value.len() <= 140
                && value.contains('/')
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_./:".contains(&byte))
        };
        use dubbing_machine::providers::{ASSEMBLYAI_MODEL, ASSEMBLYAI_UNIVERSAL_2};
        ensure!(
            !matches!(self.translation_provider, Provider::Assemblyai)
                && !matches!(self.speech_provider, Provider::Assemblyai),
            "Choose AssemblyAI under transcription"
        );
        for (provider, gemini_model, router_model) in [
            (
                self.transcription_provider,
                &self.gemini_transcription_model,
                &self.openrouter_transcription_model,
            ),
            (
                self.translation_provider,
                &self.gemini_translation_model,
                &self.translation_model,
            ),
            (
                self.speech_provider,
                &self.speech_model,
                &self.openrouter_speech_model,
            ),
        ] {
            match provider {
                Provider::Gemini => ensure!(
                    gemini(gemini_model),
                    "Gemini model IDs may contain letters, numbers, dots, dashes and underscores"
                ),
                Provider::OpenRouter => ensure!(
                    router(router_model),
                    "Enter OpenRouter model IDs in provider/model format"
                ),
                Provider::Assemblyai => ensure!(
                    matches!(
                        self.assemblyai_transcription_model.as_str(),
                        ASSEMBLYAI_MODEL | ASSEMBLYAI_UNIVERSAL_2
                    ),
                    "Choose AssemblyAI-STT-3.7 or Universal-2 for transcription"
                ),
                Provider::Byteplus => anyhow::bail!("Choose BytePlus under audio separation"),
            }
        }
        if let Some(model) = self.separation_model {
            settings.separation_model = model;
        }
        settings.transcription_provider = self.transcription_provider;
        settings.assemblyai_transcription_model = self.assemblyai_transcription_model;
        settings.gemini_transcription_model = self.gemini_transcription_model;
        settings.openrouter_transcription_model = self.openrouter_transcription_model;
        settings.translation_provider = self.translation_provider;
        settings.gemini_translation_model = self.gemini_translation_model;
        settings.translation_model = self.translation_model;
        settings.speech_provider = self.speech_provider;
        settings.speech_model = self.speech_model;
        settings.openrouter_speech_model = self.openrouter_speech_model;
        Ok(())
    }
}

#[derive(Serialize)]
struct Summary {
    id: String,
    name: String,
    folder: Option<String>,
    duration_ms: u64,
    source_language: String,
    target_language: String,
    progress: Progress,
    thumbnail: Option<String>,
    exported: bool,
    updated_at: u64,
    workflow: Workflow,
    cost: CostReport,
}

/// Streaming URLs for the separated audio layers of the selected separator.
#[derive(Serialize)]
struct LayerMedia {
    vocals: Option<String>,
    background: Option<String>,
    /// Whether the layers are limited to the transcribed dialogue: `vocals`
    /// holds only the speech the dub replaces, and `background` keeps every
    /// other voice, such as laughter or songs.
    dialogue_only: bool,
    /// Where the dub replaces the original voices, in milliseconds.
    windows: Vec<(u64, u64)>,
}

#[derive(Serialize)]
struct Detail {
    summary: Summary,
    /// Loopback streaming URL of the original video.
    original: String,
    /// Loopback streaming URL of the dubbed export, once rendered.
    export: Option<String>,
    layers: Option<LayerMedia>,
    clips: BTreeMap<u32, pipeline::VoiceTake>,
    current_translations: Vec<u32>,
    speaker_links: BTreeMap<String, String>,
    space: pipeline::ProjectSpace,
    transcript: Option<Vec<Segment>>,
    translations: BTreeMap<u32, String>,
    translation_ready: bool,
    soundtrack: SoundtrackSource,
    soundtrack_mode: SoundtrackMode,
    has_background_music: bool,
    can_render_saved: bool,
    voices: BTreeMap<String, VoiceMatch>,
    default_voice: String,
    models: ModelConfig,
    model_override: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum SoundtrackSource {
    Automatic,
    Separated,
    Provided,
    Original,
    DubOnly,
}

fn file_asset(app: &AppHandle, path: &Path) -> Result<Option<String>> {
    if !path.is_file() {
        return Ok(None);
    }
    let source = path.canonicalize()?;
    ensure!(
        source == path,
        "Media file must be within its project folder"
    );
    app.asset_protocol_scope().allow_file(&source)?;
    Ok(Some(source.to_string_lossy().into_owned()))
}

fn summary(app: &AppHandle, library: &Library, path: &Path, project: &Project) -> Result<Summary> {
    let progress_path = path.join("progress.json");
    let progress = storage::load_or_default(&progress_path)?;
    let prefs: ProjectPreferences = storage::load_or_default(&path.join("desktop.json"))?;
    let workflow = match prefs.workflow {
        Some(mode) => mode,
        None => library.settings()?.workflow,
    };
    let updated_at = fs::metadata(progress_path)
        .or_else(|_| fs::metadata(path.join("project.json")))
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|value| value.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |value| value.as_secs());
    Ok(Summary {
        id: path
            .file_name()
            .context("Missing project ID")?
            .to_string_lossy()
            .into_owned(),
        name: project.name.clone(),
        folder: prefs.folder,
        duration_ms: project.duration_ms,
        source_language: project.source_language.clone(),
        target_language: project.target_language.clone(),
        progress,
        thumbnail: file_asset(app, &path.join("thumbnail.jpg"))?,
        exported: path.join("exports/dubbed.mp4").is_file(),
        updated_at,
        workflow,
        cost: cost::report(path)?,
    })
}

fn detail(app: &AppHandle, library: &Library, path: &Path) -> Result<Detail> {
    let project = project::open(path)?;
    let transcript =
        if path.join("transcript.json").is_file() || path.join("transcript.json.bak").is_file() {
            let mut segments: Vec<Segment> = storage::load(&path.join("transcript.json"))?;
            project::validate_transcript(&mut segments, project.duration_ms)?;
            Some(segments)
        } else {
            None
        };
    let translated: Translation = storage::load_or_default(&path.join("translation.json"))?;
    let lines = transcript.as_deref().unwrap_or_default();
    let current_translations: Vec<_> = lines
        .iter()
        .filter(|line| pipeline::current_translation(&project, line, &translated).is_some())
        .map(|line| line.id)
        .collect();
    let translation_ready = transcript.is_some() && current_translations.len() == lines.len();
    let speakers: Speakers = storage::load_or_default(&path.join("speakers.json"))?;
    let prefs: ProjectPreferences = storage::load_or_default(&path.join("desktop.json"))?;
    let mut settings = library.settings()?;
    let model_override = prefs.models.is_some() || prefs.separation_model.is_some();
    let mut models = prefs
        .models
        .unwrap_or_else(|| ModelConfig::from_settings(&settings));
    let separation_model = prefs
        .separation_model
        .or(models.separation_model)
        .unwrap_or(settings.separation_model);
    models.separation_model = Some(separation_model);
    models.clone().apply(&mut settings)?;
    let casting = voice::assign(
        transcript.as_deref().unwrap_or_default(),
        &speakers,
        &settings.default_voice,
    );
    let summary = summary(app, library, path, &project)?;
    let server = app.state::<MediaServer>();
    let music = path.join(project::CUSTOM_MUSIC);
    let has_background_music = music.is_file();
    let dub_only = project.soundtrack_mode == SoundtrackMode::DubOnly;
    let layers = if dub_only {
        server.url(&music).map(|url| LayerMedia {
            vocals: None,
            background: Some(url),
            dialogue_only: false,
            windows: Vec::new(),
        })
    } else {
        let dialogue = transcript
            .as_deref()
            .and_then(|lines| pipeline::dialogue_layers(path, separation_model, lines));
        match dialogue {
            Some(dialogue) => Some(LayerMedia {
                vocals: server.url(&dialogue.speech),
                background: server.url(&dialogue.bed),
                dialogue_only: true,
                windows: dialogue.windows,
            }),
            None => pipeline::saved_layers(path, separation_model).map(|saved| LayerMedia {
                vocals: saved.vocals.and_then(|track| server.url(&track)),
                background: match saved.background.as_slice() {
                    [track] => server.url(track),
                    _ => None,
                },
                dialogue_only: false,
                windows: Vec::new(),
            }),
        }
    };
    let clips = pipeline::voice_takes(path, &project, lines, &translated, &casting, &settings)?;
    let space = pipeline::project_space(path, &project, separation_model, transcript.as_deref())?;
    let soundtrack = if dub_only {
        SoundtrackSource::DubOnly
    } else if path.join("audio/background.wav").is_file() {
        SoundtrackSource::Provided
    } else if transcript.as_ref().is_some_and(Vec::is_empty)
        || path.join("audio/no-source-audio").is_file()
    {
        SoundtrackSource::Original
    } else if pipeline::has_separated_soundtrack(path, separation_model) {
        SoundtrackSource::Separated
    } else {
        SoundtrackSource::Automatic
    };
    let can_render_saved = translation_ready
        && lines.iter().all(|line| {
            clips
                .get(&line.id)
                .is_some_and(pipeline::VoiceTake::current)
        });
    let export = (can_render_saved && summary.progress.stage == Stage::Complete)
        .then(|| server.url(&path.join("exports/dubbed.mp4")))
        .flatten();
    Ok(Detail {
        summary,
        original: server
            .url(&path.join(&project.original))
            .context("Original video file is missing")?,
        export,
        current_translations,
        speaker_links: speakers.links,
        space,
        layers,
        clips,
        transcript,
        translation_ready,
        soundtrack,
        soundtrack_mode: project.soundtrack_mode,
        has_background_music,
        can_render_saved,
        translations: translated
            .segments
            .into_iter()
            .map(|(id, entry)| (id, entry.text))
            .collect(),
        voices: casting,
        default_voice: settings.default_voice,
        models,
        model_override,
    })
}

#[tauri::command]
fn list_projects(app: AppHandle, library: State<'_, Library>) -> Ipc<Vec<Summary>> {
    ipc((|| {
        let mut projects = Vec::new();
        for entry in fs::read_dir(library.root.join("projects"))? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() || entry.file_name().to_string_lossy().starts_with('.')
            {
                continue;
            }
            let path = entry.path();
            if let Ok(project) = project::open(&path) {
                projects.push(summary(&app, &library, &path, &project)?);
            }
        }
        projects.sort_by_key(|item| std::cmp::Reverse(item.updated_at));
        Ok(projects)
    })())
}

#[tauri::command]
fn get_project(app: AppHandle, library: State<'_, Library>, id: String) -> Ipc<Detail> {
    ipc(library
        .project(&id)
        .and_then(|path| detail(&app, &library, &path)))
}

#[derive(Deserialize)]
struct ImportRequest {
    source: String,
    name: String,
    source_language: String,
    target_language: String,
    workflow: Workflow,
    soundtrack_mode: Option<SoundtrackMode>,
    folder: Option<String>,
}

#[tauri::command]
async fn import_video(
    app: AppHandle,
    library: State<'_, Library>,
    updates: State<'_, AppUpdates>,
    request: ImportRequest,
) -> Ipc<Detail> {
    ipc(async {
        let _work = allow_work(&updates)?;
        let tools = ToolManager::new(&library.data).resolve(false).await?;
        let path = import_project(&library, &tools, request, None).await?;
        detail(&app, &library, &path)
    }
    .await)
}

async fn import_project(
    library: &Library,
    tools: &dubbing_machine::tools::MediaTools,
    request: ImportRequest,
    batch_item: Option<String>,
) -> Result<PathBuf> {
    project_library::validate_folder(library, request.folder.as_deref())?;
    let source = PathBuf::from(request.source);
    ensure!(
        source.is_absolute() && source.is_file(),
        "Choose a local video file"
    );
    let path = project::import_with_metadata(
        tools,
        &library.root,
        request.name.trim(),
        &source,
        request.source_language.trim(),
        request.target_language.trim(),
        |path, project| {
            project.soundtrack_mode = request.soundtrack_mode.unwrap_or(SoundtrackMode::DubOnly);
            storage::save(
                &path.join("desktop.json"),
                &ProjectPreferences {
                    workflow: Some(request.workflow),
                    models: None,
                    separation_model: None,
                    folder: request.folder,
                    batch_item,
                },
            )
        },
    )
    .await?;
    let _project = project::lock(&path)?;
    let project = project::open(&path)?;
    let image = path.join("thumbnail.jpg");
    if let Ok(staging) = tempfile::tempdir_in(&path) {
        let temporary = staging.path().join("thumbnail.jpg");
        if media::thumbnail(
            tools,
            &path.join(&project.original),
            &temporary,
            project.duration_ms,
        )
        .await
        .is_ok()
        {
            let _ = storage::copy(&temporary, &image);
        }
    }
    Ok(path)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Automatic,
    Separate,
    Transcribe,
    Translate,
    Dub,
    Render,
}

#[tauri::command]
async fn process_project(
    app: AppHandle,
    library: State<'_, Library>,
    updates: State<'_, AppUpdates>,
    id: String,
    action: Action,
    refresh: bool,
) -> Ipc<Detail> {
    ipc(async {
        let _work = allow_work(&updates)?;
        let path = library.project(&id)?;
        process_path(&library, &path, action, refresh, None).await?;
        detail(&app, &library, &path)
    }
    .await)
}

fn project_settings(library: &Library, path: &Path) -> Result<Settings> {
    let mut settings = library.settings()?;
    let prefs: ProjectPreferences = storage::load_or_default(&path.join("desktop.json"))?;
    if let Some(models) = prefs.models {
        models.apply(&mut settings)?;
    }
    if let Some(model) = prefs.separation_model {
        settings.separation_model = model;
    }
    Ok(settings)
}

async fn process_path(
    library: &Library,
    path: &Path,
    action: Action,
    refresh: bool,
    ready_tools: Option<&dubbing_machine::tools::MediaTools>,
) -> Result<()> {
    let manager = ToolManager::new(&library.data);
    let settings = project_settings(library, path)?;
    if matches!(action, Action::Render) {
        let tools = manager.resolve(false).await?;
        pipeline::render_with_settings(path, &tools, &settings).await?;
    } else {
        let run_mode = match action {
            Action::Automatic => RunMode::Through(Through::Export),
            Action::Separate => RunMode::Only(ManualStage::Separate),
            Action::Transcribe => RunMode::Only(ManualStage::Transcribe),
            Action::Translate => RunMode::Only(ManualStage::Translate),
            Action::Dub => RunMode::Only(ManualStage::Dub),
            Action::Render => unreachable!(),
        };
        let owned_tools;
        let tools = match (run_mode.needs_media(), ready_tools) {
            (true, None) => {
                owned_tools = manager.resolve(false).await?;
                Some(&owned_tools)
            }
            (_, tools) => tools,
        };
        let provider = CloudInference::new(&settings, false)?.with_retry_progress(path);
        pipeline::run_with_refresh(path, &settings, &provider, run_mode, tools, refresh).await?;
    }
    Ok(())
}

#[tauri::command]
fn set_workflow(
    app: AppHandle,
    library: State<'_, Library>,
    id: String,
    workflow: Workflow,
) -> Ipc<Detail> {
    ipc((|| {
        let path = library.project(&id)?;
        let _lock = project::lock(&path)?;
        let saved = path.join("desktop.json");
        let mut prefs: ProjectPreferences = storage::load_or_default(&saved)?;
        prefs.workflow = Some(workflow);
        storage::save(&saved, &prefs)?;
        detail(&app, &library, &path)
    })())
}

#[tauri::command]
fn set_project_models(
    app: AppHandle,
    library: State<'_, Library>,
    id: String,
    models: Option<ModelConfig>,
) -> Ipc<Detail> {
    ipc((|| {
        let path = library.project(&id)?;
        let _lock = project::lock(&path)?;
        if let Some(models) = &models {
            models.clone().apply(&mut library.settings()?)?;
        }
        let saved = path.join("desktop.json");
        let mut prefs: ProjectPreferences = storage::load_or_default(&saved)?;
        prefs.models = models;
        prefs.separation_model = None;
        storage::save(&saved, &prefs)?;
        detail(&app, &library, &path)
    })())
}

#[tauri::command]
fn set_project_separator(
    app: AppHandle,
    library: State<'_, Library>,
    id: String,
    model: SeparationModel,
) -> Ipc<Detail> {
    ipc((|| {
        let path = library.project(&id)?;
        let _lock = project::lock(&path)?;
        let saved = path.join("desktop.json");
        let mut prefs: ProjectPreferences = storage::load_or_default(&saved)?;
        prefs.separation_model = Some(model);
        storage::save(&saved, &prefs)?;
        detail(&app, &library, &path)
    })())
}

#[tauri::command]
fn set_soundtrack_mode(
    app: AppHandle,
    library: State<'_, Library>,
    id: String,
    mode: SoundtrackMode,
) -> Ipc<Detail> {
    ipc((|| {
        let path = library.project(&id)?;
        project::set_soundtrack_mode(&path, mode)?;
        detail(&app, &library, &path)
    })())
}

#[tauri::command]
async fn set_background_music(
    app: AppHandle,
    library: State<'_, Library>,
    updates: State<'_, AppUpdates>,
    id: String,
    source: Option<String>,
) -> Ipc<Detail> {
    ipc(async {
        let _work = allow_work(&updates)?;
        let path = library.project(&id)?;
        let tools = if source.is_some() {
            Some(ToolManager::new(&library.data).resolve(false).await?)
        } else {
            None
        };
        project::set_background_music(&path, tools.as_ref(), source.as_deref().map(Path::new))
            .await?;
        detail(&app, &library, &path)
    }
    .await)
}

#[tauri::command]
fn save_line(
    app: AppHandle,
    library: State<'_, Library>,
    id: String,
    segment_id: u32,
    translated: bool,
    text: String,
    start_ms: Option<u64>,
    end_ms: Option<u64>,
) -> Ipc<Detail> {
    ipc((|| {
        let path = library.project(&id)?;
        ensure!(
            start_ms.is_some() == end_ms.is_some(),
            "Supply both line times"
        );
        pipeline::edit_line(&path, segment_id, translated, &text, start_ms.zip(end_ms))?;
        detail(&app, &library, &path)
    })())
}

#[tauri::command]
async fn regenerate_line(
    app: AppHandle,
    library: State<'_, Library>,
    updates: State<'_, AppUpdates>,
    id: String,
    segment_id: u32,
) -> Ipc<Detail> {
    ipc(async {
        let _work = allow_work(&updates)?;
        let path = library.project(&id)?;
        let settings = project_settings(&library, &path)?;
        let provider = CloudInference::new(&settings, false)?.with_retry_progress(&path);
        pipeline::regenerate_line(&path, segment_id, &settings, &provider).await?;
        detail(&app, &library, &path)
    }
    .await)
}

#[tauri::command]
async fn preview_line(
    library: State<'_, Library>,
    server: State<'_, MediaServer>,
    updates: State<'_, AppUpdates>,
    id: String,
    segment_id: u32,
) -> Ipc<String> {
    ipc(async {
        let _work = allow_work(&updates)?;
        let path = library.project(&id)?;
        let settings = project_settings(&library, &path)?;
        let tools = ToolManager::new(&library.data).resolve(true).await?;
        let aligned = pipeline::line_preview(&path, segment_id, &settings, &tools).await?;
        server.url(&aligned).context("Voice preview is unavailable")
    }
    .await)
}

#[tauri::command]
fn set_speaker(
    app: AppHandle,
    library: State<'_, Library>,
    id: String,
    speaker: String,
    voice: Option<String>,
    link: Option<bool>,
    target: Option<String>,
) -> Ipc<Detail> {
    ipc((|| {
        let path = library.project(&id)?;
        let _lock = project::lock(&path)?;
        let segments: Vec<Segment> = storage::load(&path.join("transcript.json"))?;
        ensure!(
            segments.iter().any(|segment| segment.speaker == speaker),
            "Speaker was not found"
        );
        let voices = path.join("speakers.json");
        let mut settings: Speakers = storage::load_or_default(&voices)?;
        if link.unwrap_or(false) {
            voice::link(&mut settings, &segments, &speaker, target.as_deref())?;
        } else {
            ensure!(
                !settings.links.contains_key(&speaker),
                "Change the linked speaker’s casting or unlink this label first"
            );
            match voice.as_deref().map(str::trim) {
                Some(selected) => {
                    ensure!(
                        !selected.is_empty() && selected.len() <= 100,
                        "Choose a voice"
                    );
                    settings.voices.insert(speaker, selected.to_owned());
                }
                None => {
                    settings.voices.remove(&speaker);
                }
            }
        }
        let current = detail(&app, &library, &path)?;
        storage::save(
            &path.join("progress.json"),
            &Progress {
                stage: if current.translation_ready {
                    Stage::TranslationReady
                } else {
                    Stage::TranscriptReady
                },
                completed: segments.len(),
                total: segments.len(),
                last_error: None,
                rate_limit: None,
                detail: None,
            },
        )?;
        storage::save(&voices, &settings)?;
        detail(&app, &library, &path)
    })())
}

#[derive(Deserialize, Serialize)]
struct Preferences {
    workflow: Workflow,
    models: ModelConfig,
    default_voice: String,
    source: String,
    target: String,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Appearance {
    #[default]
    Light,
    Dark,
}

#[tauri::command]
fn get_appearance(library: State<'_, Library>) -> Ipc<Appearance> {
    ipc(storage::load_or_default(
        &library.root.join("appearance.json"),
    ))
}

#[tauri::command]
fn set_appearance(library: State<'_, Library>, appearance: Appearance) -> Ipc<()> {
    ipc((|| {
        let _lock = project::lock(&library.root)?;
        storage::save(&library.root.join("appearance.json"), &appearance)
    })())
}

#[tauri::command]
fn get_preferences(library: State<'_, Library>) -> Ipc<Preferences> {
    ipc((|| {
        let settings = library.settings()?;
        let defaults = library.defaults()?;
        Ok(Preferences {
            workflow: settings.workflow,
            models: ModelConfig::from_settings(&settings),
            default_voice: settings.default_voice,
            source: defaults.source,
            target: defaults.target,
        })
    })())
}

#[tauri::command]
fn save_preferences(library: State<'_, Library>, preferences: Preferences) -> Ipc<()> {
    ipc((|| {
        let _lock = project::lock(&library.root)?;
        ensure!(
            !preferences.default_voice.trim().is_empty()
                && !preferences.source.trim().is_empty()
                && !preferences.target.trim().is_empty(),
            "Enter a source language, target language and voice"
        );
        let mut settings = library.settings()?;
        settings.workflow = preferences.workflow;
        preferences.models.apply(&mut settings)?;
        settings.default_voice = preferences.default_voice.trim().to_owned();
        storage::save(&library.root.join("settings.json"), &settings)?;
        storage::save(
            &library.root.join("presets/translation.json"),
            &ImportDefaults {
                source: preferences.source,
                target: preferences.target,
            },
        )
    })())
}

#[tauri::command]
fn bandit_status(library: State<'_, Library>) -> Ipc<separation::Availability> {
    ipc(library
        .settings()
        .and_then(|settings| separation::status(settings.bandit_device)))
}

#[tauri::command]
fn set_bandit_device(
    library: State<'_, Library>,
    device: BanditDevice,
) -> Ipc<separation::Availability> {
    ipc((|| {
        let _lock = project::lock(&library.root)?;
        ensure!(
            !matches!(device, BanditDevice::Cuda) || BanditDevice::CUDA_SUPPORTED,
            "BandIt CUDA setup is available on Windows and Linux x64"
        );
        let availability = separation::status(device)?;
        let mut settings = library.settings()?;
        settings.bandit_device = device;
        storage::save(&library.root.join("settings.json"), &settings)?;
        Ok(availability)
    })())
}

#[tauri::command]
async fn install_bandit(
    library: State<'_, Library>,
    updates: State<'_, AppUpdates>,
    on_progress: tauri::ipc::Channel<separation::SetupProgress>,
) -> Ipc<separation::Availability> {
    ipc(async {
        let _work = allow_work(&updates)?;
        let device = library.settings()?.bandit_device;
        separation::install(device, move |progress| {
            let _ = on_progress.send(progress);
        })
        .await
    }
    .await)
}

#[tauri::command]
fn mdx_status(library: State<'_, Library>) -> Ipc<mdx::Availability> {
    ipc(library
        .settings()
        .and_then(|settings| mdx::status(settings.mdx_device)))
}

#[tauri::command]
fn set_mdx_device(library: State<'_, Library>, device: BanditDevice) -> Ipc<mdx::Availability> {
    ipc((|| {
        let _lock = project::lock(&library.root)?;
        let availability = mdx::status(device)?;
        let mut settings = library.settings()?;
        settings.mdx_device = device;
        storage::save(&library.root.join("settings.json"), &settings)?;
        Ok(availability)
    })())
}

#[tauri::command]
async fn install_mdx(
    library: State<'_, Library>,
    updates: State<'_, AppUpdates>,
    model: SeparationModel,
    on_progress: tauri::ipc::Channel<separation::SetupProgress>,
) -> Ipc<mdx::Availability> {
    ipc(async {
        let _work = allow_work(&updates)?;
        let device = library.settings()?.mdx_device;
        mdx::install(model, device, move |progress| {
            let _ = on_progress.send(progress);
        })
        .await
    }
    .await)
}

#[tauri::command]
async fn key_status() -> Ipc<[bool; 4]> {
    tauri::async_runtime::spawn_blocking(|| {
        [
            Provider::Gemini,
            Provider::OpenRouter,
            Provider::Byteplus,
            Provider::Assemblyai,
        ]
        .map(Provider::has_key)
    })
    .await
    .map_err(|error| error.to_string())
}

#[tauri::command]
async fn save_key(provider: Provider, key: String) -> Ipc<()> {
    tauri::async_runtime::spawn_blocking(move || ipc(provider.store_key(&key)))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
fn reveal_project(app: AppHandle, library: State<'_, Library>, id: Option<String>) -> Ipc<()> {
    ipc((|| {
        let target = match id {
            Some(id) => library.project(&id)?.join("project.json"),
            None => library.root.join("projects"),
        };
        Ok(app.opener().reveal_item_in_dir(target)?)
    })())
}

#[tauri::command]
fn open_project_video(
    app: AppHandle,
    library: State<'_, Library>,
    id: String,
    dubbed: bool,
) -> Ipc<()> {
    ipc((|| {
        let source = preview_source(&library, &id, dubbed)?;
        let extension = source
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        ensure!(
            matches!(
                extension.as_str(),
                "mp4"
                    | "mov"
                    | "mkv"
                    | "avi"
                    | "webm"
                    | "m4v"
                    | "mpg"
                    | "mpeg"
                    | "ts"
                    | "mts"
                    | "m2ts"
                    | "ogv"
                    | "wmv"
                    | "3gp"
                    | "flv"
            ),
            "Open this file from the project folder to choose a player"
        );
        Ok(app
            .opener()
            .open_path(source.to_string_lossy(), None::<&str>)?)
    })())
}

fn preview_source(library: &Library, id: &str, dubbed: bool) -> Result<PathBuf> {
    let path = library.project(id)?;
    let source = if dubbed {
        path.join("exports/dubbed.mp4")
    } else {
        path.join(project::open(&path)?.original)
    };
    ensure!(
        source.is_file() && source.canonicalize()? == source,
        "Project video is unavailable"
    );
    Ok(source)
}

#[tauri::command]
async fn prepare_video_preview(
    library: State<'_, Library>,
    server: State<'_, MediaServer>,
    updates: State<'_, AppUpdates>,
    id: String,
    dubbed: bool,
) -> Ipc<String> {
    ipc(async {
        let _work = allow_work(&updates)?;
        let source = preview_source(&library, &id, dubbed)?;
        let metadata = source.metadata()?;
        let mut key = DefaultHasher::new();
        source.hash(&mut key);
        metadata.len().hash(&mut key);
        metadata.modified()?.hash(&mut key);
        let cache = library
            .data
            .join("previews")
            .join(format!("{:016x}", key.finish()));
        fs::create_dir_all(&cache)?;
        let cache = cache.canonicalize()?;
        let _preview = project::lock(&cache)?;
        let extension = if cfg!(target_os = "linux") {
            "webm"
        } else {
            "mp4"
        };
        let name = format!("preview-v1.{extension}");
        let proxy = cache.join(&name);
        if !proxy.is_file() {
            let manager = ToolManager::new(&library.data);
            let tools = match manager.resolve(true).await {
                Ok(tools) => tools,
                Err(_) => manager.resolve(false).await?,
            };
            let staging = tempfile::tempdir_in(&cache)?;
            let generated = staging.path().join(name);
            media::make_preview(&tools, &source, &generated).await?;
            fs::rename(generated, &proxy)?;
        }
        server.url(&proxy).context("Preview could not be prepared")
    }
    .await)
}

#[tauri::command]
async fn export_copy(
    app: AppHandle,
    library: State<'_, Library>,
    updates: State<'_, AppUpdates>,
    id: String,
    destination: String,
) -> Ipc<()> {
    let _work = ipc(allow_work(&updates))?;
    let folder = library.project(&id).map_err(|error| error.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        ipc((|| {
            let _project = project::lock(&folder)?;
            ensure!(
                detail(&app, &app.state::<Library>(), &folder)?
                    .export
                    .is_some(),
                "Render the current dialogue before exporting"
            );
            let path = PathBuf::from(destination);
            ensure!(
                path.is_absolute()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4")),
                "Choose an MP4 destination"
            );
            let parent = path
                .parent()
                .context("Missing destination folder")?
                .canonicalize()?;
            ensure!(
                !parent.starts_with(&folder),
                "Choose somewhere outside the project folder"
            );
            let input = folder.join("exports/dubbed.mp4");
            storage::copy(
                &input,
                &parent.join(path.file_name().context("Missing export filename")?),
            )
        })())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn update_tools(library: State<'_, Library>, updates: State<'_, AppUpdates>) -> Ipc<String> {
    ipc(async {
        let _work = allow_work(&updates)?;
        let tools = ToolManager::new(&library.data).update(true).await?;
        Ok(tools.ffmpeg.to_string_lossy().into_owned())
    }
    .await)
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppUpdates::default())
        .manage(batch::BatchWorker::default())
        .manage(system_usage::UsageMonitor::default())
        .setup(|app| {
            app.manage(Library::new()?);
            app.manage(MediaServer::start()?);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_projects,
            batch::prepare_batch,
            batch::batch_status,
            batch::run_batch,
            batch::pause_batch,
            system_usage::system_usage,
            project_library::list_folders,
            project_library::create_folder,
            project_library::move_to_folder,
            project_library::duplicate_project,
            project_library::delete_project,
            project_library::list_deleted_projects,
            project_library::restore_project,
            get_project,
            import_video,
            process_project,
            set_workflow,
            set_project_models,
            set_project_separator,
            set_soundtrack_mode,
            set_background_music,
            save_line,
            regenerate_line,
            preview_line,
            set_speaker,
            get_preferences,
            save_preferences,
            get_appearance,
            set_appearance,
            bandit_status,
            set_bandit_device,
            install_bandit,
            mdx_status,
            set_mdx_device,
            install_mdx,
            key_status,
            save_key,
            reveal_project,
            open_project_video,
            prepare_video_preview,
            export_copy,
            update_tools,
            app_updates::stage_app_update,
            app_updates::install_app_update
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Dubbing Machine");
}
