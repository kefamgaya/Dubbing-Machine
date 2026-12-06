use crate::{
    Ipc, Library, ProjectPreferences,
    app_updates::{AppUpdates, allow_work},
    ipc,
};
use anyhow::{Context, Result, ensure};
use dubbing_machine::{project, storage};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tauri::State;

fn folders(library: &Library) -> Result<Vec<String>> {
    storage::load_or_default(&library.root.join("folders.json"))
}

pub(super) fn validate_folder(library: &Library, folder: Option<&str>) -> Result<()> {
    if let Some(name) = folder {
        ensure!(
            folders(library)?.iter().any(|folder| folder == name),
            "Project folder could not be found"
        );
    }
    Ok(())
}

#[tauri::command]
pub(super) fn list_folders(library: State<'_, Library>) -> Ipc<Vec<String>> {
    ipc(folders(&library))
}

#[tauri::command]
pub(super) fn create_folder(library: State<'_, Library>, name: String) -> Ipc<Vec<String>> {
    ipc((|| {
        let name = name.trim();
        project::validate_project_name(name)?;
        let _library = project::lock(&library.root)?;
        let mut folders = folders(&library)?;
        ensure!(
            !folders
                .iter()
                .any(|folder| folder.to_lowercase() == name.to_lowercase()),
            "A folder with this name already exists"
        );
        folders.push(name.to_owned());
        folders.sort_by_key(|folder| folder.to_lowercase());
        storage::save(&library.root.join("folders.json"), &folders)?;
        Ok(folders)
    })())
}

#[tauri::command]
pub(super) fn move_to_folder(
    library: State<'_, Library>,
    id: String,
    folder: Option<String>,
) -> Ipc<()> {
    ipc((|| {
        validate_folder(&library, folder.as_deref())?;
        let path = library.project(&id)?;
        let _project = project::lock(&path)?;
        let path = path.join("desktop.json");
        let mut prefs: ProjectPreferences = storage::load_or_default(&path)?;
        prefs.folder = folder;
        storage::save(&path, &prefs)
    })())
}

pub(super) fn available_name(parent: &Path, base: &str, suffix: &str) -> Result<String> {
    for index in 1..=10_000 {
        let postfix = if index == 1 {
            format!(" ({suffix})")
        } else {
            format!(" ({suffix} {index})")
        };
        let limit = 100 - postfix.len();
        let truncated = if base.len() > limit {
            &base[..base.floor_char_boundary(limit)]
        } else {
            base
        };
        let name = format!("{}{postfix}", truncated.trim_end());
        project::validate_project_name(&name)?;
        if !parent.join(&name).try_exists()? {
            return Ok(name);
        }
    }
    anyhow::bail!("Could not create a unique project name")
}

pub(super) fn ensure_folder(library: &Library, name: String) -> Result<String> {
    project::validate_project_name(&name)?;
    let _library = project::lock(&library.root)?;
    let mut folders = folders(library)?;
    if let Some(folder) = folders
        .iter()
        .find(|folder| folder.to_lowercase() == name.to_lowercase())
    {
        return Ok(folder.clone());
    }
    folders.push(name.clone());
    folders.sort_by_key(|folder| folder.to_lowercase());
    storage::save(&library.root.join("folders.json"), &folders)?;
    Ok(name)
}

fn copy_contents(source: &Path, destination: &Path, top_level: bool) -> Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if top_level
            && matches!(
                name.to_str(),
                Some(".sautidub.lock" | "project.json" | "project.json.bak")
            )
        {
            continue;
        }
        let kind = entry.file_type()?;
        let target = destination.join(name);
        if kind.is_dir() {
            fs::create_dir(&target)?;
            copy_contents(&entry.path(), &target, false)?;
        } else {
            ensure!(
                kind.is_file(),
                "The project contains an unsupported file: {}",
                entry.path().display()
            );
            storage::copy(&entry.path(), &target)?;
        }
    }
    Ok(())
}

#[tauri::command]
pub(super) async fn duplicate_project(
    library: State<'_, Library>,
    updates: State<'_, AppUpdates>,
    id: String,
) -> Ipc<String> {
    let _work = ipc(allow_work(&updates))?;
    let root = library.root.clone();
    let source = ipc(library.project(&id))?;
    tauri::async_runtime::spawn_blocking(move || {
        ipc((|| {
            let _library = project::lock(&root)?;
            let _project = project::lock(&source)?;
            let mut project = project::open(&source)?;
            let projects = root.join("projects");
            let name = available_name(&projects, &id, "copy")?;
            let staging = tempfile::tempdir_in(&projects)?;
            copy_contents(&source, staging.path(), true)?;
            let copied_preferences = staging.path().join("desktop.json");
            if copied_preferences.is_file() {
                let mut prefs: ProjectPreferences = storage::load(&copied_preferences)?;
                if prefs.batch_item.take().is_some() {
                    storage::save(&copied_preferences, &prefs)?;
                }
            }
            project.name = name.clone();
            storage::save(&staging.path().join("project.json"), &project)?;
            fs::rename(staging.path(), projects.join(&name))?;
            Ok(name)
        })())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[derive(Deserialize, Serialize)]
struct DeletedRecord {
    original_id: String,
}

#[derive(Serialize)]
pub(super) struct DeletedProject {
    id: String,
    name: String,
}

fn trash_path(library: &Library) -> Result<PathBuf> {
    let path = library.root.join("projects").join(".trash");
    if path.try_exists()? {
        ensure!(
            fs::symlink_metadata(&path)?.is_dir(),
            "Project trash must be a local folder"
        );
    }
    Ok(path)
}

#[tauri::command]
pub(super) fn delete_project(library: State<'_, Library>, id: String) -> Ipc<()> {
    ipc((|| {
        let _library = project::lock(&library.root)?;
        let source = library.project(&id)?;
        let _project = project::lock(&source)?;
        project::open(&source)?;
        let trash = trash_path(&library)?;
        fs::create_dir_all(&trash)?;
        let entry = tempfile::Builder::new()
            .prefix("project-")
            .tempdir_in(&trash)?;
        storage::save(
            &entry.path().join("record.json"),
            &DeletedRecord { original_id: id },
        )?;
        fs::rename(&source, entry.path().join("project"))
            .context("Move project to Recently deleted")?;
        let _ = entry.keep();
        Ok(())
    })())
}

#[tauri::command]
pub(super) fn list_deleted_projects(library: State<'_, Library>) -> Ipc<Vec<DeletedProject>> {
    ipc((|| {
        let trash = trash_path(&library)?;
        if !trash.try_exists()? {
            return Ok(Vec::new());
        }
        let mut deleted = Vec::new();
        for entry in fs::read_dir(trash)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && entry.file_name().to_string_lossy().starts_with("project-")
                && let Ok(project) = project::open(&entry.path().join("project"))
            {
                deleted.push(DeletedProject {
                    id: entry.file_name().to_string_lossy().into_owned(),
                    name: project.name,
                });
            }
        }
        deleted.sort_by_key(|item| item.name.to_lowercase());
        Ok(deleted)
    })())
}

#[tauri::command]
pub(super) fn restore_project(library: State<'_, Library>, id: String) -> Ipc<String> {
    ipc((|| {
        project::validate_project_name(&id)?;
        ensure!(id.starts_with("project-"), "Invalid deleted project ID");
        let _library = project::lock(&library.root)?;
        let entry = trash_path(&library)?.join(&id);
        let source = entry.join("project");
        ensure!(
            fs::symlink_metadata(&entry)?.is_dir() && fs::symlink_metadata(&source)?.is_dir(),
            "Deleted project could not be found"
        );
        project::open(&source)?;
        let record: DeletedRecord = storage::load(&entry.join("record.json"))?;
        project::validate_project_name(&record.original_id)?;
        let projects = library.root.join("projects");
        let name = if projects.join(&record.original_id).try_exists()? {
            available_name(&projects, &record.original_id, "restored")?
        } else {
            record.original_id
        };
        fs::rename(source, projects.join(&name))?;
        let _ = fs::remove_file(entry.join("record.json"));
        let _ = fs::remove_dir(entry);
        Ok(name)
    })())
}
