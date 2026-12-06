use crate::{Ipc, ipc};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{sync::Mutex, time::Instant};
use sysinfo::{MINIMUM_CPU_UPDATE_INTERVAL, System};
use tauri::State;

#[derive(Default)]
pub(super) struct UsageMonitor(Mutex<Option<Sampler>>);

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
        }
    }
}

#[tauri::command]
pub(super) fn system_usage(monitor: State<'_, UsageMonitor>) -> Ipc<Usage> {
    ipc((|| {
        let mut sampler = monitor
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("System usage monitor is unavailable"))?;
        if sampler.is_none() {
            *sampler = Some(Sampler::new()?);
        }
        Ok(sampler
            .as_mut()
            .context("System usage monitor is unavailable")?
            .sample())
    })())
}
