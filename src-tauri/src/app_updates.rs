use crate::{Ipc, Library, ipc};
use anyhow::{Context, Result, ensure};
use dubbing_machine::storage;
use serde::Serialize;
use std::{fs, io::Write, path::PathBuf, time::Duration};
use tauri::{
    AppHandle, State,
    async_runtime::{Mutex, RwLock},
};
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Default)]
pub struct AppUpdates {
    staged: Mutex<Option<Update>>,
    pub work: RwLock<()>,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UpdateStatus {
    Current,
    Ready { version: String },
}

fn package_path(library: &Library) -> PathBuf {
    library.data.join("staged-app-update")
}

#[tauri::command]
pub async fn stage_app_update(
    app: AppHandle,
    library: State<'_, Library>,
    state: State<'_, AppUpdates>,
) -> Ipc<UpdateStatus> {
    ipc(async {
        let mut staged = state.staged.lock().await;
        if let Some(update) = staged.as_ref() {
            return Ok(UpdateStatus::Ready {
                version: update.version.clone(),
            });
        }
        let package = package_path(&library);
        let Some(update) = app
            .updater_builder()
            .timeout(Duration::from_secs(180))
            .build()?
            .check()
            .await
            .context("Check GitHub for a Dubbing Machine update")?
        else {
            let _ = fs::remove_file(package);
            return Ok(UpdateStatus::Current);
        };
        ensure!(
            update.download_url.scheme() == "https",
            "The update download must use HTTPS"
        );
        let cached = fs::read(&package)
            .ok()
            .is_some_and(|bytes| update.verify(&bytes).is_ok());
        if !cached {
            let bytes = update
                .download(|_, _| {}, || {})
                .await
                .context("Download and verify the app update")?;
            fs::create_dir_all(&library.data)?;
            storage::atomic_write(&package, |file| Ok(file.write_all(&bytes)?))?;
        }
        let version = update.version.clone();
        *staged = Some(update);
        Ok(UpdateStatus::Ready { version })
    }
    .await)
}

#[tauri::command]
pub async fn install_app_update(
    app: AppHandle,
    library: State<'_, Library>,
    state: State<'_, AppUpdates>,
) -> Ipc<()> {
    ipc(async {
        let _idle = state
            .work
            .try_write()
            .context("Wait for media work to finish before installing the update")?;
        let mut staged = state.staged.lock().await;
        let update = staged.as_ref().context("Check for updates first")?;
        let package = package_path(&library);
        let bytes = fs::read(&package).context("Read the downloaded update");
        let bytes = match bytes.and_then(|bytes| {
            update.verify(&bytes)?;
            Ok(bytes)
        }) {
            Ok(bytes) => bytes,
            Err(error) => {
                *staged = None;
                return Err(error.context("Check for updates to download a fresh copy"));
            }
        };
        update
            .install(bytes)
            .context("Install the verified app update")?;
        let _ = fs::remove_file(package);
        app.restart()
    }
    .await)
}

pub fn allow_work(state: &AppUpdates) -> Result<impl Send + '_> {
    state
        .work
        .try_read()
        .context("Dubbing Machine is restarting to install an update")
}
