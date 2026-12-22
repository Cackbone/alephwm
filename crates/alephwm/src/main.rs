//! The `alephwm` command.

mod backend;
mod capture;
mod cursor;
mod edid;
mod handlers;
mod headless;
mod idle;
mod input;
mod ipc;
mod lock;
mod msg;
mod nested;
mod render;
mod screencopy;
mod session;
mod shell;
mod spawn;
mod state;
mod toplevels;
mod udev;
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

    /// Where to run.
    #[arg(long, value_enum, default_value_t = BackendKind::Auto)]
    backend: BackendKind,

    /// Started as a login session: apps and services learn its environment.
    #[arg(long)]
    session: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Clone, Copy, ValueEnum)]
enum BackendKind {
    /// In a window when started from a graphical session, on the screens otherwise.
    Auto,
    /// On the screens, from a text console or a display manager.
    Udev,
    /// In a window of the current session.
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

    init_logging(matches!(kind_of(cli.backend), BackendKind::Udev));
    let result = match kind_of(cli.backend) {
        BackendKind::Auto | BackendKind::Udev => udev::run(Arc::new(config), path, cli.session),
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

/// `auto` resolved: in a window when started from a graphical session.
fn kind_of(kind: BackendKind) -> BackendKind {
    match kind {
        BackendKind::Auto if std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some() => {
            BackendKind::Nested
        }
        BackendKind::Auto => BackendKind::Udev,
        other => other,
    }
}

/// Logs go to stderr; on the screens also to `$XDG_STATE_HOME/alephwm/alephwm.log` (the
/// previous run's kept as `alephwm.log.old`), since nobody may be watching stderr.
fn init_logging(to_file: bool) {
    use tracing_subscriber::fmt::writer::MakeWriterExt;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("alephwm=info,smithay=warn"));
    let file = to_file.then(log_file).flatten();
    match file {
        Some(file) => tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(std::io::stderr.and(std::sync::Mutex::new(file)))
            .init(),
        None => tracing_subscriber::fmt().with_env_filter(filter).init(),
    }
}

fn log_file() -> Option<std::fs::File> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    let dir = state.join("alephwm");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("alephwm.log");
    let _ = std::fs::rename(&path, dir.join("alephwm.log.old"));
    std::fs::File::create(path).ok()
}
