<p align="center">
  <img src="src-tauri/icons/icon.png" alt="Dubbing Machine gold waveform logo" width="112">
</p>

<h1 align="center">Dubbing Machine</h1>

<p align="center">Local-first video dubbing for Windows, macOS, and Linux.</p>

<p align="center">Developed by <a href="https://kepha14.dev">kepha14.dev</a> · <a href="LICENSE">MIT License</a></p>

Dubbing Machine turns a video into a dubbed MP4 with subtitles. Swahili is the default target language. Import a video, transcribe its dialogue, translate it, and generate voices for each detected speaker. Run the full workflow automatically or review each stage before continuing.

## Download a build

Choose your installer on the [latest GitHub release](https://github.com/kefamgaya/Dubbing-Machine/releases/latest). Development builds are also available from **Actions → Build desktop apps**.

| Platform | Artifact | Package |
| --- | --- | --- |
| Windows x64 | `dubbing-machine-windows-x64` | NSIS installer `.exe` |
| macOS Apple Silicon | `dubbing-machine-macos-arm64` | `.dmg` |
| macOS Intel | `dubbing-machine-macos-x64` | `.dmg` |
| Linux x64 | `dubbing-machine-linux-x64` | Portable `.AppImage` |

Open the Windows installer or the macOS disk image. On Linux, make the extracted AppImage executable with `chmod +x`, then launch it. Linux API key storage requires a running Secret Service session, such as GNOME Keyring. The workflow produces CI builds without production signing or notarization.

## Dub your first video

1. Open **API Keys** and save your AssemblyAI, Gemini, and OpenRouter keys. Dubbing Machine keeps keys in your OS credential store.
2. Choose or drop a video on **Home**. Name the project and pick the source and target languages.
3. Leave **Export audio** set to **Dub only · mute original audio**. Choose **Automatic** to transcribe the video, translate the dialogue into Swahili, and generate voices for each speaker. Choose **Step by step** to review or edit the transcript and translation between stages.
4. Preview the result and choose **Export MP4**. The project also saves the original and translated SRT subtitle files.

FFmpeg and FFprobe are selected from PATH when available. Otherwise, the app downloads and verifies both tools on first use. It checks managed installations for updates and keeps the working version if an update fails.

### Choose a transcription model

New setups use **AssemblyAI-STT-3.7** with Universal-2 fallback for source languages outside STT-3.7's coverage. Add an **AssemblyAI** key in **API Keys**. Choose **Universal-2** in **Settings → Providers and models** to use it for every source language. The project's **Models** panel can override these choices. For a previously transcribed project, check **Refresh saved dialogue with selected models** before running transcription again. Speaker labels are consistent within each audio chunk. Use **Same speaker as** to link returning speakers across chunks. [AssemblyAI model guide](https://www.assemblyai.com/blog/assemblyai-stt-3-7-research)

### Add your own soundtrack

**Dub only** is the default for new desktop projects. The original audio is used for transcription, then excluded entirely from the exported MP4. You can select this mode on an existing project in **Dubbing → Export audio**.

Choose **Add background music** to import a local audio file. Dubbing Machine keeps a project copy as a quiet background bed, loops short tracks, and trims long ones to fit. Choose **Re-render saved audio** to apply a music change once the voices are ready. Choose **Remove music** for a voices-only export.

### Preserve the original soundtrack

Choose **Dub + original music and effects** to use audio separation. In this mode, audio separation comes first in the automatic workflow. In step-by-step mode, choose **Separate audio layers** before transcription. BandIt v2 separates the source soundtrack locally into dialogue, music, and effects. The export keeps the original audio between lines and mixes the music and effects under the new voices during each line. A supplied music-and-effects file at `audio/background.wav` takes priority. A video with no detected dialogue keeps its original soundtrack.

In **Settings → BandIt offline setup**, choose a processing device and select **Download BandIt** to prepare it before dubbing. The multilingual model download is about 447 MB, plus the local runtime. The first run can also set it up automatically. After setup, separation works offline and adds zero API charges. CPU is the default. Windows and Linux x64 can use an optional NVIDIA CUDA runtime, which needs a larger download. BandIt can fall back to CPU when CUDA is unavailable or runs out of memory during inference.

The project keeps the three stereo stems under `audio/bandit-v2/` so you can **Re-render saved audio** without separating again or generating new voices. Interrupted separation resumes from the last completed audio block. The uncompressed stems use about 4.1 GB per hour of source audio. Separation can leave traces of the original voice or soften overlapping sounds. A clean music-and-effects track from the original editor gives the best result when available. [BandIt v2 source](https://github.com/kwatcharasupat/bandit-v2) · [Official model weights and CC BY-SA 4.0 license](https://zenodo.org/records/12701995) · [Inference runtime](https://github.com/openmirlab/bandit-infer)

Under **Settings → MDX-Net offline setup**, start with **Kim Vocal 2**, or choose **Kim Vocal 1**, **UVR-MDX-NET-Voc_FT**, **UVR-MDX-NET Main**, or **UVR-MDX-NET 3**. Download the chosen model there or select it as the audio separator and start the workflow. Dubbing Machine installs the model weights, Python, ONNX Runtime and the audio packages automatically. Each model takes about 30–67 MB and shares the installed runtime. CPU is the default. Windows and Linux x64 can select NVIDIA CUDA, which needs an installed NVIDIA driver and a larger one-time download. [UVR model downloads](https://github.com/TRvlvr/model_repo/releases/tag/all_public_uvr_models) · [ONNX Runtime CUDA requirements](https://onnxruntime.ai/docs/execution-providers/CUDA-ExecutionProvider.html)

MDX-Net retains a combined music-and-effects track per model, with the original soundtrack preserved between dubbed lines. Each track uses about 1.4 GB per hour. Separation and re-rendering from saved audio are local after setup and add zero API charges.

For **Seed Audio 1.5**, activate the model in BytePlus ModelArk and save your **BytePlus ModelArk** key in **API Keys**. Choose **Seed Audio 1.5 · BytePlus** under **Audio separation** in Settings or in the project's **Models** panel. The app sends the source audio directly to BytePlus, requesting a dialogue track and a combined music-and-effects track. Long videos are processed in overlapping chunks. Separation resumes from saved chunks, and the final background track is kept under `audio/seed-audio-1-5/` for local re-rendering. [BytePlus model setup](https://ai.byteplus.com/ark/region:ap-southeast-1/docs/seed-audio-1-5)

### Organize and preview projects

Use **Projects → New folder** to organize the library. The project actions menu lets you move a project to a folder, duplicate it with its local files and history, or delete it. **Recently deleted** keeps deleted projects available to restore. Folder assignments are stored in each project's settings, so moving between groups leaves its on-disk folder and media paths intact.

The preview opens the original video first. If the built-in player needs a compatible format, the app creates a local preview copy. **Open in system player** opens the actual source or dubbed file.

Open **Projects → Batch dubbing** to select a local folder of video files or queue unfinished projects in the selected library folder. Review the queue, then select **Start batch**. Dubbing Machine runs one video at a time, saves queue progress locally, and continues past individual failures. You can pause after the current video, resume, or retry failed videos. The CPU icon above **API Keys** shows live system CPU, RAM, and GPU usage when the driver exposes it. NVIDIA readings use the `nvidia-smi` utility included with supported drivers.

### Voices and models

AssemblyAI labels speakers from the audio, and Dubbing Machine assigns distinct voices from its catalog. Gemini and OpenRouter can also suggest voices using audible cues. Open **Voices** to review or change the assignments.

| Stage | Default | Provider |
| --- | --- | --- |
| Audio separation | BandIt v2 | Local |
| Transcription and speaker labels | AssemblyAI-STT-3.7 | AssemblyAI |
| Translation | Gemini 4 Neon | OpenRouter |
| Speech generation | Gemini 3.8 Flash TTS | Gemini |

Choose AssemblyAI, Gemini, or OpenRouter for transcription. Translation and speech generation each have their own Gemini and OpenRouter settings. Open **Models** in a project to override those choices for that video. If you enter a custom OpenRouter speech model, use one that accepts your selected speaker voices and returns WAV audio. For a recurring speaker in different audio chunks, choose **Voices → Same speaker as** and select the original speaker. Linked labels follow that speaker’s casting. Choose **Independent speaker** to restore a separate voice.

In **Translation**, edit the wording or the start and end times in seconds. An edited script or a casting change marks affected takes **Voice outdated**. Choose **Regenerate this line** to request a new take for that line. Its play button previews the timing used in the final mix, and **Export speed** shows how much the voice is accelerated to fit. Timing-only edits retain the translation and let you preview the same take in its new slot. Choose **Re-render** when the voices are ready.

When a provider returns HTTP 429, Dubbing Machine shows the retry countdown and retries the current request up to three times. If the quota is exhausted or the provider requests a longer wait, you can resume later or switch providers in the project's **Models** panel. For voice generation, resuming keeps previously saved clips and sends only the remaining lines to the new provider.

### Costs and local storage

The editor shows total API cost in USD and a per-stage breakdown. OpenRouter supplies its reported charges. Gemini estimates use token usage and model rates. Seed Audio estimates use the output duration returned by BytePlus at $0.05 per minute of each returned track, roughly $0.10 per source minute for two full-length tracks. When pricing is missing, the app shows the known subtotal and counts unpriced requests. An interrupted request may still be billed by the provider. [Gemini pricing](https://ai.google.dev/gemini-api/docs/pricing) · [OpenRouter usage accounting](https://openrouter.ai/docs/guides/guides/usage-accounting) · [BytePlus pricing](https://ai.byteplus.com/ark/region:ap-southeast-1/docs/model-pricing?lang=en)

The editor shows free space on the project drive and estimates the additional space for separation and export. The engine checks space before starting these jobs and accounts for saved audio layers. Estimates cover project media and scratch files. Model and runtime installation sizes are separate. Compatible H.264 video is copied into the final MP4 with the new audio to preserve picture quality and shorten export time.

Projects are portable folders in **Documents/Dubbing Machine** by default. They contain the source video, JSON metadata, generated audio, SRT files, and exports. The app uses no database or account system. Cloud AI requests send the input needed for each stage directly to the selected provider. Editing, timeline alignment, and rendering run locally. Interrupted jobs resume from saved checkpoints. Keep the entire project folder, including `.work`, when moving it.

## Build from source

The desktop app uses **Tauri 2**, **Rust**, **React**, and **TypeScript**. It shares the same Rust processing engine with the CLI.

Install Node.js 24, Rust stable, and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your system. Linux builds also require the OpenSSL and D-Bus development packages. The AppImage includes GStreamer support for video previews. See the workflow for the complete Ubuntu package list. [Tauri AppImage guide](https://v2.tauri.app/distribute/appimage/)

```sh
npm ci
npm run tauri -- dev
```

Build the package for your current OS from the same checkout:

| Platform | Command |
| --- | --- |
| Windows | `npm run tauri -- build --bundles nsis -- --locked` |
| macOS | `npm run tauri -- build --bundles dmg -- --locked` |
| Linux | `npm run tauri -- build --bundles appimage -- --locked` |

The packages are written under `src-tauri/target/release/bundle/`. Passing `--target` adds the Rust target name to that path.

### Build automation

[Build desktop apps](.github/workflows/build-desktop.yml) builds Windows x64, both macOS architectures, and Linux x64 on native GitHub runners. Pull requests and branch builds upload installer artifacts to the workflow. A stable version tag matching the app version in `src-tauri/tauri.conf.json` builds signed updater packages and publishes a GitHub Release after all four builds succeed.

### Automatic app updates

Dubbing Machine checks GitHub on launch and every four hours while open. It downloads and verifies updates in the background. Open **Settings → App updates** to check manually or choose **Install and restart** after processing finishes. Users on v0.2.0 need to install v0.2.1 manually once to receive future updates.

The GitHub release workflow uses the repository secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Keep the signing key backed up and use the same key for future releases, since existing apps trust the public key embedded in their build. [Tauri updater setup](https://v2.tauri.app/plugin/updater/)

The GitHub macOS installers use ad hoc code signing. macOS may ask you to approve the first launch in **Privacy & Security**. [Tauri macOS signing](https://v2.tauri.app/distribute/sign/macos/#ad-hoc-signing)

### CLI and tests

```sh
cargo run --locked -- import /path/to/video.mp4 Episode-01 --source-language English
cargo run --locked -- set-key gemini
cargo run --locked -- set-key open-router
cargo run --locked -- run "Dubbing Machine/projects/Episode-01"
cargo run --locked -- cost "Dubbing Machine/projects/Episode-01"
cargo test --locked
```

Use `run --stage separate`, `run --stage transcribe`, `run --stage translate`, or `run --stage dub` to run one stage. To use Seed Audio in the CLI, run `set-key byteplus` and set `"separation_model": "seed_audio"` in the library's `settings.json`. Use `--offline render` to rebuild an export from saved audio with cached stems or a supplied background track. The tests use FFmpeg and FFprobe on PATH and fixture AI responses and stems. The standalone CLI updater uses a separate Minisign-signed manifest configured through `DUBBING_MACHINE_UPDATE_FEED` and `DUBBING_MACHINE_UPDATE_PUBLIC_KEY`.

## License

Dubbing Machine source code is licensed under the [MIT License](LICENSE). Third-party components, including FFmpeg and GStreamer, retain their own licenses.
