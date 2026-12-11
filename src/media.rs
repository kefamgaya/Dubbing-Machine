use crate::{project::Segment, storage, tools::MediaTools};
use anyhow::{Context, Result, bail, ensure};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use serde::Deserialize;
use std::{
    io::Write,
    path::{Path, PathBuf},
};
use tokio::process::Command;

pub(crate) const SAMPLE_RATE: u32 = 48_000;
const BLOCK_FRAMES: usize = 4096;

#[derive(Deserialize)]
struct Probe {
    streams: Vec<Duration>,
    format: Duration,
}

#[derive(Deserialize)]
struct Duration {
    duration: Option<String>,
}

pub async fn video_duration(tools: &MediaTools, path: &Path) -> Result<u64> {
    let mut cmd = Command::new(&tools.ffprobe);
    cmd.args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-select_streams",
        "V:0",
        "-show_entries",
        "stream=duration:format=duration",
        "-of",
        "json",
    ])
    .arg(path);
    let probe: Probe = serde_json::from_slice(&run(cmd).await?)?;
    let stream = probe
        .streams
        .first()
        .context("Source must contain a video stream")?;
    let duration = stream
        .duration
        .iter()
        .chain(probe.format.duration.iter())
        .filter_map(|value| value.parse::<f64>().ok())
        .find(|value| value.is_finite() && *value > 0.0)
        .context("Could not read the video duration")?;
    let milliseconds = (duration * 1000.0).round() as u64;
    ensure!(milliseconds > 0, "Source video has zero duration");
    Ok(milliseconds)
}

pub async fn extract_dialogue_input(
    tools: &MediaTools,
    source: &Path,
    output: &Path,
    duration_ms: u64,
) -> Result<()> {
    transcode(
        tools,
        source,
        output,
        &[
            "-map",
            "0:a:0",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-af",
            "apad",
            "-t",
            &seconds(duration_ms),
        ],
    )
    .await
}

pub async fn audio_chunk(
    tools: &MediaTools,
    source: &Path,
    output: &Path,
    start_ms: u64,
    length_ms: u64,
) -> Result<()> {
    transcode(
        tools,
        source,
        output,
        &["-ss", &seconds(start_ms), "-t", &seconds(length_ms)],
    )
    .await
}

pub(crate) async fn seed_audio_input(
    tools: &MediaTools,
    source: &Path,
    directory: &Path,
    start_ms: u64,
    length_ms: u64,
) -> Result<PathBuf> {
    let mut cmd = ffmpeg(tools);
    cmd.args([
        "-protocol_whitelist",
        "file,pipe",
        "-ss",
        &seconds(start_ms),
        "-i",
    ])
    .arg(source)
    .args([
        "-map",
        "0:a:0",
        "-map_metadata",
        "-1",
        "-vn",
        "-af",
        "apad",
        "-t",
        &seconds(length_ms),
        "-ar",
        "44100",
        "-ac",
        "2",
    ]);
    let output = if tools.mp3_encoder {
        cmd.args(["-c:a", "libmp3lame", "-b:a", "224k"]);
        directory.join("input.mp3")
    } else {
        cmd.args(["-c:a", "pcm_s16le"]);
        directory.join("input.wav")
    };
    cmd.arg(&output);
    run(cmd).await.context("Prepare audio for Seed Audio 1.5")?;
    Ok(output)
}

pub async fn align_speech(
    tools: &MediaTools,
    source: &Path,
    output: &Path,
    slot_ms: u64,
) -> Result<()> {
    let reader = WavReader::open(source)?;
    let source_seconds = f64::from(reader.duration()) / f64::from(reader.spec().sample_rate);
    ensure!(
        source_seconds > 0.0 && slot_ms > 0,
        "Empty speech or time slot"
    );
    drop(reader);

    let mut tempo = source_seconds / (slot_ms as f64 / 1000.0);
    let mut filters = Vec::new();
    while tempo > 2.0 {
        filters.push("atempo=2".to_owned());
        tempo /= 2.0;
    }
    if tempo > 1.0 {
        filters.push(format!("atempo={tempo:.8}"));
    }
    filters.push("apad".into());
    transcode(
        tools,
        source,
        output,
        &[
            "-af",
            &filters.join(","),
            "-ac",
            "1",
            "-ar",
            &SAMPLE_RATE.to_string(),
            "-t",
            &seconds(slot_ms),
        ],
    )
    .await
}

pub async fn normalize_background(
    tools: &MediaTools,
    source: &Path,
    output: &Path,
    duration_ms: u64,
) -> Result<()> {
    transcode(
        tools,
        source,
        output,
        &[
            "-map",
            "0:a:0",
            "-af",
            "aresample=48000:async=1:first_pts=0,apad",
            "-ac",
            "2",
            "-ar",
            &SAMPLE_RATE.to_string(),
            "-t",
            &seconds(duration_ms),
        ],
    )
    .await
}

/// Prepare a quiet music bed of exactly the project length. Short tracks loop.
pub async fn prepare_music(
    tools: &MediaTools,
    source: &Path,
    output: &Path,
    duration_ms: u64,
) -> Result<()> {
    let mut cmd = ffmpeg(tools);
    cmd.args([
        "-protocol_whitelist",
        "file,pipe",
        "-stream_loop",
        "-1",
        "-i",
    ])
    .arg(source)
    .args([
        "-map",
        "0:a:0",
        "-vn",
        "-af",
        "aresample=48000:async=1:first_pts=0,volume=0.2,apad",
        "-ac",
        "2",
        "-ar",
        &SAMPLE_RATE.to_string(),
        "-c:a",
        "pcm_s16le",
        "-t",
        &seconds(duration_ms),
    ])
    .arg(output);
    run(cmd).await.context("Prepare background music")?;
    let wav = WavReader::open(output)?;
    ensure!(
        u64::from(wav.duration()) == frames(duration_ms)?,
        "Background music could not fill the video duration"
    );
    Ok(())
}

pub async fn mux(
    tools: &MediaTools,
    source: &Path,
    mix: &Path,
    output: &Path,
    duration_ms: u64,
) -> Result<()> {
    let command = |video_options: &[&str]| {
        let mut cmd = ffmpeg(tools);
        cmd.args(["-protocol_whitelist", "file,pipe", "-i"])
            .arg(source)
            .args(["-protocol_whitelist", "file,pipe", "-i"])
            .arg(mix)
            .args(["-map", "0:V:0", "-map", "1:a:0"])
            .args(video_options)
            .args([
                "-c:a",
                "aac",
                "-movflags",
                "+faststart",
                "-t",
                &seconds(duration_ms),
            ])
            .arg(output);
        cmd
    };
    if compatible_h264(tools, source).await.unwrap_or(false)
        && run(command(&["-c:v", "copy"])).await.is_ok()
    {
        return Ok(());
    }
    let encoder = if tools.h264_encoder {
        ["-c:v", "libx264", "-preset", "fast"]
    } else {
        ["-c:v", "mpeg4", "-q:v", "3"]
    };
    let mut options = encoder.to_vec();
    options.extend([
        "-pix_fmt",
        "yuv420p",
        "-vf",
        "pad=ceil(iw/2)*2:ceil(ih/2)*2",
    ]);
    run(command(&options)).await?;
    Ok(())
}

pub async fn make_preview(tools: &MediaTools, source: &Path, output: &Path) -> Result<()> {
    let mut cmd = ffmpeg(tools);
    cmd.args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(source)
        .args(["-map", "0:V:0", "-map", "0:a:0?", "-ac", "2", "-sn", "-dn"]);
    let scale = "scale=w='min(1280,iw)':h='min(720,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2";
    if output.extension().is_some_and(|ext| ext == "webm") {
        cmd.args([
            "-c:v",
            "libvpx",
            "-deadline",
            "realtime",
            "-cpu-used",
            "6",
            "-b:v",
            "1M",
            "-vf",
            scale,
            "-c:a",
            "libvorbis",
        ]);
    } else {
        if compatible_h264(tools, source).await? {
            cmd.args(["-c:v", "copy"]);
        } else {
            ensure!(
                tools.h264_encoder,
                "FFmpeg needs H.264 encoding to create an MP4 preview"
            );
            cmd.args([
                "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-vf", scale,
            ]);
        }
        cmd.args(["-c:a", "aac", "-movflags", "+faststart"]);
    }
    cmd.arg(output);
    run(cmd).await?;
    Ok(())
}

async fn compatible_h264(tools: &MediaTools, source: &Path) -> Result<bool> {
    let mut cmd = Command::new(&tools.ffprobe);
    cmd.args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-select_streams",
        "V:0",
        "-show_entries",
        "stream=codec_name,pix_fmt",
        "-of",
        "json",
    ])
    .arg(source);
    let data: serde_json::Value = serde_json::from_slice(&run(cmd).await?)?;
    let stream = &data["streams"][0];
    Ok(stream["codec_name"] == "h264" && stream["pix_fmt"] == "yuv420p")
}

pub async fn has_audio(tools: &MediaTools, source: &Path) -> Result<bool> {
    let mut cmd = Command::new(&tools.ffprobe);
    cmd.args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-select_streams",
        "a:0",
        "-show_entries",
        "stream=index",
        "-of",
        "csv=p=0",
    ])
    .arg(source);
    Ok(!run(cmd).await?.is_empty())
}

pub struct Clip {
    pub start_ms: u64,
    pub end_ms: u64,
    pub path: PathBuf,
}

/// The audio bed under the dubbed voices.
pub(crate) enum Soundtrack {
    /// A 48 kHz stereo soundtrack played as is: the original audio of a video
    /// without dialogue, a music-and-effects track the user supplied, or the
    /// separated soundtrack without the speech of the dubbed lines.
    Bed(PathBuf),
}

/// Reads a 48 kHz stereo WAV as interleaved samples scaled to -1.0..1.0.
pub(crate) fn normalized_samples(
    reader: &mut WavReader<std::io::BufReader<std::fs::File>>,
) -> Box<dyn Iterator<Item = Result<f32>> + '_> {
    let spec = reader.spec();
    match spec.sample_format {
        SampleFormat::Float => Box::new(
            reader
                .samples::<f32>()
                .map(|sample| -> Result<f32> { Ok(sample?) }),
        ),
        SampleFormat::Int => {
            let scale = 2f32.powi(i32::from(spec.bits_per_sample) - 1);
            Box::new(
                reader
                    .samples::<i32>()
                    .map(move |sample| -> Result<f32> { Ok(sample? as f32 / scale) }),
            )
        }
    }
}

/// Writes the gain-weighted sum of equally long 48 kHz stereo WAV files as a
/// 32-bit float WAV. Used to merge legacy music and effects stems and to derive
/// a vocals layer as the original minus its background.
pub(crate) fn combine_tracks(inputs: &[(&Path, f32)], output: &Path) -> Result<()> {
    let mut readers = inputs
        .iter()
        .map(|(path, gain)| {
            let reader = WavReader::open(path)
                .with_context(|| format!("Read audio layer {}", path.display()))?;
            let spec = reader.spec();
            ensure!(
                spec.channels == 2 && spec.sample_rate == SAMPLE_RATE,
                "Audio layer must be 48 kHz stereo: {}",
                path.display()
            );
            Ok((reader, *gain))
        })
        .collect::<Result<Vec<_>>>()?;
    let frames = readers
        .iter()
        .map(|(reader, _)| reader.duration())
        .min()
        .context("Choose at least one audio layer")?;
    ensure!(
        readers
            .iter()
            .all(|(reader, _)| reader.duration() == frames),
        "Audio layers have different lengths"
    );
    storage::atomic_write(output, |file| {
        let mut writer = WavWriter::new(
            std::io::BufWriter::new(file),
            WavSpec {
                channels: 2,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 32,
                sample_format: SampleFormat::Float,
            },
        )?;
        let mut sources = readers
            .iter_mut()
            .map(|(reader, gain)| (normalized_samples(reader), *gain))
            .collect::<Vec<_>>();
        for _ in 0..u64::from(frames) * 2 {
            let mut value = 0.0;
            for (samples, gain) in &mut sources {
                value += samples.next().context("Audio layer ended early")?? * *gain;
            }
            writer.write_sample(value)?;
        }
        writer.finalize()?;
        Ok(())
    })
}

pub(crate) fn mix_timeline(
    clips: &[Clip],
    soundtrack: Option<Soundtrack>,
    output: &Path,
    duration_ms: u64,
) -> Result<()> {
    let end = frames(duration_ms)?;
    ensure!(
        end < u64::from(u32::MAX) / 4 - 64,
        "Video exceeds the WAV mixer size limit"
    );
    let mut ordered = clips
        .iter()
        .map(|clip| {
            ensure!(
                clip.start_ms < clip.end_ms && clip.end_ms <= duration_ms,
                "Invalid clip range"
            );
            Ok((frames(clip.start_ms)?, frames(clip.end_ms)?, &clip.path))
        })
        .collect::<Result<Vec<_>>>()?;
    ordered.sort_by_key(|clip| clip.0);
    let mut remaining = ordered.into_iter().peekable();
    let mut active = Vec::new();
    let mut bed = match &soundtrack {
        Some(Soundtrack::Bed(path)) => vec![
            WavReader::open(path)
                .with_context(|| format!("Read the soundtrack {}", path.display()))?,
        ],
        None => Vec::new(),
    };
    let mut writer = WavWriter::create(
        output,
        WavSpec {
            channels: 2,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        },
    )?;
    let mut buffer = vec![0.0_f32; BLOCK_FRAMES * 2];

    for start in (0..end).step_by(BLOCK_FRAMES) {
        let stop = (start + BLOCK_FRAMES as u64).min(end);
        let block = &mut buffer[..(stop - start) as usize * 2];
        block.fill(0.0);
        for track in &mut bed {
            let mut samples = normalized_samples(track);
            for target in block.iter_mut() {
                *target += samples.next().context("Soundtrack ended early")?? * 32768.0;
            }
        }
        active.retain(|&(_, clip_end, _)| clip_end > start);
        while let Some(clip) = remaining.next_if(|clip| clip.0 < stop) {
            active.push(clip);
        }
        for &(clip_start, clip_end, path) in &active {
            let first = start.max(clip_start);
            let last = stop.min(clip_end);
            let mut voice = WavReader::open(path)?;
            voice.seek((first - clip_start) as u32)?;
            let offset = (first - start) as usize * 2;
            let length = (last - first) as usize * 2;
            for (pair, sample) in block[offset..offset + length]
                .chunks_exact_mut(2)
                .zip(voice.samples::<i16>())
            {
                let sample = f32::from(sample?) * 0.85;
                pair[0] += sample;
                pair[1] += sample;
            }
        }
        for sample in block {
            writer.write_sample(
                sample
                    .round()
                    .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16,
            )?;
        }
    }
    writer.finalize()?;
    Ok(())
}

pub fn subtitles<'a>(
    path: &Path,
    segments: &'a [Segment],
    text: impl Fn(&'a Segment) -> &'a str,
) -> Result<()> {
    storage::atomic_write(path, |file| {
        for (index, segment) in segments.iter().enumerate() {
            let clean = text(segment)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            writeln!(
                file,
                "{}\n{} --> {}\n{}\n",
                index + 1,
                timestamp(segment.start_ms),
                timestamp(segment.end_ms),
                clean
            )?;
        }
        Ok(())
    })
}

pub fn write_pcm_wav(path: &Path, pcm: &[u8], rate: u32) -> Result<()> {
    ensure!(
        !pcm.is_empty() && pcm.len().is_multiple_of(2) && rate > 0,
        "Invalid PCM speech data"
    );
    storage::atomic_write(path, |file| {
        let mut wav = WavWriter::new(
            std::io::BufWriter::new(file),
            WavSpec {
                channels: 1,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
            },
        )?;
        for pair in pcm.chunks_exact(2) {
            wav.write_sample(i16::from_le_bytes([pair[0], pair[1]]))?;
        }
        wav.finalize()?;
        Ok(())
    })
}

pub(crate) fn frames(ms: u64) -> Result<u64> {
    ms.checked_mul(u64::from(SAMPLE_RATE / 1000))
        .context("Audio timestamp is too large")
}

fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

fn timestamp(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02},{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

async fn transcode(
    tools: &MediaTools,
    source: &Path,
    output: &Path,
    options: &[&str],
) -> Result<()> {
    let mut cmd = ffmpeg(tools);
    cmd.args(["-protocol_whitelist", "file,pipe", "-i"])
        .arg(source)
        .args(options)
        .args(["-vn", "-c:a", "pcm_s16le"])
        .arg(output);
    run(cmd).await?;
    Ok(())
}

fn ffmpeg(tools: &MediaTools) -> Command {
    let mut cmd = Command::new(&tools.ffmpeg);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    cmd
}

async fn run(mut cmd: Command) -> Result<Vec<u8>> {
    let program = cmd.as_std().get_program().to_string_lossy().into_owned();
    let output = cmd
        .kill_on_drop(true)
        .output()
        .await
        .with_context(|| format!("Start {program}"))?;
    if !output.status.success() {
        bail!(
            "{program} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

pub async fn thumbnail(
    tools: &MediaTools,
    source: &Path,
    output: &Path,
    duration_ms: u64,
) -> Result<()> {
    let mut cmd = ffmpeg(tools);
    cmd.args([
        "-ss",
        &seconds((duration_ms / 10).min(3000)),
        "-protocol_whitelist",
        "file,pipe",
        "-i",
    ])
    .arg(source)
    .args([
        "-map",
        "0:V:0",
        "-frames:v",
        "1",
        "-vf",
        "scale=320:-2",
        "-q:v",
        "3",
        "-update",
        "1",
    ])
    .arg(output);
    run(cmd).await?;
    Ok(())
}
