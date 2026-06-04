use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Parser;
use tokio::sync::mpsc;
use tracing_subscriber::{fmt, EnvFilter};

use recine::{
    agent::Agent,
    config::{self as cfg_mod, Config},
    env::LocalEnvironment,
    model::OpenAiModel,
    ui::run_ui,
};

#[derive(Debug, Parser)]
#[command(
    name = "recine",
    version,
    about = "A minimal Rust coding agent (mini-swe-agent port) with a ratatui UI",
    long_about = None,
)]
struct Cli {
    /// Path to a YAML config file. May be repeated; later files override earlier ones.
    /// If omitted, the bundled default config is used.
    #[arg(short = 'c', long = "config")]
    config: Vec<PathBuf>,

    /// Model name (e.g. gpt-4o-mini, gpt-4o). Overrides config.
    #[arg(short = 'm', long = "model")]
    model: Option<String>,

    /// Initial task text. If provided, sent immediately on startup.
    #[arg(short = 't', long = "task")]
    task: Option<String>,

    /// Skip confirmations (yolo mode).
    #[arg(short = 'y', long = "yolo")]
    yolo: bool,

    /// Cost limit (USD). 0 disables.
    #[arg(short = 'l', long = "cost-limit")]
    cost_limit: Option<f64>,

    /// Shell to use: auto | bash | cmd | powershell | <custom program>
    #[arg(long = "shell")]
    shell: Option<String>,

    /// Working directory for executed commands.
    #[arg(long = "cwd")]
    cwd: Option<PathBuf>,

    /// Override the OpenAI API base URL (for local models / proxies).
    #[arg(long = "api-base")]
    api_base: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    install_crypto_provider();

    let cli = Cli::parse();

    let mut config: Config =
        cfg_mod::load(&cli.config).context("loading config")?;

    // Apply CLI overrides.
    if let Some(m) = cli.model {
        config.model.model_name = m;
    }
    if cli.yolo {
        config.agent.mode = "yolo".into();
    }
    if let Some(c) = cli.cost_limit {
        config.agent.cost_limit = c;
    }
    if let Some(s) = cli.shell {
        config.environment.shell = s;
    }
    if let Some(p) = cli.cwd {
        config.environment.cwd = p.to_string_lossy().to_string();
    }
    if let Some(b) = cli.api_base {
        config.model.api_base = Some(b);
    }

    if config.model.model_name.trim().is_empty() {
        anyhow::bail!(
            "no model configured: set `model.model_name` in your config or pass --model <name>"
        );
    }
    if std::env::var("OPENAI_API_KEY").is_err() && config.model.api_base.is_none() {
        eprintln!(
            "warning: OPENAI_API_KEY is not set. Set it (or pass --api-base for a local provider) before sending a task."
        );
    }

    let env = LocalEnvironment::new(config.environment.clone())
        .context("initializing local environment")?;
    let model = OpenAiModel::new(config.model.clone())
        .context("initializing model")?;

    let cwd_display = env.cwd().display().to_string();
    let model_name = model.model_name().to_string();
    let initial_mode = config.agent.mode.clone();

    let (tx_ui, rx_ui) = mpsc::channel(256);
    let handle = Agent::spawn(config, model, env, tx_ui)
        .map_err(|e| anyhow::anyhow!("spawning agent: {e}"))?;

    if let Some(task) = cli.task {
        let h = handle.clone();
        tokio::spawn(async move {
            // Slight delay so the UI's first frame draws before we ingest
            // the auto-task event burst.
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            h.send(recine::agent::UserCommand::Task(task)).await;
        });
    }

    run_ui(handle, rx_ui, model_name, cwd_display, initial_mode).await
}

/// Install `ring` as the process-wide default rustls crypto provider.
///
/// We deliberately built against `async-openai`'s `rustls-no-provider` feature
/// (see Cargo.toml) so that no transitive crate forces `aws-lc-rs`, which is a
/// pain to compile under MinGW. Without a default provider installed, rustls
/// will panic on the first TLS handshake; install_default() must run before
/// any HTTPS request goes out.
fn install_crypto_provider() {
    // `install_default` returns Err if a provider is already installed; that
    // is fine — it just means someone else got there first (e.g. in tests).
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn init_tracing() {
    // Send tracing to a file so it doesn't clobber the TUI.
    let log_path = dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("recine")
        .join("recine.log");
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let filter = EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new("recine=info,async_openai=warn"));
        let _ = fmt()
            .with_env_filter(filter)
            .with_writer(file)
            .with_ansi(false)
            .try_init();
    }
}
