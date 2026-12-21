//! The `alephwm` command.

mod backend;
mod capture;
mod handlers;
mod headless;
mod idle;
mod input;
mod ipc;
mod lock;
mod msg;
mod nested;
mod render;
mod session;
mod shell;
mod spawn;
mod state;
mod toplevels;
mod workspaces;
mod x11;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use aleph_config::Config;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(version, about = "A Wayland compositor for keyboard-driven work on a zoomable infinite canvas")]
struct Cli {
    /// Configuration file (default: ~/.config/alephwm/config.toml).
    #[arg(long, short, global = true)]
    config: Option<PathBuf>,

    /// Check the configuration file and exit.
    #[arg(long)]
    check_config: bool,

    /// Where to run. `nested`: in a window of the current session.
    #[arg(long, value_enum, default_value_t = BackendKind::Nested)]
    backend: BackendKind,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Clone, Copy, ValueEnum)]
enum BackendKind {
    Nested,
    /// No display: frames are drawn offscreen (for tests; see `msg debug`).
    Headless,
}

#[derive(Subcommand)]
enum Command {
    /// Talk to the running compositor.
    #[command(subcommand)]
    Msg(msg::Msg),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(Command::Msg(m)) = cli.command {
        return match msg::run(m) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("alephwm: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let path = cli.config.unwrap_or_else(aleph_config::default_path);
    let config = match Config::load(&path) {
        Ok(config) => config,
        Err(errors) => {
            eprintln!("{errors}");
            return ExitCode::FAILURE;
        }
    };
    if cli.check_config {
        let modes = config.modes.len() + 1;
        let binds = config.bindings.len() + config.modes.values().map(|m| m.len()).sum::<usize>();
        println!(
            "{}: OK ({binds} key bindings in {modes} modes, {} mouse bindings, {} window rules, {} scenes)",
            path.display(),
            config.buttons.len(),
            config.window_rules.len(),
            config.scenes.len(),
        );
        return ExitCode::SUCCESS;
    }

    init_logging();
    let result = match cli.backend {
        BackendKind::Nested => nested::run(Arc::new(config), path),
        BackendKind::Headless => headless::run(Arc::new(config), path),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("alephwm: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("alephwm=info,smithay=warn"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}
