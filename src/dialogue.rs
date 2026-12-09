//! Limits the separated voices to the spoken dialogue that the dub replaces.
//!
//! A separator such as BandIt isolates every voice in a soundtrack. A drama
//! also has laughter, crowds and songs between its lines, and replacing those
//! with silence makes scenes sound empty. The dub therefore removes only the
//! voice activity that overlaps a transcribed line, and returns the rest of
//! the voice layer to the soundtrack bed.

use crate::{
    media::{self, SAMPLE_RATE},
    storage,
};
use anyhow::{Context, Result, ensure};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use std::{
    fs::File,
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
};

/// Frames in one 10 ms loudness block.
const BLOCK: u64 = 480;
/// Voice activity this close to a line belongs to that line: transcription
/// timestamps can be several hundred milliseconds early or late.
const LINE_TOLERANCE: u64 = 19_200;
/// Silences shorter than 0.3 s stay inside one stretch of speech.
const PAUSE: u64 = 14_400;
/// Margin of 50 ms kept around each removed stretch for soft word edges.
const MARGIN: u64 = 2_400;
/// Stretches closer than 0.25 s are removed together, so short gaps do not
/// flicker between the original voices and the dub.
const MERGE_GAP: u64 = 12_000;
/// Length of the 30 ms fade at each edge of a removed stretch.
const FADE: u64 = 1_440;
/// Quietest level, -60 dBFS, that can count as voice activity.
const ACTIVITY_FLOOR: f32 = 0.001;

fn open(path: &Path) -> Result<WavReader<BufReader<File>>> {
    let reader =
        WavReader::open(path).with_context(|| format!("Read audio layer {}", path.display()))?;
    let spec = reader.spec();
    ensure!(
        spec.channels == 2 && spec.sample_rate == SAMPLE_RATE,
        "Audio layer must be 48 kHz stereo: {}",
        path.display()
    );
    Ok(reader)
}

/// Measures a 48 kHz stereo voice layer as root-mean-square amplitude in
/// 10 ms blocks. Returns the levels and the layer's length in frames.
pub(crate) fn voice_levels(path: &Path) -> Result<(Vec<f32>, u64)> {
    let mut reader = open(path)?;
    let frames = u64::from(reader.duration());
    let mut levels = Vec::with_capacity(usize::try_from(frames.div_ceil(BLOCK))?);
    let mut samples = media::normalized_samples(&mut reader);
    let mut remaining = frames;
    while remaining > 0 {
        let count = remaining.min(BLOCK) * 2;
        let mut energy = 0.0_f64;
        for _ in 0..count {
            let sample = f64::from(samples.next().context("Voice layer ended early")??);
            energy += sample * sample;
        }
        levels.push((energy / count as f64).sqrt() as f32);
        remaining -= count / 2;
    }
    Ok((levels, frames))
}

/// Chooses where the dub replaces the separated voices: every stretch of
/// voice activity that overlaps a dialogue line, plus the lines themselves.
/// Voices away from every line, such as laughter, a crowd or a song, stay in
/// the soundtrack. `levels` come from [`voice_levels`]; `lines` and the
/// returned ranges are in frames, and the ranges are sorted and disjoint.
pub(crate) fn dialogue_windows(
    levels: &[f32],
    lines: &[(u64, u64)],
    frames: u64,
) -> Vec<(u64, u64)> {
    let threshold = activity_threshold(levels);
    let mut stretches: Vec<(u64, u64)> = Vec::new();
    for (index, level) in levels.iter().enumerate() {
        if *level < threshold {
            continue;
        }
        let start = index as u64 * BLOCK;
        let end = (start + BLOCK).min(frames);
        match stretches.last_mut() {
            Some(last) if start <= last.1 + PAUSE => last.1 = end,
            _ => stretches.push((start, end)),
        }
    }
    let near_a_line = |&(start, end): &(u64, u64)| {
        lines.iter().any(|&(line_start, line_end)| {
            start < line_end + LINE_TOLERANCE && line_start < end + LINE_TOLERANCE
        })
    };
    let mut windows: Vec<_> = stretches
        .into_iter()
        .filter(near_a_line)
        .chain(lines.iter().copied())
        .map(|(start, end)| (start.saturating_sub(MARGIN), (end + MARGIN).min(frames)))
        .filter(|(start, end)| start < end)
        .collect();
    windows.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(windows.len());
    for (start, end) in windows {
        match merged.last_mut() {
            Some(last) if start <= last.1 + MERGE_GAP => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// The level above which a block counts as voice activity: 40 dB under the
/// loud speech of the layer, and never under -60 dBFS.
fn activity_threshold(levels: &[f32]) -> f32 {
    let mut audible: Vec<f32> = levels
        .iter()
        .copied()
        .filter(|level| *level >= ACTIVITY_FLOOR)
        .collect();
    if audible.is_empty() {
        return ACTIVITY_FLOOR;
    }
    let rank = (audible.len() - 1) * 95 / 100;
    let (_, loud, _) = audible.select_nth_unstable_by(rank, f32::total_cmp);
    (*loud * 0.01).max(ACTIVITY_FLOOR)
}

/// The share of the voice layer that the dub replaces at each frame: 1 inside
/// a window and 0 away from it, with a raised-cosine fade just outside each
/// edge. Frames must be read in order.
struct Gate<'a> {
    windows: &'a [(u64, u64)],
    next: usize,
}

impl Gate<'_> {
    fn gain(&mut self, frame: u64) -> f32 {
        while self
            .windows
            .get(self.next)
            .is_some_and(|&(_, end)| end + FADE <= frame)
        {
            self.next += 1;
        }
        let Some(&(start, end)) = self.windows.get(self.next) else {
            return 0.0;
        };
        let position = if frame < start {
            FADE as f64 - (start - frame) as f64
        } else if frame >= end {
            (end + FADE - frame) as f64
        } else {
            return 1.0;
        };
        if position <= 0.0 {
            return 0.0;
        }
        (0.5 - 0.5 * (std::f64::consts::PI * position / FADE as f64).cos()) as f32
    }
}

/// Writes the voices the dub replaces to `dialogue`, and everything else, the
/// background plus the voices outside `windows`, to `bed`. Together they add
/// up to the separated soundtrack. Both are 16-bit 48 kHz stereo WAV files.
pub(crate) fn split_dialogue(
    vocals: &Path,
    background: &[PathBuf],
    windows: &[(u64, u64)],
    dialogue: &Path,
    bed: &Path,
) -> Result<()> {
    let mut voice = open(vocals)?;
    let mut layers = background
        .iter()
        .map(|path| open(path))
        .collect::<Result<Vec<_>>>()?;
    let frames = voice.duration();
    ensure!(
        layers.iter().all(|layer| layer.duration() == frames),
        "Audio layers have different lengths"
    );
    let spec = WavSpec {
        channels: 2,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let pcm = |value: f32| (value * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
    storage::atomic_write(bed, |bed_file| {
        storage::atomic_write(dialogue, |dialogue_file| {
            let mut dialogue_out = WavWriter::new(BufWriter::new(dialogue_file), spec)?;
            let mut bed_out = WavWriter::new(BufWriter::new(&mut *bed_file), spec)?;
            let mut voice_samples = media::normalized_samples(&mut voice);
            let mut layer_samples: Vec<_> = layers
                .iter_mut()
                .map(|layer| media::normalized_samples(layer))
                .collect();
            let mut gate = Gate { windows, next: 0 };
            for frame in 0..u64::from(frames) {
                let gain = gate.gain(frame);
                for _ in 0..2 {
                    let voice = voice_samples.next().context("Voice layer ended early")??;
                    let mut rest = 0.0;
                    for samples in &mut layer_samples {
                        rest += samples.next().context("Audio layer ended early")??;
                    }
                    dialogue_out.write_sample(pcm(voice * gain))?;
                    bed_out.write_sample(pcm(rest + voice * (1.0 - gain)))?;
                }
            }
            dialogue_out.finalize()?;
            bed_out.finalize()?;
            Ok(())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 48_000;

    /// Loudness blocks with speech at -20 dBFS inside `active` (in seconds)
    /// and a separation residue at -70 dBFS elsewhere.
    fn levels(seconds: f64, active: &[(f64, f64)]) -> (Vec<f32>, u64) {
        let frames = (seconds * SECOND as f64) as u64;
        let levels = (0..frames.div_ceil(BLOCK))
            .map(|block| {
                let time = (block * BLOCK) as f64 / SECOND as f64;
                if active.iter().any(|(start, end)| (*start..*end).contains(&time)) {
                    0.1
                } else {
                    0.000_3
                }
            })
            .collect();
        (levels, frames)
    }

    fn at(seconds: f64) -> u64 {
        (seconds * SECOND as f64) as u64
    }

    #[test]
    fn keeps_voices_away_from_dialogue_lines() {
        // A line from 1 s to 3 s and a laugh from 6 s to 7 s.
        let (levels, frames) = levels(10.0, &[(1.0, 3.0), (6.0, 7.0)]);
        let windows = dialogue_windows(&levels, &[(at(1.0), at(3.0))], frames);
        assert_eq!(windows, [(at(1.0) - MARGIN, at(3.0) + MARGIN)]);
    }

    #[test]
    fn removes_the_whole_utterance_when_timestamps_are_off() {
        // Speech from 1 s to 3.5 s with a short pause, transcribed as 1.3-3.1 s.
        let (levels, frames) = levels(10.0, &[(1.0, 2.0), (2.2, 3.5)]);
        let windows = dialogue_windows(&levels, &[(at(1.3), at(3.1))], frames);
        assert_eq!(windows, [(at(1.0) - MARGIN, at(3.5) + MARGIN)]);
    }

    #[test]
    fn joins_lines_separated_by_a_short_gap() {
        let (levels, frames) = levels(10.0, &[(1.0, 2.0), (2.1, 3.0)]);
        let lines = [(at(1.0), at(2.0)), (at(2.1), at(3.0))];
        assert_eq!(dialogue_windows(&levels, &lines, frames).len(), 1);
    }

    #[test]
    fn falls_back_to_the_lines_in_a_silent_voice_layer() {
        let frames = at(4.0);
        let levels = vec![0.0; usize::try_from(frames / BLOCK).unwrap()];
        let windows = dialogue_windows(&levels, &[(at(1.0), at(2.0))], frames);
        assert_eq!(windows, [(at(1.0) - MARGIN, at(2.0) + MARGIN)]);
    }

    #[test]
    fn fades_in_and_out_around_each_window() {
        let windows = [(10_000, 20_000)];
        let mut gate = Gate { windows: &windows, next: 0 };
        let gains: Vec<f32> = [0, 10_000 - FADE, 10_000 - FADE / 2, 10_000, 19_999, 20_000 + FADE / 2, 20_000 + FADE, 40_000]
            .into_iter()
            .map(|frame| gate.gain(frame))
            .collect();
        assert_eq!(gains[0], 0.0);
        assert_eq!(gains[1], 0.0);
        assert!((gains[2] - 0.5).abs() < 0.01);
        assert_eq!(gains[3], 1.0);
        assert_eq!(gains[4], 1.0);
        assert!((gains[5] - 0.5).abs() < 0.01);
        assert_eq!(gains[6], 0.0);
        assert_eq!(gains[7], 0.0);
    }

    fn write(path: &Path, signal: impl Fn(u64) -> f32) -> Result<()> {
        let mut wav = WavWriter::create(
            path,
            WavSpec {
                channels: 2,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 32,
                sample_format: SampleFormat::Float,
            },
        )?;
        for frame in 0..SECOND {
            wav.write_sample(signal(frame))?;
            wav.write_sample(signal(frame))?;
        }
        Ok(wav.finalize()?)
    }

    fn read(path: &Path) -> Result<Vec<f32>> {
        let mut reader = WavReader::open(path)?;
        media::normalized_samples(&mut reader).collect()
    }

    #[test]
    fn splits_the_voices_without_losing_audio() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = |name: &str| folder.path().join(name);
        let voice = |frame: u64| (frame as f32 * 0.039).sin() * 0.25;
        let music = |frame: u64| (frame as f32 * 0.011).sin() * 0.25;
        write(&path("vocals.wav"), voice)?;
        write(&path("music.wav"), music)?;
        let windows = [(12_000, 24_000)];
        split_dialogue(
            &path("vocals.wav"),
            &[path("music.wav")],
            &windows,
            &path("dialogue.wav"),
            &path("bed.wav"),
        )?;
        let dialogue = read(&path("dialogue.wav"))?;
        let bed = read(&path("bed.wav"))?;
        for frame in [0, 6_000, 12_000, 18_000, 23_999, 30_000, 47_999] {
            let index = usize::try_from(frame * 2)?;
            let inside = (12_000..24_000).contains(&frame);
            let expected_dialogue = if inside { voice(frame) } else { 0.0 };
            assert!((dialogue[index] - expected_dialogue).abs() < 1e-4, "dialogue at {frame}");
            let total = dialogue[index] + bed[index];
            assert!((total - voice(frame) - music(frame)).abs() < 1e-4, "sum at {frame}");
        }
        Ok(())
    }
}
