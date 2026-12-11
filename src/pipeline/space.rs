use super::*;

#[derive(Serialize)]
pub struct ProjectSpace {
    pub available_bytes: Option<u64>,
    pub separation_bytes: u64,
    pub render_bytes: u64,
}

impl ProjectSpace {
    pub(super) fn check(&self, required: u64) -> Result<()> {
        if let Some(free) = self.available_bytes {
            ensure!(
                free >= required,
                "The project drive has {:.1} MiB free. This stage needs about {:.1} MiB of additional space. Free space on that drive and retry.",
                free as f64 / 1_048_576.0,
                required as f64 / 1_048_576.0
            );
        }
        Ok(())
    }
}

/// Estimate additional project-volume storage, including files already present at
/// the peak of the next render. Model/runtime installations may be on another drive.
pub fn project_space(
    path: &Path,
    project: &Project,
    model: SeparationModel,
    lines: Option<&[Segment]>,
) -> Result<ProjectSpace> {
    let duration = project.duration_ms;
    let pcm = duration.saturating_mul(192); // 48 kHz, stereo, signed 16-bit
    let source_bytes = fs::metadata(path.join(&project.original))?.len();
    let silent = path.join("audio/no-source-audio").is_file();
    let dub_only = project.soundtrack_mode == SoundtrackMode::DubOnly;
    let skip = dub_only
        || silent
        || lines.is_some_and(<[Segment]>::is_empty)
        || path.join("audio/background.wav").is_file();
    let saved = (!skip).then(|| saved_layers(path, model)).flatten();
    let mut new_stems = 0u64;
    if !skip {
        match &saved {
            None if model == SeparationModel::SeedAudio => {
                // Seed retains a 16-bit background and derives float vocals.
                new_stems = pcm.saturating_mul(3);
            }
            None => {
                // Local separators produce two stereo float WAVs (four PCM-sized files).
                // Credit resumable partial stems already allocated on this drive.
                let folder = soundtrack_cache(path, model);
                let staging = path
                    .join(".work")
                    .join(folder.file_name().context("Invalid separator folder")?);
                for track in Layers::new(&staging).paths() {
                    let existing = fs::metadata(track).map_or(0, |file| file.len());
                    new_stems =
                        new_stems.saturating_add(pcm.saturating_mul(2).saturating_sub(existing));
                }
            }
            Some(layers) if layers.vocals.is_none() => new_stems = pcm.saturating_mul(2),
            _ => {}
        }
    }
    let build_stems = if !skip && saved.as_ref().is_none_or(|layers| layers.vocals.is_none()) {
        new_stems.saturating_add(pcm)
    } else {
        0
    };
    let new_dialogue =
        if skip || lines.is_some_and(|lines| dialogue_layers(path, model, lines).is_some()) {
            0
        } else {
            pcm.saturating_mul(2)
        };
    let dialogue_peak = new_stems.saturating_add(new_dialogue);
    let separation_bytes = build_stems.max(if lines.is_some() { dialogue_peak } else { 0 });
    let slot_ms = lines.map_or(duration, |lines| {
        lines.iter().fold(0u64, |sum, line| {
            sum.saturating_add(line.end_ms.saturating_sub(line.start_ms))
        })
    });
    let missing_voice_ms = lines.map_or(duration, |lines| {
        lines
            .iter()
            .filter(|line| {
                !path
                    .join(format!("audio/generated/segment_{:03}.wav", line.id))
                    .is_file()
            })
            .map(|line| line.end_ms.saturating_sub(line.start_ms))
            .fold(0u64, u64::saturating_add)
    });
    // Estimate a 24 kHz mono take in both the speech cache and generated folder.
    let voice_bytes = missing_voice_ms.saturating_mul(96);
    let transcript_audio =
        if lines.is_none() && !silent && !path.join("audio/original.wav").is_file() {
            duration.saturating_mul(32)
        } else {
            0
        };
    let aligned = slot_ms.saturating_mul(96); // mono, 48 kHz
    // Allow for the encoded audio and a second MP4 during atomic publication.
    let export = source_bytes.saturating_add(duration.saturating_mul(32));
    let scratch_bed = if skip && !silent && !dub_only { pcm } else { 0 };
    let render_bytes = build_stems.max(
        dialogue_peak
            .saturating_add(transcript_audio)
            .saturating_add(voice_bytes)
            .saturating_add(scratch_bed)
            .saturating_add(aligned)
            .saturating_add(pcm)
            .saturating_add(export.saturating_mul(2)),
    );
    Ok(ProjectSpace {
        separation_bytes,
        render_bytes,
        available_bytes: fs2::available_space(path).ok(),
    })
}
