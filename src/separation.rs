use crate::{media::SAMPLE_RATE, providers::BanditDevice, tools, updates};
use anyhow::{Context, Result, bail, ensure};
use hound::{SampleFormat, WavReader};
use reqwest::Url;
use serde::Serialize;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

const UV_VERSION: &str = "0.13.13";
const RUNNER_URL: &str = "https://codeload.github.com/openmirlab/bandit-infer/tar.gz/96ea0ec12aeb444f379c2f5145fb8ee58b58cf19";
const MODEL_URL: &str =
    "https://zenodo.org/api/records/12701995/files/checkpoint-multi.ckpt/content";
const MODEL_SHA: &str = "abcfccf65446752a057f4a302c941479a54b7560ebf8d7bca039d2ea98e64cfc";
const MODEL_SIZE: u64 = 446_680_129;

#[derive(Serialize)]
pub struct Availability {
    pub device: BanditDevice,
    pub cuda_supported: bool,
    pub model_installed: bool,
    pub runtime_installed: bool,
}

#[derive(Serialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum SetupProgress {
    DownloadingModel { downloaded: u64, total: u64 },
    InstallingRuntime,
}

struct Installation {
    root: PathBuf,
    model: PathBuf,
    venv: PathBuf,
    python: PathBuf,
    device: BanditDevice,
}

impl Installation {
    fn new(device: BanditDevice) -> Result<Self> {
        let device = match env::var("DUBBING_MACHINE_BANDIT_DEVICE").as_deref() {
            Ok("cuda") => BanditDevice::Cuda,
            Ok("cpu") => BanditDevice::Cpu,
            Err(env::VarError::NotPresent) => device,
            _ => bail!("DUBBING_MACHINE_BANDIT_DEVICE must be cpu or cuda"),
        };
        ensure!(
            !matches!(device, BanditDevice::Cuda) || BanditDevice::CUDA_SUPPORTED,
            "BandIt CUDA setup is available on Windows and Linux x64"
        );
        let root = updates::data_directory()?.join("bandit-v2");
        let model = root.join("checkpoint-multi.ckpt");
        let venv = root.join(format!("runtime-v1-{}", device_name(device)));
        let python = if cfg!(windows) {
            venv.join("Scripts/python.exe")
        } else {
            venv.join("bin/python")
        };
        Ok(Self {
            root,
            model,
            venv,
            python,
            device,
        })
    }

    fn status(&self) -> Availability {
        Availability {
            device: self.device,
            cuda_supported: BanditDevice::CUDA_SUPPORTED,
            model_installed: self
                .model
                .metadata()
                .is_ok_and(|file| file.is_file() && file.len() == MODEL_SIZE),
            runtime_installed: self.venv.join("installed").is_file() && self.python.is_file(),
        }
    }
}

fn device_name(device: BanditDevice) -> &'static str {
    match device {
        BanditDevice::Cpu => "cpu",
        BanditDevice::Cuda => "cuda",
    }
}

pub fn status(device: BanditDevice) -> Result<Availability> {
    Ok(Installation::new(device)?.status())
}

pub async fn install(
    device: BanditDevice,
    progress: impl FnMut(SetupProgress) + Send,
) -> Result<Availability> {
    Separator::prepare_with_progress(false, device, progress).await?;
    status(device)
}

/// File names shared by every separator: the isolated voices and the
/// music-and-effects background that plays under the dubbed voices.
pub(crate) const VOCALS: &str = "vocals.wav";
pub(crate) const BACKGROUND: &str = "music-and-effects.wav";

/// The two layers a local separator writes.
pub(crate) struct Layers {
    pub vocals: PathBuf,
    pub background: PathBuf,
}

impl Layers {
    pub fn new(folder: &Path) -> Self {
        Self {
            vocals: folder.join(VOCALS),
            background: folder.join(BACKGROUND),
        }
    }

    pub fn paths(&self) -> [&Path; 2] {
        [&self.vocals, &self.background]
    }
}

/// The three-stem layout saved by Dubbing Machine 0.2.8 and earlier.
pub(crate) struct LegacyStems {
    pub speech: PathBuf,
    pub music: PathBuf,
    pub effects: PathBuf,
}

impl LegacyStems {
    pub fn new(folder: &Path) -> Self {
        Self {
            speech: folder.join("dialogue.wav"),
            music: folder.join("music.wav"),
            effects: folder.join("effects.wav"),
        }
    }
}

/// Checks that a saved layer is 48 kHz stereo float audio of the project length.
pub(crate) fn validate_track(path: &Path, duration_ms: u64) -> Result<()> {
    let frames = duration_ms.saturating_mul(u64::from(SAMPLE_RATE)) / 1000;
    let wav = WavReader::open(path)
        .with_context(|| format!("Read the separated audio layer {}", path.display()))?;
    let spec = wav.spec();
    ensure!(
        spec.channels == 2
            && spec.sample_rate == SAMPLE_RATE
            && spec.bits_per_sample == 32
            && spec.sample_format == SampleFormat::Float
            && u64::from(wav.duration()) == frames,
        "Separated audio layer has the wrong format or duration: {}",
        path.display()
    );
    Ok(())
}

pub(crate) struct Separator {
    python: PathBuf,
    model: PathBuf,
    device: &'static str,
}

impl Separator {
    pub async fn prepare_with_progress(
        offline: bool,
        device: BanditDevice,
        mut progress: impl FnMut(SetupProgress) + Send,
    ) -> Result<Self> {
        let installation = Installation::new(device)?;
        let root = installation.root.as_path();
        fs::create_dir_all(root)?;
        let _lock =
            updates::lock_with_timeout(&root.join("setup.lock"), Duration::from_secs(3600)).await?;
        let Availability {
            model_installed: model_ready,
            runtime_installed: runtime_ready,
            ..
        } = installation.status();
        let Installation {
            model,
            venv,
            python,
            device,
            ..
        } = installation;
        let device = device_name(device);
        if model_ready && runtime_ready {
            return Ok(Self {
                python,
                model,
                device,
            });
        }
        ensure!(
            !offline,
            "BandIt setup needs internet once. Run online or supply audio/background.wav."
        );
        let client = updates::client_with_timeout(Duration::from_secs(1800))?;
        let scratch = tempfile::tempdir_in(root)?;
        if !model_ready {
            let download = scratch.path().join("checkpoint");
            updates::download_with_progress(
                &client,
                Url::parse(MODEL_URL)?,
                &download,
                MODEL_SIZE,
                MODEL_SHA,
                |downloaded, total| progress(SetupProgress::DownloadingModel { downloaded, total }),
            )
            .await
            .context("Download the BandIt v2 model")?;
            fs::rename(download, &model)?;
        }
        if !runtime_ready {
            progress(SetupProgress::InstallingRuntime);
            let uv = install_uv(root, scratch.path()).await?;
            let runner = scratch.path().join("bandit-infer.tar.gz");
            updates::download(
                &client,
                Url::parse(RUNNER_URL)?,
                &runner,
                206_368,
                "55ed0fc4528b3dd05ec33628e072745945a21618c9ac869e18fb98702e7e5480",
            )
            .await?;
            if venv.try_exists()? {
                fs::remove_dir_all(&venv)?;
            }
            run_uv(&uv, root, |cmd| {
                cmd.args(["venv", "--managed-python", "--python", "3.12"])
                    .arg(&venv);
            })
            .await?;
            let (torch, index) = match (env::consts::OS, env::consts::ARCH, device) {
                ("macos", "x86_64", _) => ("torch==2.2.2", None),
                ("macos", _, _) => ("torch==2.8.0", None),
                (_, _, "cuda") => (
                    "torch==2.8.0+cu126",
                    Some("https://download.pytorch.org/whl/cu126"),
                ),
                _ => (
                    "torch==2.8.0+cpu",
                    Some("https://download.pytorch.org/whl/cpu"),
                ),
            };
            run_uv(&uv, root, |cmd| {
                cmd.args(["pip", "install", "--python"]).arg(&python);
                if let Some(index) = index {
                    cmd.args(["--extra-index-url", index]);
                }
                cmd.args([torch, "numpy==1.26.4", "soundfile==0.13.1"])
                    .arg(&runner);
            })
            .await?;
            fs::write(venv.join("installed"), "")?;
        }
        Ok(Self {
            python,
            model,
            device,
        })
    }

    pub async fn separate(
        &self,
        source: &Path,
        output: &Layers,
        progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<()> {
        let _local_slot = updates::lock_with_timeout(
            &self.model.with_file_name("inference.lock"),
            Duration::from_secs(12 * 3600),
        )
        .await?;
        let mut command = local_command(&self.python);
        command
            .args(["-I", "-c", include_str!("bandit_runner.py")])
            .arg(source)
            .arg(&self.model)
            .arg(MODEL_SHA)
            .arg(self.device)
            .args(output.paths());
        run_separator(command, "BandIt", progress).await
    }
}

pub(crate) async fn run_separator(
    mut command: Command,
    name: &str,
    mut progress: impl FnMut(usize, usize) -> Result<()>,
) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut log = tempfile::tempfile()?;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log.try_clone()?))
        .spawn()
        .with_context(|| format!("Start the local {name} separator"))?;
    let mut lines =
        BufReader::new(child.stdout.take().context("Read separation progress")?).lines();
    while let Some(line) = lines.next_line().await? {
        if let Some((done, total)) = line.split_once('/')
            && let (Ok(done), Ok(total)) = (done.parse(), total.parse())
        {
            progress(done, total)?;
        }
    }
    if !child.wait().await?.success() {
        let end = log.metadata()?.len();
        log.seek(SeekFrom::Start(end.saturating_sub(2000)))?;
        let mut message = Vec::new();
        log.read_to_end(&mut message)?;
        bail!(
            "Local {name} separation failed. {}",
            String::from_utf8_lossy(&message).trim()
        );
    }
    Ok(())
}

pub(crate) async fn run_uv(uv: &Path, root: &Path, args: impl FnOnce(&mut Command)) -> Result<()> {
    let temporary = tempfile::tempdir_in(root)?;
    let mut command = local_command(uv);
    command
        .args([
            "--no-config",
            "--no-cache",
            "--system-certs",
            "--no-progress",
        ])
        .env("UV_PYTHON_INSTALL_DIR", root.join("python"))
        .env("TMPDIR", temporary.path())
        .env("TEMP", temporary.path())
        .env("TMP", temporary.path());
    args(&mut command);
    let result = command
        .output()
        .await
        .context("Install the local audio runtime")?;
    let log = &result.stderr[result.stderr.len().saturating_sub(2400)..];
    ensure!(
        result.status.success(),
        "Local audio runtime setup failed. {}",
        String::from_utf8_lossy(log).trim()
    );
    Ok(())
}

pub(crate) fn local_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command
}

pub(crate) async fn install_uv(root: &Path, scratch: &Path) -> Result<PathBuf> {
    let name = tools::executable("uv");
    let directory = root.join(format!("uv-{UV_VERSION}"));
    let uv = directory.join(&name);
    if uv.is_file() {
        return Ok(uv);
    }
    let (asset, size, digest) = match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => (
            "x86_64-pc-windows-msvc.zip",
            15_732_878,
            "b656d0fee47bfac6d2656743c74131b248aaadcfa7359fa0b0c05b07d8ed576a",
        ),
        ("macos", "aarch64") => (
            "aarch64-apple-darwin.tar.gz",
            14_775_736,
            "9e859ab62a9ad9a37ad8f33bb6982fd1529f1d6cd166355b77eb30fec703a5e5",
        ),
        ("macos", "x86_64") => (
            "x86_64-apple-darwin.tar.gz",
            17_690_728,
            "3d03adbdd9f943190a6cc21042396d084f5389a2f2fdeea947616ed8f39d90f5",
        ),
        ("linux", "x86_64") => (
            "x86_64-unknown-linux-gnu.tar.gz",
            17_316_400,
            "f5721ccf97321af0b405ca7d615a830a332848e3dfb293bcd93e95c829ab37a9",
        ),
        (os, arch) => bail!(
            "Automatic local audio runtime setup is unavailable for {os}/{arch}. Supply audio/background.wav to render."
        ),
    };
    let archive = scratch.join("uv-archive");
    let url = Url::parse(&format!(
        "https://github.com/astral-sh/uv/releases/download/{UV_VERSION}/uv-{asset}"
    ))?;
    updates::download(&updates::client()?, url, &archive, size, digest).await?;
    let stage = scratch.join("uv");
    fs::create_dir(&stage)?;
    tools::unpack(&archive, &stage, asset.ends_with(".zip"), &[name])?;
    fs::rename(stage, directory)?;
    Ok(uv)
}
