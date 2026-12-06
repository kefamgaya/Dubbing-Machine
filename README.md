<p align="center">
  <img src="src-tauri/icons/icon.png" alt="Dubbing Machine gold waveform logo" width="112">
</p>

<h1 align="center">Dubbing Machine</h1>

<p align="center">Local-first video dubbing for Windows, macOS, and Linux.</p>

<p align="center">Developed by <a href="https://kepha14.dev">kepha14.dev</a> · <a href="LICENSE">MIT License</a></p>

Dubbing Machine turns a video into a dubbed MP4 with subtitles. Swahili is the default target language. Import a video, transcribe its dialogue, translate it, and generate voices for each detected speaker. Run the full workflow automatically or review each stage before continuing.

## Download a build

In the GitHub repository, open **Actions → Build desktop apps**, select a successful run, and download the matching artifact. Unzip the artifact to get the installer.

| Platform | Artifact | Package |
| --- | --- | --- |
| Windows x64 | `dubbing-machine-windows-x64` | NSIS installer `.exe` |
| macOS Apple Silicon | `dubbing-machine-macos-arm64` | `.dmg` |
| macOS Intel | `dubbing-machine-macos-x64` | `.dmg` |
| Linux x64 | `dubbing-machine-linux-x64` | Portable `.AppImage` |

Open the Windows installer or the macOS disk image. On Linux, make the extracted AppImage executable with `chmod +x`, then launch it. Linux API key storage requires a running Secret Service session, such as GNOME Keyring. The workflow produces CI builds without production signing or notarization.

## Dub your first video

1. Open **API Keys** and save your Gemini and OpenRouter keys. Dubbing Machine keeps keys in your OS credential store.
2. Choose or drop a video on **Home**. Name the project and pick the source and target languages.
3. Choose **Automatic** to run the full workflow, or **Step by step** to run **Transcribe → Translate → Dub and export**. In step-by-step mode, you can review dialogue and edit translations before speech generation.
4. Preview the result and choose **Export MP4**. The project also saves the original and translated SRT subtitle files.

FFmpeg and FFprobe are selected from PATH when available. Otherwise, the app downloads and verifies both tools on first use. It checks managed installations for updates and keeps the working version if an update fails.

### Voices and models

During transcription, AI suggests a Gemini voice for each detected speaker using audible cues such as masculine or feminine vocal presentation. Unclear matches use the fallback voice. Open **Voices** to review matches or override them. Older transcripts can gain voice suggestions by enabling **Refresh saved dialogue with selected models** and running **Transcribe** again.

| Stage | Default | Provider |
| --- | --- | --- |
| Transcription and voice matching | Gemini 3.8 Flash | Gemini |
| Translation | Gemini 4 Neon | OpenRouter |
| Speech generation | Gemini 3.8 Flash TTS | Gemini |

Change the defaults in **Settings**, or open **Models** in a project to override them for that video. Transcription also supports OpenRouter. Speaker labels are scoped to each audio chunk, so long recordings may need a manual voice adjustment to keep a recurring speaker consistent.

### Costs and local storage

The editor shows total API cost in USD and a breakdown for transcription, translation, and dubbing. OpenRouter supplies its reported charges. Gemini amounts are estimates based on token usage and model rates. When pricing is missing, the app shows the known subtotal and counts unpriced requests. An interrupted request may still be billed by the provider. [Gemini pricing](https://ai.google.dev/gemini-api/docs/pricing) · [OpenRouter usage accounting](https://openrouter.ai/docs/guides/guides/usage-accounting)

Projects are portable folders in **Documents/Dubbing Machine** by default. They contain the source video, JSON metadata, generated audio, SRT files, and exports. The app uses no database or account system. Cloud AI requests send the input needed for each stage to Gemini or OpenRouter. Editing, timeline alignment, and rendering run locally. Interrupted jobs resume from saved checkpoints. Keep the entire project folder, including `.work`, when moving it.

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

[Build desktop apps](.github/workflows/build-desktop.yml) runs on pull requests, pushes to `main` or `master`, version tags matching `v*`, and manual dispatch. It builds Windows x64, both macOS architectures, and Linux x64 on native GitHub runners and uploads one downloadable artifact per target. The workflow uploads artifacts to the run without publishing a GitHub Release.

Signed desktop updates use Tauri installer update artifacts. To enable them in a distribution build, set `DUBBING_MACHINE_TAURI_FEED` to your HTTPS update feed and `DUBBING_MACHINE_TAURI_PUBLIC_KEY` to its public verification key. [Tauri updater setup](https://v2.tauri.app/plugin/updater/)

### CLI and tests

```sh
cargo run --locked -- import /path/to/video.mp4 Episode-01 --source-language English
cargo run --locked -- set-key gemini
cargo run --locked -- set-key open-router
cargo run --locked -- run "Dubbing Machine/projects/Episode-01"
cargo run --locked -- cost "Dubbing Machine/projects/Episode-01"
cargo test --locked
```

Use `run --stage transcribe`, `run --stage translate`, or `run --stage dub` to run one stage. Use `--offline render` to rebuild an export from saved audio without network access. The tests use FFmpeg and FFprobe on PATH and simulated AI. The standalone CLI updater uses a separate Minisign-signed manifest configured through `DUBBING_MACHINE_UPDATE_FEED` and `DUBBING_MACHINE_UPDATE_PUBLIC_KEY`.

## License

Dubbing Machine source code is licensed under the [MIT License](LICENSE). Third-party components, including FFmpeg and GStreamer, retain their own licenses.
