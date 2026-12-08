use crate::{
    media::SAMPLE_RATE,
    providers::{BanditDevice, SeparationModel},
    separation::{SetupProgress, install_uv, local_command, run_separator, run_uv},
    updates,
};
use anyhow::{Context, Result, ensure};
use hound::{SampleFormat, WavReader};
use reqwest::Url;
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const WEIGHTS_URL: &str =
    "https://github.com/TRvlvr/model_repo/releases/download/all_public_uvr_models";
pub(crate) const BACKGROUND: &str = "music-and-effects.wav";

pub(crate) struct Model {
    id: SeparationModel,
    pub folder: &'static str,
    file: &'static str,
    bytes: u64,
    digest: &'static str,
    fft: u32,
    bins: u32,
    gain: f32,
}

use SeparationModel::{KimVocal1, KimVocal2, MdxMain, MdxNet3, MdxVocFt};

const MODELS: [Model; 5] = [
    Model {
        id: KimVocal2,
        folder: "mdx-kim-vocal-2",
        file: "Kim_Vocal_2.onnx",
        bytes: 66_759_214,
        digest: "ce74ef3b6a6024ce44211a07be9cf8bc6d87728cc852a68ab34eb8e58cde9c8b",
        fft: 7680,
        bins: 3072,
        gain: 1.009,
    },
    Model {
        id: KimVocal1,
        folder: "mdx-kim-vocal-1",
        file: "Kim_Vocal_1.onnx",
        bytes: 66_759_214,
        digest: "f313140ef8fecc3041881b60ecb993d985a0281a138b2fb634aa8901aebc38cb",
        fft: 7680,
        bins: 3072,
        gain: 1.043,
    },
    Model {
        id: MdxVocFt,
        folder: "mdx-voc-ft",
        file: "UVR-MDX-NET-Voc_FT.onnx",
        bytes: 66_762_490,
        digest: "534b2070fcc7df514b13ef660dc8cbb328679c2374d04354a5c42bb14ecce111",
        fft: 7680,
        bins: 3072,
        gain: 1.021,
    },
    Model {
        id: MdxMain,
        folder: "mdx-main",
        file: "UVR_MDXNET_Main.onnx",
        bytes: 66_759_214,
        digest: "8289784cda38543ff431add4070662813311a8cccfc0112ca82f76d9dba2b4ca",
        fft: 7680,
        bins: 3072,
        gain: 1.043,
    },
    Model {
        id: MdxNet3,
        folder: "mdx-net-3",
        file: "UVR_MDXNET_3_9662.onnx",
        bytes: 29_704_436,
        digest: "e02220e80d8253f4c2209f8924298b2b686bbdf2868b788ff5500fb9bd94aadc",
        fft: 6144,
        bins: 2048,
        gain: 1.035,
    },
];

pub(crate) fn model(id: SeparationModel) -> Option<&'static Model> {
    MODELS.iter().find(|model| model.id == id)
}

#[derive(Serialize)]
pub struct AvailableModel {
    pub model: SeparationModel,
    pub bytes: u64,
    pub installed: bool,
}

#[derive(Serialize)]
pub struct Availability {
    pub device: BanditDevice,
    pub cuda_supported: bool,
    pub runtime_installed: bool,
    pub models: Vec<AvailableModel>,
}

struct Installation {
    root: PathBuf,
    runtime: PathBuf,
    python: PathBuf,
    device: BanditDevice,
}

impl Installation {
    fn new(device: BanditDevice) -> Result<Self> {
        ensure!(
            !matches!(device, BanditDevice::Cuda) || BanditDevice::CUDA_SUPPORTED,
            "MDX-Net CUDA setup is available on Windows and Linux x64"
        );
        let root = updates::data_directory()?.join("mdx-net");
        let runtime = root.join(format!("runtime-v1-{}", device_name(device)));
        let python = runtime.join(if cfg!(windows) {
            "Scripts/python.exe"
        } else {
            "bin/python"
        });
        Ok(Self {
            root,
            runtime,
            python,
            device,
        })
    }

    fn runtime_ready(&self) -> bool {
        self.runtime.join("installed").is_file() && self.python.is_file()
    }

    fn weights(&self, model: &Model) -> PathBuf {
        self.root.join(model.file)
    }

    fn weights_ready(&self, model: &Model) -> bool {
        self.weights(model)
            .metadata()
            .is_ok_and(|file| file.is_file() && file.len() == model.bytes)
    }

    async fn install_runtime(&self, scratch: &Path) -> Result<()> {
        let uv = install_uv(&self.root, scratch).await?;
        if self.runtime.try_exists()? {
            fs::remove_dir_all(&self.runtime)?;
        }
        run_uv(&uv, &self.root, |cmd| {
            cmd.args(["venv", "--managed-python", "--python", "3.12"])
                .arg(&self.runtime);
        })
        .await?;
        run_uv(&uv, &self.root, |cmd| {
            cmd.args(["pip", "install", "--only-binary", ":all:", "--python"])
                .arg(&self.python)
                .args(["numpy==2.2.6", "scipy==1.15.3", "soundfile==0.13.1"]);
            match self.device {
                BanditDevice::Cpu => {
                    cmd.arg("onnxruntime==1.22.1");
                }
                BanditDevice::Cuda => {
                    cmd.args([
                        "onnxruntime-gpu[cuda,cudnn]==1.22.0",
                        "nvidia-cuda-runtime-cu12==12.8.57",
                        "nvidia-cuda-nvrtc-cu12==12.8.61",
                        "nvidia-nvjitlink-cu12==12.8.61",
                        "nvidia-cublas-cu12==12.8.3.14",
                        "nvidia-cudnn-cu12==9.8.0.87",
                        "nvidia-cufft-cu12==11.3.3.41",
                        "nvidia-curand-cu12==10.3.9.55",
                    ]);
                }
            }
        })
        .await?;
        let check = local_command(&self.python)
            .args(["-I", "-c", "import numpy, onnxruntime, scipy, soundfile"])
            .output()
            .await?;
        ensure!(
            check.status.success(),
            "MDX-Net runtime could not load. {}",
            String::from_utf8_lossy(&check.stderr).trim()
        );
        fs::write(self.runtime.join("installed"), "")?;
        Ok(())
    }
}

fn device_name(device: BanditDevice) -> &'static str {
    match device {
        BanditDevice::Cpu => "cpu",
        BanditDevice::Cuda => "cuda",
    }
}

pub fn status(device: BanditDevice) -> Result<Availability> {
    let installation = Installation::new(device)?;
    Ok(Availability {
        device,
        cuda_supported: BanditDevice::CUDA_SUPPORTED,
        runtime_installed: installation.runtime_ready(),
        models: MODELS
            .iter()
            .map(|model| AvailableModel {
                model: model.id,
                bytes: model.bytes,
                installed: installation.weights_ready(model),
            })
            .collect(),
    })
}

pub async fn install(
    id: SeparationModel,
    device: BanditDevice,
    progress: impl FnMut(SetupProgress) + Send,
) -> Result<Availability> {
    Separator::prepare(
        model(id).context("Select a local MDX-Net model")?,
        device,
        false,
        progress,
    )
    .await?;
    status(device)
}

pub(crate) fn validate(track: &Path, duration_ms: u64) -> Result<()> {
    let wav = WavReader::open(track).context("Read the saved MDX-Net soundtrack")?;
    let spec = wav.spec();
    let frames = duration_ms.saturating_mul(u64::from(SAMPLE_RATE)) / 1000;
    ensure!(
        spec.channels == 2
            && spec.sample_rate == SAMPLE_RATE
            && spec.bits_per_sample == 32
            && spec.sample_format == SampleFormat::Float
            && u64::from(wav.duration()) == frames,
        "Saved MDX-Net soundtrack has the wrong format or duration"
    );
    Ok(())
}

pub(crate) struct Separator {
    installation: Installation,
    model: &'static Model,
}

impl Separator {
    pub async fn prepare(
        model: &'static Model,
        device: BanditDevice,
        offline: bool,
        mut progress: impl FnMut(SetupProgress) + Send,
    ) -> Result<Self> {
        let installation = Installation::new(device)?;
        let root = &installation.root;
        fs::create_dir_all(root)?;
        let _lock =
            updates::lock_with_timeout(&root.join("setup.lock"), Duration::from_secs(3600)).await?;
        let weights_ready = installation.weights_ready(model);
        let runtime_ready = installation.runtime_ready();
        if !weights_ready || !runtime_ready {
            ensure!(
                !offline,
                "MDX-Net setup needs internet once. Download the model and runtime or supply audio/background.wav."
            );
            let scratch = tempfile::tempdir_in(root)?;
            if !weights_ready {
                let download = scratch.path().join(model.file);
                updates::download_with_progress(
                    &updates::client_with_timeout(Duration::from_secs(1800))?,
                    Url::parse(&format!("{WEIGHTS_URL}/{}", model.file))?,
                    &download,
                    model.bytes,
                    model.digest,
                    |downloaded, total| {
                        progress(SetupProgress::DownloadingModel { downloaded, total })
                    },
                )
                .await
                .with_context(|| format!("Download {}", model.file))?;
                fs::rename(download, installation.weights(model))?;
            }
            if !runtime_ready {
                progress(SetupProgress::InstallingRuntime);
                installation.install_runtime(scratch.path()).await?;
            }
        }
        Ok(Self {
            installation,
            model,
        })
    }

    pub async fn separate(
        &self,
        source: &Path,
        output: &Path,
        progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<()> {
        let _slot = updates::lock_with_timeout(
            &self.installation.root.join("inference.lock"),
            Duration::from_secs(12 * 3600),
        )
        .await?;
        let model = self.model;
        let mut command = local_command(&self.installation.python);
        command
            .args(["-I", "-c", include_str!("mdx_runner.py")])
            .arg(source)
            .arg(output)
            .arg(self.installation.weights(model))
            .arg(model.digest)
            .arg(device_name(self.installation.device))
            .arg(model.fft.to_string())
            .arg(model.bins.to_string())
            .arg(model.gain.to_string());
        run_separator(command, "MDX-Net", progress).await
    }
}
