use crate::{Ipc, ipc};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use sysinfo::{MINIMUM_CPU_UPDATE_INTERVAL, System};
use tauri::State;

#[derive(Default)]
pub(super) struct UsageMonitor {
    sampler: Mutex<Option<Sampler>>,
    graphics: tauri::async_runtime::Mutex<GraphicsSampler>,
}

#[derive(Default)]
struct GraphicsSampler {
    sampled_at: Option<Instant>,
    readings: Vec<GpuUsage>,
}

#[derive(Clone, Serialize)]
struct GpuUsage {
    name: String,
    percent: f32,
}

struct Sampler {
    system: System,
    sampled_at: Instant,
    cpu_percent: Option<f32>,
}

#[derive(Serialize)]
pub(super) struct Usage {
    cpu_percent: Option<f32>,
    used_memory: u64,
    total_memory: u64,
    gpus: Vec<GpuUsage>,
}

impl Sampler {
    fn new() -> Result<Self> {
        let mut system = System::new().context("Open the system usage monitor")?;
        system.refresh_cpu_usage();
        Ok(Self {
            system,
            sampled_at: Instant::now(),
            cpu_percent: None,
        })
    }

    fn sample(&mut self) -> Usage {
        if self.sampled_at.elapsed() >= MINIMUM_CPU_UPDATE_INTERVAL {
            self.system.refresh_cpu_usage();
            self.sampled_at = Instant::now();
            self.cpu_percent = Some(self.system.global_cpu_usage().clamp(0.0, 100.0))
                .filter(|value| value.is_finite());
        }
        self.system.refresh_memory();
        Usage {
            cpu_percent: self.cpu_percent,
            used_memory: self.system.used_memory(),
            total_memory: self.system.total_memory(),
            gpus: Vec::new(),
        }
    }
}

#[tauri::command]
pub(super) async fn system_usage(monitor: State<'_, UsageMonitor>) -> Ipc<Usage> {
    ipc(async {
        let mut usage = {
            let mut sampler = monitor
                .sampler
                .lock()
                .map_err(|_| anyhow::anyhow!("System usage monitor is unavailable"))?;
            if sampler.is_none() {
                *sampler = Some(Sampler::new()?);
            }
            sampler
                .as_mut()
                .context("System usage monitor is unavailable")?
                .sample()
        };
        let mut graphics = monitor.graphics.lock().await;
        if graphics
            .sampled_at
            .is_none_or(|time| time.elapsed() >= Duration::from_secs(2))
        {
            graphics.readings = gpu_readings().await;
            graphics.sampled_at = Some(Instant::now());
        }
        usage.gpus.clone_from(&graphics.readings);
        Ok(usage)
    }
    .await)
}

async fn run_graphics_command(path: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = tokio::process::Command::new(path);
    command.args(args).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let output = tokio::time::timeout(Duration::from_millis(900), command.output())
        .await
        .ok()?
        .ok()?;
    output.status.success().then_some(output.stdout)
}

fn gpu_usage(name: String, percent: f32) -> Option<GpuUsage> {
    (0.0..=100.0)
        .contains(&percent)
        .then_some(GpuUsage { name, percent })
}

#[cfg(target_os = "macos")]
async fn gpu_readings() -> Vec<GpuUsage> {
    let Some(xml) = run_graphics_command(
        Path::new("/usr/sbin/ioreg"),
        &["-a", "-r", "-c", "IOAccelerator", "-d", "1"],
    )
    .await
    else {
        return Vec::new();
    };
    let Ok(plist::Value::Array(adapters)) = plist::Value::from_reader_xml(xml.as_slice()) else {
        return Vec::new();
    };
    adapters
        .iter()
        .enumerate()
        .filter_map(|(index, adapter)| {
            let stats = adapter
                .as_dictionary()?
                .get("PerformanceStatistics")?
                .as_dictionary()?;
            let value = stats.get("Device Utilization %")?;
            let percent = value
                .as_real()
                .or_else(|| value.as_unsigned_integer().map(|value| value as f64))?;
            gpu_usage(format!("GPU {}", index + 1), percent as f32)
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
async fn gpu_readings() -> Vec<GpuUsage> {
    let nvidia = nvidia_usage().await;
    #[cfg(target_os = "linux")]
    let nvidia = nvidia.into_iter().chain(linux_gpu_usage()).collect();
    nvidia
}

#[cfg(not(target_os = "macos"))]
async fn nvidia_usage() -> Vec<GpuUsage> {
    use std::{env, path::PathBuf};

    let exe = if cfg!(windows) {
        "nvidia-smi.exe"
    } else {
        "nvidia-smi"
    };
    let executable = env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(exe))
        .chain(env::var_os("SystemRoot").map(|root| PathBuf::from(root).join("System32").join(exe)))
        .chain(env::var_os("ProgramFiles").map(|root| {
            PathBuf::from(root)
                .join("NVIDIA Corporation/NVSMI")
                .join(exe)
        }))
        .find(|candidate| candidate.is_absolute() && candidate.is_file());
    let Some(executable) = executable else {
        return Vec::new();
    };
    let Some(output) = run_graphics_command(
        &executable,
        &[
            "--query-gpu=name,utilization.gpu",
            "--format=csv,noheader,nounits",
        ],
    )
    .await
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output)
        .lines()
        .filter_map(|line| {
            let (name, value) = line.rsplit_once(',')?;
            gpu_usage(name.trim().to_owned(), value.trim().parse().ok()?)
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn linux_gpu_usage() -> Vec<GpuUsage> {
    let Ok(cards) = std::fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };
    cards
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let number: u32 = entry
                .file_name()
                .to_str()?
                .strip_prefix("card")?
                .parse()
                .ok()?;
            let value =
                std::fs::read_to_string(entry.path().join("device/gpu_busy_percent")).ok()?;
            gpu_usage(
                format!("GPU {}", number.saturating_add(1)),
                value.trim().parse().ok()?,
            )
        })
        .collect()
}
