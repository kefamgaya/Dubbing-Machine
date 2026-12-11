use anyhow::{Result, bail, ensure};
use dubbing_machine::{
    media,
    pipeline::{self, ManualStage, RunMode, Through},
    project::{self, Progress, Stage},
    providers::{Inference, InferenceEngine, Provider, Settings, Speech, Usage, Utterance},
    storage,
    tools::MediaTools,
};
use std::{
    cell::{Cell, RefCell},
    fs,
    process::Command,
};

/// Saves separated BandIt audio: a 300 Hz voice, 500 Hz music and a 900 Hz
/// effect between 0.6 s and 0.7 s. `legacy` writes the three-stem layout of
/// earlier versions; otherwise the vocals and music-and-effects layers.
fn save_fixture_stems(project: &std::path::Path, legacy: bool) -> Result<()> {
    let directory = project.join("audio/bandit-v2");
    fs::create_dir(&directory)?;
    let tone = |frequency: f32, frame: u32| {
        (std::f32::consts::TAU * frequency * frame as f32 / 48_000.0).sin() * 0.05
    };
    let effect = |frame: u32| {
        if (28_800..33_600).contains(&frame) {
            tone(900.0, frame)
        } else {
            0.0
        }
    };
    let tracks: Vec<(&str, Box<dyn Fn(u32) -> f32>)> = if legacy {
        vec![
            ("dialogue", Box::new(move |frame| tone(300.0, frame))),
            ("music", Box::new(move |frame| tone(500.0, frame))),
            ("effects", Box::new(effect)),
        ]
    } else {
        vec![
            ("vocals", Box::new(move |frame| tone(300.0, frame))),
            (
                "music-and-effects",
                Box::new(move |frame| tone(500.0, frame) + effect(frame)),
            ),
        ]
    };
    for (name, signal) in tracks {
        let mut wav = hound::WavWriter::create(
            directory.join(format!("{name}.wav")),
            hound::WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )?;
        for frame in 0..115_200 {
            let sample = signal(frame);
            wav.write_sample(sample)?;
            wav.write_sample(sample)?;
        }
        wav.finalize()?;
    }
    Ok(())
}

/// Checks that an export replaced the original voice everywhere and kept the
/// music and effects under the generated dialogue.
fn assert_dubbed_mix(export: &std::path::Path) -> Result<()> {
    let samples = read_export_audio(export)?;
    let pause = &samples[4800..9600];
    let line_and_effect = &samples[28_800..33_600];
    assert!(
        tone_at(pause, 300.0) < 250.0,
        "original voice removed between lines"
    );
    assert!(tone_at(pause, 500.0) > 900.0, "music kept between lines");
    assert!(
        tone_at(line_and_effect, 300.0) < 250.0,
        "original dialogue suppressed"
    );
    assert!(
        tone_at(line_and_effect, 500.0) > 900.0,
        "music under the new dialogue"
    );
    assert!(
        tone_at(line_and_effect, 900.0) > 900.0,
        "effects under the new dialogue"
    );
    assert!(
        tone_at(line_and_effect, 240.0) > 700.0,
        "generated dialogue"
    );
    Ok(())
}

fn read_export_audio(export: &std::path::Path) -> Result<Vec<i16>> {
    let raw = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(export)
        .args([
            "-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "s16le", "-",
        ])
        .output()?;
    ensure!(
        raw.status.success(),
        "{}",
        String::from_utf8_lossy(&raw.stderr)
    );
    Ok(raw
        .stdout
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect())
}

fn tone_at(samples: &[i16], frequency: f32) -> f32 {
    let (real, imaginary) =
        samples
            .iter()
            .enumerate()
            .fold((0.0, 0.0), |(real, imaginary), (i, sample)| {
                let (sin, cos) =
                    (std::f32::consts::TAU * frequency * i as f32 / 48_000.0).sin_cos();
                (
                    real + f32::from(*sample) * cos,
                    imaginary + f32::from(*sample) * sin,
                )
            });
    2.0 * real.hypot(imaginary) / samples.len() as f32
}

#[derive(Default)]
struct Fixture {
    transcriptions: Cell<usize>,
    translations: Cell<usize>,
    speech: Cell<usize>,
    fail_speech_at: Cell<Option<usize>>,
    voice_names: RefCell<Vec<String>>,
}

fn reply<T>(data: T) -> Inference<T> {
    Inference {
        data,
        usage: Usage {
            provider: Provider::Gemini,
            model: "fixture".into(),
            request_id: None,
            metrics: serde_json::json!({"total_tokens": 1}),
            received_at_ns: None,
            stage: None,
            estimated_usd: Some(0.005),
        },
    }
}

impl InferenceEngine for Fixture {
    async fn transcribe(
        &self,
        wav: &[u8],
        _: &str,
        length_ms: u64,
    ) -> Result<Inference<Vec<Utterance>>> {
        assert!(wav.starts_with(b"RIFF") && length_ms == 2400);
        self.transcriptions.set(self.transcriptions.get() + 1);
        Ok(reply(
            [
                (
                    300,
                    850,
                    "Hello",
                    "one",
                    dubbing_machine::voice::VoiceProfile::Masculine,
                    "Puck",
                ),
                (
                    1200,
                    2050,
                    "Goodbye",
                    "two",
                    dubbing_machine::voice::VoiceProfile::Feminine,
                    "Aoede",
                ),
            ]
            .map(
                |(start_ms, end_ms, text, speaker, profile, voice)| Utterance {
                    start_ms,
                    end_ms,
                    speaker: speaker.into(),
                    text: text.into(),
                    voice_profile: Some(profile),
                    voice_hint: Some(voice.into()),
                    assigned_voice: None,
                },
            )
            .into(),
        ))
    }

    async fn translate(&self, text: &str, _: &str, _: &str, _: u64) -> Result<Inference<String>> {
        let call = self.translations.get() + 1;
        self.translations.set(call);
        if call == 2 {
            bail!("simulated outage");
        }
        let mut translated = reply(if text == "Hello" { "Habari" } else { "Kwaheri" }.into());
        translated.usage.provider = Provider::OpenRouter;
        translated.usage.metrics = serde_json::json!({"cost": 0.007});
        translated.usage.estimated_usd = None;
        Ok(translated)
    }

    async fn speak(&self, _: &str, _: &str, voice: &str) -> Result<Inference<Speech>> {
        let call = self.speech.get() + 1;
        self.speech.set(call);
        if self.fail_speech_at.get() == Some(call) {
            bail!("Gemini returned HTTP 429");
        }
        self.voice_names.borrow_mut().push(voice.into());
        let bytes = (0..24_000)
            .flat_map(|i| (if i % 100 < 50 { 3500_i16 } else { -3500 }).to_le_bytes())
            .collect();
        Ok(reply(Speech::Pcm {
            bytes,
            rate: 24_000,
        }))
    }
}

#[tokio::test]
async fn resumes_and_renders_a_portable_project() -> Result<()> {
    let data = tempfile::tempdir()?;
    let media = MediaTools::system().await?;
    let video = data.path().join("sample.mp4");
    let created = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=160x96:r=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=300",
            "-t",
            "2.4",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
        ])
        .arg(&video)
        .output()?;
    ensure!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );

    let project =
        project::import(&media, data.path(), "Demo", &video, "English", "Swahili").await?;
    save_fixture_stems(&project, true)?;
    let inference = Fixture::default();
    let settings = Settings::default();
    pipeline::run(
        &project,
        &settings,
        &inference,
        RunMode::Only(ManualStage::Separate),
        Some(&media),
    )
    .await?;
    let status: Progress = storage::load(&project.join("progress.json"))?;
    assert_eq!(status.stage, Stage::SoundtrackReady);
    let layers = pipeline::saved_layers(&project, settings.separation_model).unwrap();
    assert!(
        layers
            .vocals
            .is_some_and(|vocals| vocals.ends_with("dialogue.wav")),
        "earlier three-stem projects keep their dialogue as the vocals layer"
    );
    assert_eq!(layers.background.len(), 2);
    assert_eq!(inference.transcriptions.get(), 0);
    assert_eq!(inference.translations.get(), 0);
    assert_eq!(inference.speech.get(), 0);
    let prerequisite = pipeline::run(
        &project,
        &settings,
        &inference,
        RunMode::Only(ManualStage::Translate),
        None,
    )
    .await
    .unwrap_err();
    assert!(
        prerequisite
            .to_string()
            .contains("Run the transcription stage first")
    );
    assert_eq!(inference.transcriptions.get(), 0);
    pipeline::run(
        &project,
        &settings,
        &inference,
        RunMode::Only(ManualStage::Transcribe),
        Some(&media),
    )
    .await?;
    assert_eq!(inference.translations.get(), 0);
    assert_eq!(inference.speech.get(), 0);
    let error = pipeline::run(
        &project,
        &settings,
        &inference,
        RunMode::Through(Through::Export),
        Some(&media),
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "simulated outage");
    let status: Progress = storage::load(&project.join("progress.json"))?;
    assert_eq!(status.stage, Stage::Translating);
    assert_eq!((status.completed, status.total), (1, 2));
    assert_eq!(status.last_error.as_deref(), Some("simulated outage"));

    let missing = pipeline::run(
        &project,
        &settings,
        &inference,
        RunMode::Only(ManualStage::Dub),
        Some(&media),
    )
    .await
    .unwrap_err();
    assert!(
        missing
            .to_string()
            .contains("Run the translation stage first")
    );
    assert_eq!(inference.speech.get(), 0);
    pipeline::run(
        &project,
        &settings,
        &inference,
        RunMode::Only(ManualStage::Translate),
        None,
    )
    .await?;
    assert_eq!(inference.speech.get(), 0);
    pipeline::run(
        &project,
        &settings,
        &inference,
        RunMode::Only(ManualStage::Dub),
        Some(&media),
    )
    .await?;
    pipeline::run(
        &project,
        &settings,
        &inference,
        RunMode::Through(Through::Export),
        Some(&media),
    )
    .await?;
    assert_eq!(inference.transcriptions.get(), 1);
    assert_eq!(inference.translations.get(), 3);
    assert_eq!(inference.speech.get(), 2);
    assert_eq!(*inference.voice_names.borrow(), ["Puck", "Aoede"]);
    let ledger: serde_json::Value = storage::load(&project.join("usage.json"))?;
    assert_eq!(ledger.as_object().unwrap().len(), 5);
    let cost = dubbing_machine::cost::report(&project)?;
    assert!((cost.total_api_cost_usd.unwrap() - 0.029).abs() < 0.000_000_1);
    assert!((cost.reported_usd - 0.014).abs() < 0.000_000_1);
    assert!((cost.estimated_usd - 0.015).abs() < 0.000_000_1);
    assert_eq!(cost.unknown_requests, 0);
    use dubbing_machine::cost::CostStage;
    assert_eq!(cost.stages[&CostStage::Transcription].requests, 1);
    assert_eq!(cost.stages[&CostStage::Translation].requests, 2);
    assert_eq!(cost.stages[&CostStage::Dubbing].requests, 2);

    let status: Progress = storage::load(&project.join("progress.json"))?;
    assert_eq!(status.stage, Stage::Complete);
    assert!(status.last_error.is_none());
    let subtitles = fs::read_to_string(project.join("subtitles/swahili.srt"))?;
    assert!(subtitles.contains("00:00:00,300 --> 00:00:00,850\nHabari"));
    assert!(subtitles.contains("00:00:01,200 --> 00:00:02,050\nKwaheri"));

    let automatic = project::import(
        &media,
        data.path(),
        "Automatic",
        &video,
        "English",
        "Swahili",
    )
    .await?;
    save_fixture_stems(&automatic, false)?;
    pipeline::run(
        &automatic,
        &settings,
        &inference,
        RunMode::Through(Through::Export),
        Some(&media),
    )
    .await?;
    assert_eq!(inference.transcriptions.get(), 2);
    assert_eq!(inference.translations.get(), 5);
    assert_eq!(inference.speech.get(), 4);
    assert!(automatic.join("exports/dubbed.mp4").is_file());
    assert_dubbed_mix(&automatic.join("exports/dubbed.mp4"))?;

    let export = project.join("exports/dubbed.mp4");
    assert_eq!(media::video_duration(&media, &export).await?, 2400);
    assert_dubbed_mix(&export)?;

    fs::remove_file(export)?;
    let portable = data.path().join("Moved Demo");
    fs::rename(project, &portable)?;
    pipeline::render(&portable, &media).await?;
    assert!(portable.join("exports/dubbed.mp4").is_file());

    let changed = Settings {
        translation_model: "fixture/second-choice".into(),
        ..settings
    };
    pipeline::run_with_refresh(
        &portable,
        &changed,
        &inference,
        RunMode::Only(ManualStage::Translate),
        None,
        true,
    )
    .await?;
    assert_eq!(inference.transcriptions.get(), 2);
    assert_eq!(inference.translations.get(), 7);
    assert_eq!(inference.speech.get(), 4);
    let priced = dubbing_machine::cost::report(&portable)?;
    assert!((priced.total_api_cost_usd.unwrap() - 0.043).abs() < 1e-12);

    let interrupted = project::import(
        &media,
        data.path(),
        "Interrupted",
        &video,
        "English",
        "Swahili",
    )
    .await?;
    save_fixture_stems(&interrupted, false)?;
    inference.fail_speech_at.set(Some(6));
    let error = pipeline::run(
        &interrupted,
        &changed,
        &inference,
        RunMode::Through(Through::Export),
        Some(&media),
    )
    .await
    .unwrap_err();
    assert!(format!("{error:#}").contains("HTTP 429"));
    let status: Progress = storage::load(&interrupted.join("progress.json"))?;
    assert_eq!(status.stage, Stage::Synthesizing);
    assert_eq!(status.completed, 1);

    let alternate = Settings {
        speech_provider: Provider::OpenRouter,
        translation_model: changed.translation_model.clone(),
        ..Settings::default()
    };
    pipeline::run(
        &interrupted,
        &alternate,
        &inference,
        RunMode::Through(Through::Export),
        Some(&media),
    )
    .await?;
    assert_eq!(inference.speech.get(), 7);
    assert_eq!(&inference.voice_names.borrow()[4..], ["Puck", "Aoede"]);
    assert!(interrupted.join("exports/dubbed.mp4").is_file());

    verify_editor_workflow(&portable, &media, &changed, &inference).await?;
    Ok(())
}

async fn verify_editor_workflow(
    dir: &std::path::Path,
    media: &MediaTools,
    settings: &Settings,
    inference: &Fixture,
) -> Result<()> {
    let record = project::open(dir)?;
    let takes = || -> Result<_> {
        let lines: Vec<project::Segment> = storage::load(&dir.join("transcript.json"))?;
        let translation = storage::load(&dir.join("translation.json"))?;
        let speakers = storage::load_or_default(&dir.join("speakers.json"))?;
        let casting = dubbing_machine::voice::assign(&lines, &speakers, &settings.default_voice);
        pipeline::voice_takes(dir, &record, &lines, &translation, &casting, settings)
    };
    let other = dir.join("audio/generated/segment_002.wav");
    let untouched = fs::metadata(&other)?.modified()?;
    let speech_calls = inference.speech.get();
    assert!(takes()?[&1].current());
    pipeline::edit_line(dir, 1, true, "Habari tena", Some((300, 800)))?;
    assert!(!takes()?[&1].current());
    assert!(takes()?[&2].current());
    assert!(
        pipeline::line_preview(dir, 1, settings, media)
            .await
            .is_err()
    );
    assert!(
        pipeline::render_with_settings(dir, media, settings)
            .await
            .is_err()
    );
    pipeline::regenerate_line(dir, 1, settings, inference).await?;
    assert_eq!(speech_calls + 1, inference.speech.get());
    assert_eq!(fs::metadata(other)?.modified()?, untouched);
    assert_eq!(takes()?[&1].speed, Some(2.0));
    let preview = pipeline::line_preview(dir, 1, settings, media).await?;
    assert_eq!(hound::WavReader::open(&preview)?.duration(), 24_000);
    // A timing-only edit changes the aligned preview, preserves the script and reuses the voice.
    pipeline::edit_line(dir, 1, false, "Hello", Some((250, 1000)))?;
    let longer = pipeline::line_preview(dir, 1, settings, media).await?;
    assert_ne!(preview, longer);
    assert_eq!(hound::WavReader::open(longer)?.duration(), 36_000);
    assert!(
        fs::read_to_string(dir.join("subtitles/swahili.srt"))?
            .contains("00:00:00,250 --> 00:00:01,000\nHabari tena")
    );
    assert!(pipeline::edit_line(dir, 1, true, "bad", Some((900, 800))).is_err());
    pipeline::render_with_settings(dir, media, settings).await?;
    let digest = |file: &std::path::Path| -> Result<_> {
        let out = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(file)
            .args(["-map", "0:v:0", "-c:v", "copy", "-f", "hash", "-"])
            .output()?;
        ensure!(out.status.success(), "Hash video stream");
        Ok(out.stdout)
    };
    assert_eq!(
        digest(&dir.join(&record.original))?,
        digest(&dir.join("exports/dubbed.mp4"))?
    );
    pipeline::run(
        dir,
        settings,
        inference,
        RunMode::Only(ManualStage::Dub),
        Some(media),
    )
    .await?;
    assert_eq!(speech_calls + 1, inference.speech.get());

    let lines: Vec<project::Segment> = storage::load(&dir.join("transcript.json"))?;
    let mut speakers = project::Speakers::default();
    dubbing_machine::voice::link(
        &mut speakers,
        &lines,
        &lines[1].speaker,
        Some(&lines[0].speaker),
    )?;
    storage::save(&dir.join("speakers.json"), &speakers)?;
    assert!(takes()?[&1].current());
    assert!(!takes()?[&2].current());
    dubbing_machine::voice::link(&mut speakers, &lines, &lines[1].speaker, None)?;
    storage::save(&dir.join("speakers.json"), &speakers)?;
    assert!(takes()?[&2].current());

    let mut oversize = record;
    oversize.duration_ms = u64::MAX / 2048;
    storage::save(&dir.join("project.json"), &oversize)?;
    let error = pipeline::run(
        dir,
        settings,
        inference,
        RunMode::Through(Through::Export),
        Some(media),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("project drive"));
    assert_eq!(speech_calls + 1, inference.speech.get());
    Ok(())
}

#[tokio::test]
async fn dub_only_ignores_all_source_audio_and_remixes_saved_voices() -> Result<()> {
    use project::SoundtrackMode;
    let temp = tempfile::tempdir()?;
    let video = temp.path().join("original.mp4");
    let music = temp.path().join("music.wav");
    let media = MediaTools::system().await?;
    let ffmpeg = |args: &[&str], out: &std::path::Path| -> Result<()> {
        let result = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin"])
            .args(args)
            .arg(out)
            .output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(())
    };
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=160x96:r=25",
            "-f",
            "lavfi",
            "-i",
            "aevalsrc=0.13*sin(2*PI*300*t)+0.13*sin(2*PI*500*t)+0.13*sin(2*PI*900*t)",
            "-t",
            "2.4",
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
        ],
        &video,
    )?;
    ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=600:sample_rate=48000:duration=0.5",
        ],
        &music,
    )?;
    let dir = project::import(
        &media,
        temp.path(),
        "Dub Only",
        &video,
        "English",
        "Swahili",
    )
    .await?;
    assert_eq!(
        project::open(&dir)?.soundtrack_mode,
        SoundtrackMode::Preserve
    );
    project::set_soundtrack_mode(&dir, SoundtrackMode::DubOnly)?;
    fs::write(
        dir.join("audio/background.wav"),
        b"An old soundtrack that Dub Only must ignore",
    )?;
    let settings = Settings {
        separation_model: dubbing_machine::providers::SeparationModel::SeedAudio,
        ..Settings::default()
    };
    let estimate =
        pipeline::project_space(&dir, &project::open(&dir)?, settings.separation_model, None)?;
    assert_eq!(estimate.separation_bytes, 0);
    let inference = Fixture::default();
    inference.translations.set(2);
    pipeline::run(
        &dir,
        &settings,
        &inference,
        RunMode::Through(Through::Export),
        Some(&media),
    )
    .await?;
    assert_eq!(inference.transcriptions.get(), 1);
    assert_eq!(inference.translations.get(), 4);
    assert_eq!(*inference.voice_names.borrow(), ["Puck", "Aoede"]);
    assert!(!dir.join("audio/seed-audio-1-5").exists());

    let export = dir.join("exports/dubbed.mp4");
    let audio = read_export_audio(&export)?;
    fn pause(samples: &[i16]) -> &[i16] {
        &samples[4800..9600]
    }
    for hz in [300., 500., 900.] {
        assert!(
            tone_at(pause(&audio), hz) < 20.0,
            "The original audio leaked at {hz} Hz"
        );
    }
    assert!(tone_at(&audio[28_800..33_600], 240.) > 700.0);
    assert!(pause(&audio).iter().all(|s| s.abs() < 5));
    project::set_background_music(&dir, Some(&media), Some(&music)).await?;
    let progress: Progress = storage::load(&dir.join("progress.json"))?;
    assert_ne!(progress.stage, Stage::Complete);
    fs::remove_file(&music)?;
    pipeline::render_with_settings(&dir, &media, &settings).await?;
    let mixed = read_export_audio(&export)?;
    for start in [0.1, 0.9, 2.15] {
        let i = (start * 48_000.0) as usize;
        assert!(
            tone_at(&mixed[i..i + 4800], 600.) > 300.0,
            "Custom music missing at {start}s"
        );
    }
    assert!(tone_at(&mixed[28_800..33_600], 240.) > 700.0);
    assert!(tone_at(pause(&mixed), 300.) < 20.0);
    project::set_background_music(&dir, None, None).await?;
    pipeline::render_with_settings(&dir, &media, &settings).await?;
    assert!(
        pause(&read_export_audio(&export)?)
            .iter()
            .all(|s| s.abs() < 5)
    );
    assert_eq!(inference.speech.get(), 2);
    Ok(())
}

#[test]
fn restores_last_good_json_backup() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("checkpoint.json");
    storage::save(&path, &1_u32)?;
    storage::save(&path, &2_u32)?;
    fs::write(&path, b"unfinished")?;
    assert_eq!(storage::load::<u32>(&path)?, 1);
    storage::save(&path, &3_u32)?;
    assert_eq!(storage::load::<u32>(&path)?, 3);
    Ok(())
}
