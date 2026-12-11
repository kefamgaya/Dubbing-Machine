use crate::{
    Action, AppUpdates, ImportRequest, Ipc, Library, ProjectPreferences, allow_work,
    import_project, ipc, process_path, project_library,
};
use anyhow::{Context, Result, ensure};
use dubbing_machine::{
    project::{self, Stage},
    providers::Workflow,
    storage,
    tools::{MediaTools, ToolManager},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use tauri::{State, async_runtime::Mutex};

#[derive(Default)]
pub(super) struct BatchWorker {
    lock: Mutex<()>,
    pause: AtomicBool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum BatchInput {
    Files { path: String },
    Projects { folder: String },
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Pending,
    Processing,
    Complete,
    Failed,
}

#[derive(Deserialize, Serialize)]
struct Item {
    name: String,
    source: Option<PathBuf>,
    project_id: Option<String>,
    status: Status,
    error: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Queue {
    id: String,
    label: String,
    folder: String,
    languages: Option<(String, String)>,
    items: Vec<Item>,
}

#[derive(Serialize)]
pub(super) struct Snapshot {
    running: bool,
    pausing: bool,
    queue: Option<Queue>,
}

fn directory(library: &Library) -> PathBuf {
    library.root.join(".batch")
}

fn read_queue(library: &Library) -> Result<Option<Queue>> {
    storage::load_or_default(&directory(library).join("queue.json"))
}

fn save_queue(library: &Library, queue: &Queue) -> Result<()> {
    storage::save(&directory(library).join("queue.json"), queue)
}

fn snapshot(library: &Library, worker: &BatchWorker) -> Result<Snapshot> {
    let running = worker.lock.try_lock().is_err();
    Ok(Snapshot {
        running,
        pausing: running && worker.pause.load(Ordering::Acquire),
        queue: read_queue(library)?,
    })
}

fn safe_label(raw: &str) -> String {
    let label: String = raw
        .chars()
        .map(|ch| {
            if ch.is_control() || "/\\:*?\"<>|".contains(ch) {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let trimmed = label.trim_matches(|ch: char| ch.is_whitespace() || ch == '.');
    let shortened = &trimmed[..trimmed.floor_char_boundary(74)];
    let shortened = shortened.trim_end_matches(|ch: char| ch.is_whitespace() || ch == '.');
    if shortened.is_empty() {
        "Video".to_owned()
    } else {
        shortened.to_owned()
    }
}

fn files_in(path: &Path) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file()
            || !path
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|extension| {
                    matches!(
                        extension.to_ascii_lowercase().as_str(),
                        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v"
                    )
                })
        {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("Video");
        items.push(Item {
            name: safe_label(name),
            source: Some(path),
            project_id: None,
            status: Status::Pending,
            error: None,
        });
    }
    items.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.source.cmp(&right.source))
    });
    Ok(items)
}

fn projects_in(library: &Library, folder: &str) -> Result<Vec<Item>> {
    project_library::validate_folder(library, Some(folder))?;
    let mut items = Vec::new();
    for entry in fs::read_dir(library.root.join("projects"))? {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        if !entry.file_type()?.is_dir() || id.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(project) = project::open(&path) else {
            continue;
        };
        let prefs: ProjectPreferences = storage::load_or_default(&path.join("desktop.json"))?;
        if prefs.folder.as_deref() != Some(folder) {
            continue;
        }
        let progress: project::Progress = storage::load_or_default(&path.join("progress.json"))?;
        if progress.stage == Stage::Complete && path.join("exports/dubbed.mp4").is_file() {
            continue;
        }
        items.push(Item {
            name: project.name,
            source: None,
            project_id: Some(id),
            status: Status::Pending,
            error: None,
        });
    }
    items.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.project_id.cmp(&right.project_id))
    });
    Ok(items)
}

#[tauri::command]
pub(super) fn prepare_batch(
    library: State<'_, Library>,
    worker: State<'_, BatchWorker>,
    input: BatchInput,
) -> Ipc<Snapshot> {
    ipc((|| {
        let worker_lock = worker
            .lock
            .try_lock()
            .context("Wait for the batch to finish or pause")?;
        let batch_dir = directory(&library);
        fs::create_dir_all(&batch_dir)?;
        let _disk = project::lock(&batch_dir)?;
        let (label, folder, languages, items) = match input {
            BatchInput::Files { path } => {
                let source = PathBuf::from(path);
                ensure!(
                    source.is_absolute() && source.is_dir(),
                    "Choose a local folder"
                );
                let source = source.canonicalize()?;
                let items = files_in(&source)?;
                ensure!(
                    !items.is_empty(),
                    "No supported videos were found in this folder"
                );
                let label = safe_label(&source.file_name().unwrap_or_default().to_string_lossy());
                let folder = project_library::ensure_folder(&library, format!("Batch - {label}"))?;
                let defaults = library.defaults()?;
                (
                    label,
                    folder,
                    Some((defaults.source, defaults.target)),
                    items,
                )
            }
            BatchInput::Projects { folder } => {
                let items = projects_in(&library, &folder)?;
                ensure!(!items.is_empty(), "This folder has no unfinished projects");
                (folder.clone(), folder, None, items)
            }
        };
        let token = tempfile::tempdir_in(&batch_dir)?;
        let id = token
            .path()
            .file_name()
            .context("Batch ID is unavailable")?
            .to_string_lossy()
            .into_owned();
        let queue = Queue {
            id,
            label,
            folder,
            languages,
            items,
        };
        save_queue(&library, &queue)?;
        drop(worker_lock);
        snapshot(&library, &worker)
    })())
}

#[tauri::command]
pub(super) fn batch_status(
    library: State<'_, Library>,
    worker: State<'_, BatchWorker>,
) -> Ipc<Snapshot> {
    ipc(snapshot(&library, &worker))
}

#[tauri::command]
pub(super) fn pause_batch(worker: State<'_, BatchWorker>) {
    worker.pause.store(true, Ordering::Release);
}

async fn process_item(
    library: &Library,
    tools: &MediaTools,
    queue: &mut Queue,
    index: usize,
) -> Result<()> {
    let batch_item = format!("{}/{index}", queue.id);
    let item = &queue.items[index];
    let path = if let Some(source) = item.source.clone() {
        let existing_id = item.project_id.clone();
        let projects = library.root.join("projects");
        let id = if let Some(id) = existing_id {
            project::validate_project_name(&id)?;
            id
        } else {
            let mut name = item.name.clone();
            if project::validate_project_name(&name).is_err() {
                name = format!("Video {name}");
            }
            if projects.join(&name).try_exists()? {
                name = project_library::available_name(&projects, &name, "batch")?;
            }
            name
        };
        queue.items[index].project_id = Some(id.clone());
        save_queue(library, queue)?;
        if let Ok(existing) = library.project(&id) {
            let prefs: ProjectPreferences =
                storage::load_or_default(&existing.join("desktop.json"))?;
            if prefs.batch_item.as_deref() == Some(batch_item.as_str()) {
                existing
            } else {
                queue.items[index].project_id = None;
                save_queue(library, queue)?;
                anyhow::bail!(
                    "A project took this name. Retry this video to pick a different name."
                );
            }
        } else {
            let (source_language, target_language) = queue
                .languages
                .clone()
                .context("Batch languages are unavailable")?;
            import_project(
                library,
                tools,
                ImportRequest {
                    source: source
                        .to_str()
                        .context("The video path contains unsupported characters")?
                        .to_owned(),
                    name: id,
                    source_language,
                    target_language,
                    workflow: Workflow::Automatic,
                    soundtrack_mode: None,
                    folder: Some(queue.folder.clone()),
                },
                Some(batch_item),
            )
            .await?
        }
    } else {
        library.project(
            item.project_id
                .as_deref()
                .context("The queued project is missing")?,
        )?
    };
    process_path(library, &path, Action::Automatic, false, Some(tools)).await
}

#[tauri::command]
pub(super) async fn run_batch(
    library: State<'_, Library>,
    worker: State<'_, BatchWorker>,
    updates: State<'_, AppUpdates>,
    retry_failed: bool,
) -> Ipc<Snapshot> {
    ipc(async {
        let _work = allow_work(&updates)?;
        let worker_lock = worker
            .lock
            .try_lock()
            .context("A batch is already running")?;
        let batch_dir = directory(&library);
        ensure!(batch_dir.is_dir(), "Choose a batch to run");
        let disk_lock = project::lock(&batch_dir)?;
        let mut queue = read_queue(&library)?.context("Choose a batch to run")?;
        worker.pause.store(false, Ordering::Release);
        let tools = ToolManager::new(&library.data).resolve(false).await?;
        for index in 0..queue.items.len() {
            if worker.pause.load(Ordering::Acquire) {
                break;
            }
            let status = queue.items[index].status;
            if status == Status::Complete || (status == Status::Failed && !retry_failed) {
                continue;
            }
            queue.items[index].status = Status::Processing;
            queue.items[index].error = None;
            save_queue(&library, &queue)?;
            let result = process_item(&library, &tools, &mut queue, index).await;
            let item = &mut queue.items[index];
            match result {
                Ok(()) => item.status = Status::Complete,
                Err(error) => {
                    item.status = Status::Failed;
                    item.error = Some(format!("{error:#}").chars().take(600).collect());
                }
            }
            save_queue(&library, &queue)?;
        }
        drop(disk_lock);
        drop(worker_lock);
        snapshot(&library, &worker)
    }
    .await)
}
