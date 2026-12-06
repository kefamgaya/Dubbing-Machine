use anyhow::{Result, bail, ensure};
use clap::{Parser, Subcommand};
use dubbing_machine::{
    cost,
    pipeline::{self, ManualStage, RunMode, Through},
    project::{self, Progress},
    providers::{CloudInference, Provider, Settings, Workflow},
    storage,
    tools::ToolManager,
    updates::{self, AppUpdate},
};
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(version, about = "Dubbing Machine headless processing engine")]
struct Cli {
    /// Use local files and installed media tools only.
    #[arg(long, global = true)]
    offline: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Copy a video into a new portable project folder.
    Import {
        source: PathBuf,
        name: String,
        #[arg(long)]
        root: Option<PathBuf>,
        #[arg(long, default_value = "auto")]
        source_language: String,
        #[arg(long, default_value = "Swahili")]
        target_language: String,
    },
    /// Run the complete workflow or start one step manually.
    Run {
        project: PathBuf,
        #[arg(long)]
        settings: Option<PathBuf>,
        #[arg(long, value_enum, conflicts_with = "stage")]
        through: Option<Through>,
        #[arg(long, value_enum)]
        stage: Option<ManualStage>,
    },
    /// Rebuild an export from the saved project artifacts locally.
    Render { project: PathBuf },
    /// Show the processing checkpoint and recorded API costs.
    Status { project: PathBuf },
    /// Show the project's total and per-stage API costs in USD.
    Cost { project: PathBuf },
    /// Save an API key in the operating system keychain.
    SetKey { provider: Provider },
    /// Install or refresh the app-managed FFmpeg and FFprobe pair.
    UpdateTools,
    /// Check for and apply a signed Dubbing Machine CLI release.
    UpdateApp,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let offline = cli.offline;
    let data = updates::data_directory()?;
    let manager = ToolManager::new(&data);
    if !offline
        && matches!(
            cli.command,
            Command::Import { .. } | Command::Run { .. } | Command::Render { .. }
        )
    {
        match updates::update_app(&data, false).await {
            Ok(AppUpdate::Installed(version)) => {
                eprintln!("Dubbing Machine {version} installed for the next launch.")
            }
            Ok(_) => {}
            Err(error) => eprintln!("Dubbing Machine update check failed. {error:#}"),
        }
    }

    match cli.command {
        Command::Import {
            source,
            name,
            root,
            source_language,
            target_language,
        } => {
            let root = root.unwrap_or_else(default_project_root);
            let tools = manager.resolve(offline).await?;
            let folder = project::import(
                &tools,
                &root,
                &name,
                &source,
                &source_language,
                &target_language,
            )
            .await?;
            println!("{}", folder.display());
        }
        Command::Run {
            project,
            settings,
            through,
            stage,
        } => {
            let project = project.canonicalize()?;
            let settings: Settings = match settings {
                Some(path) => storage::load(&path)?,
                None => find_settings(&project)
                    .map(|path| storage::load_or_default(&path))
                    .transpose()?
                    .unwrap_or_default(),
            };
            let mode = match (stage, through, &settings.workflow) {
                (Some(stage), _, _) => RunMode::Only(stage),
                (_, Some(through), _) => RunMode::Through(through),
                (_, _, Workflow::Automatic) => RunMode::Through(Through::Export),
                (_, _, Workflow::Manual) => bail!(
                    "Manual workflow requires --stage separate, --stage transcribe, --stage translate, or --stage dub. Use --through export for a full run."
                ),
            };
            let media = if mode.needs_media() {
                Some(manager.resolve(offline).await?)
            } else {
                None
            };
            let cloud = CloudInference::new(&settings, offline)?.with_retry_progress(&project);
            let result = pipeline::run(&project, &settings, &cloud, mode, media.as_ref()).await;
            let status = print_status(&project);
            result?;
            status?;
        }
        Command::Render { project } => {
            let tools = manager.resolve(offline).await?;
            let settings: Settings = find_settings(&project.canonicalize()?)
                .map(|path| storage::load_or_default(&path))
                .transpose()?
                .unwrap_or_default();
            pipeline::render_with_device(&project, &tools, settings.bandit_device).await?;
            print_status(&project)?;
        }
        Command::Status { project } => print_status(&project)?,
        Command::Cost { project } => print_json(&cost::report(&project)?)?,
        Command::SetKey { provider } => {
            provider.store_key(&rpassword::prompt_password("API key: ")?)?;
            println!("Saved in the OS keychain.");
        }
        Command::UpdateTools => {
            ensure!(!offline, "FFmpeg updates require internet access");
            let tools = manager.update(true).await?;
            println!("{}", tools.ffmpeg.display());
            println!("{}", tools.ffprobe.display());
        }
        Command::UpdateApp => {
            ensure!(!offline, "Application updates require internet access");
            match updates::update_app(&data, true).await? {
                AppUpdate::Disabled => {
                    println!("This build has no signed application update feed configured.")
                }
                AppUpdate::Current => println!("Dubbing Machine is up to date."),
                AppUpdate::Installed(version) => {
                    println!("Installed Dubbing Machine {version}. Restart to use it.")
                }
            }
        }
    }
    Ok(())
}

fn default_project_root() -> PathBuf {
    let current = PathBuf::from("Dubbing Machine");
    let legacy = PathBuf::from("SautiDub");
    if !current.exists() && legacy.is_dir() {
        legacy
    } else {
        current
    }
}

fn find_settings(project: &Path) -> Option<PathBuf> {
    let projects = project.parent()?;
    (projects.file_name()? == "projects").then_some(projects.parent()?.join("settings.json"))
}

fn print_status(project: &Path) -> Result<()> {
    let progress: Progress = storage::load(&project.join("progress.json"))?;
    print_json(&serde_json::json!({"progress": progress, "api_cost": cost::report(project)?}))
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    serde_json::to_writer_pretty(io::stdout().lock(), value)?;
    println!();
    Ok(())
}
