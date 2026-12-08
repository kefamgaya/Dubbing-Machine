use crate::{storage, updates};
use anyhow::{Context, Result, bail, ensure};
use flate2::read::GzDecoder;
use reqwest::Url;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{process::Command, time::timeout};

const RELEASES: &str = "https://api.github.com/repos/binmgr/ffmpeg/releases/latest";
const MAX_ARCHIVE: u64 = 250 * 1024 * 1024;
const MAX_BINARY: u64 = 150 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct MediaTools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub(crate) h264_encoder: bool,
    pub(crate) mp3_encoder: bool,
    pub(crate) offline: bool,
}

impl MediaTools {
    pub async fn system() -> Result<Self> {
        let path = env::var_os("PATH").context("PATH is unavailable")?;
        let locate = |name: &str| {
            let name = executable(name);
            env::split_paths(&path)
                .filter(|path| path.is_absolute())
                .map(|directory| directory.join(&name))
                .find(|path| path.is_file())
                .with_context(|| format!("{name} is unavailable on PATH"))
        };
        Self::validate(locate("ffmpeg")?, locate("ffprobe")?).await
    }

    async fn in_directory(path: &Path) -> Result<Self> {
        Self::validate(
            path.join(executable("ffmpeg")),
            path.join(executable("ffprobe")),
        )
        .await
    }

    async fn validate(ffmpeg: PathBuf, ffprobe: PathBuf) -> Result<Self> {
        let encoders = command(&ffmpeg, &["-hide_banner", "-encoders"]).await?;
        let has_encoder = |name| {
            encoders
                .lines()
                .any(|line| line.split_whitespace().nth(1) == Some(name))
        };
        ensure!(
            has_encoder("aac") && (has_encoder("libx264") || has_encoder("mpeg4")),
            "FFmpeg needs AAC and either libx264 or MPEG-4 encoding"
        );
        let probe = command(&ffprobe, &["-version"]).await?;
        ensure!(
            probe.starts_with("ffprobe version "),
            "Invalid FFprobe executable"
        );
        Ok(Self {
            ffmpeg,
            ffprobe,
            h264_encoder: has_encoder("libx264"),
            mp3_encoder: has_encoder("libmp3lame"),
            offline: false,
        })
    }
}

pub struct ToolManager {
    root: PathBuf,
}

#[derive(Default, Deserialize, Serialize)]
struct State {
    active_digest: Option<String>,
    version: Option<Version>,
    last_check: u64,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
    size: u64,
}

impl ToolManager {
    pub fn new(data: &Path) -> Self {
        Self {
            root: data.join("ffmpeg"),
        }
    }

    pub async fn resolve(&self, offline: bool) -> Result<MediaTools> {
        let mut tools = self.resolve_tools(offline).await?;
        tools.offline = offline;
        Ok(tools)
    }

    async fn resolve_tools(&self, offline: bool) -> Result<MediaTools> {
        let state: State = storage::load_or_default(&self.state_path())?;
        if let Ok(tools) = self.active(&state).await {
            if !offline && updates::check_due(state.last_check) {
                return match self.update(false).await {
                    Ok(updated) => Ok(updated),
                    Err(error) => {
                        eprintln!("FFmpeg update check failed. Using installed tools. {error:#}");
                        Ok(tools)
                    }
                };
            }
            return Ok(tools);
        }
        if let Ok(tools) = MediaTools::system().await {
            return Ok(tools);
        }
        ensure!(
            !offline,
            "FFmpeg and FFprobe are unavailable. Run online once to install them."
        );
        self.update(true).await
    }

    pub async fn update(&self, force: bool) -> Result<MediaTools> {
        fs::create_dir_all(&self.root)?;
        let root = self.root.canonicalize()?;
        let _lock = updates::lock(&root.join("update.lock")).await?;
        let path = self.state_path();
        let mut state: State = storage::load_or_default(&path)?;
        if !force && !updates::check_due(state.last_check) {
            return self.active(&state).await;
        }
        state.last_check = updates::now();
        storage::save(&path, &state)?;
        let client = updates::client()?;
        let release: Release = updates::read_json(&client, RELEASES, 512 * 1024).await?;
        let version = normalize_version(&release.tag_name)?;
        let name = platform_asset(env::consts::OS, env::consts::ARCH)?;
        let asset = release
            .assets
            .into_iter()
            .find(|asset| asset.name == name)
            .with_context(|| format!("Release {} has no {name}", release.tag_name))?;
        let digest = asset
            .digest
            .as_deref()
            .and_then(|value| value.strip_prefix("sha256:"))
            .filter(|value| updates::valid_digest(value))
            .context("Release asset has no valid SHA-256")?;
        if state
            .version
            .as_ref()
            .is_some_and(|installed| *installed > version)
        {
            return self.active(&state).await;
        }
        let destination = root.join(digest);
        let tools = match MediaTools::in_directory(&destination).await {
            Ok(tools) => tools,
            Err(_) => {
                ensure!(
                    (1..=MAX_ARCHIVE).contains(&asset.size),
                    "Invalid FFmpeg release archive size"
                );
                ensure!(
                    !destination.try_exists()?,
                    "Existing FFmpeg installation is damaged at {}",
                    destination.display()
                );
                let scratch = tempfile::tempdir_in(&root)?;
                let archive = scratch.path().join("archive");
                let url = format!(
                    "https://github.com/binmgr/ffmpeg/releases/download/{}/{name}",
                    release.tag_name
                );
                updates::download(&client, Url::parse(&url)?, &archive, asset.size, digest).await?;
                let staged = scratch.path().join("binaries");
                fs::create_dir(&staged)?;
                let is_zip = name.ends_with(".zip");
                let staged_for_extract = staged.clone();
                tokio::task::spawn_blocking(move || {
                    unpack(
                        &archive,
                        &staged_for_extract,
                        is_zip,
                        &[executable("ffmpeg"), executable("ffprobe")],
                    )
                })
                .await??;
                MediaTools::in_directory(&staged).await?;
                fs::rename(&staged, &destination)?;
                MediaTools::in_directory(&destination).await?
            }
        };
        state.active_digest = Some(digest.to_owned());
        state.version = Some(version);
        storage::save(&path, &state)?;
        Ok(tools)
    }

    async fn active(&self, state: &State) -> Result<MediaTools> {
        let digest = state
            .active_digest
            .as_deref()
            .filter(|value| updates::valid_digest(value))
            .context("No managed FFmpeg installation")?;
        MediaTools::in_directory(&self.root.canonicalize()?.join(digest)).await
    }

    fn state_path(&self) -> PathBuf {
        self.root.join("current.json")
    }
}

fn normalize_version(tag: &str) -> Result<Version> {
    let raw = tag
        .strip_prefix('v')
        .context("Invalid FFmpeg release tag")?;
    ensure!(
        (2..=3).contains(&raw.split('.').count())
            && raw.bytes().all(|c| c.is_ascii_digit() || c == b'.'),
        "Invalid FFmpeg release tag"
    );
    let version = if raw.split('.').count() == 2 {
        format!("{raw}.0")
    } else {
        raw.to_owned()
    };
    Ok(Version::parse(&version)?)
}

fn platform_asset(os: &str, arch: &str) -> Result<String> {
    let arch = match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => bail!("No automatic FFmpeg download for {os}/{arch}"),
    };
    let (platform, extension) = match os {
        "macos" => ("darwin", "tar.gz"),
        "linux" => ("linux", "tar.gz"),
        "windows" => ("windows", "zip"),
        _ => bail!("No automatic FFmpeg download for {os}/{arch}"),
    };
    Ok(format!("ffmpeg-{platform}-{arch}.{extension}"))
}

pub(crate) fn unpack(
    archive: &Path,
    destination: &Path,
    zip: bool,
    expected: &[String],
) -> Result<()> {
    let file = fs::File::open(archive)?;
    if zip {
        let mut archive = zip::ZipArchive::new(file)?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            if !entry.is_file() || entry.is_symlink() {
                continue;
            }
            if let Some(path) = entry.enclosed_name()
                && let Some(name) = expected
                    .iter()
                    .find(|name| path.file_name().is_some_and(|leaf| leaf == name.as_str()))
            {
                write_executable(destination, name, &mut entry)?;
            }
        }
    } else {
        let mut archive = tar::Archive::new(GzDecoder::new(file));
        for entry in archive.entries()? {
            let mut entry = entry?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path()?;
            if let Some(name) = expected
                .iter()
                .find(|name| path.file_name().is_some_and(|leaf| leaf == name.as_str()))
            {
                write_executable(destination, name, &mut entry)?;
            }
        }
    }
    ensure!(
        expected.iter().all(|name| destination.join(name).is_file()),
        "Archive is missing a required executable"
    );
    Ok(())
}

fn write_executable(directory: &Path, name: &str, data: &mut impl Read) -> Result<()> {
    let path = directory.join(name);
    let mut file = fs::File::create_new(&path)?;
    let size = io::copy(&mut data.take(MAX_BINARY + 1), &mut file)?;
    ensure!(
        (1..=MAX_BINARY).contains(&size),
        "Invalid {name} executable size"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    file.sync_all()?;
    Ok(())
}

pub(crate) fn executable(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

async fn command(executable: &Path, args: &[&str]) -> Result<String> {
    let result = timeout(
        Duration::from_secs(8),
        Command::new(executable)
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await?
    .with_context(|| format!("Run {}", executable.display()))?;
    ensure!(result.status.success(), "{} failed", executable.display());
    Ok(String::from_utf8(result.stdout)?)
}
