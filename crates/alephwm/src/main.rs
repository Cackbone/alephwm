//! The `alephwm` command.

use std::path::PathBuf;
use std::process::ExitCode;

use aleph_config::Config;
use clap::Parser;

#[derive(Parser)]
#[command(version, about = "A Wayland compositor for keyboard-driven work on a zoomable infinite canvas")]
struct Cli {
    /// Configuration file (default: ~/.config/alephwm/config.toml).
    #[arg(long, short)]
    config: Option<PathBuf>,

    /// Check the configuration file and exit.
    #[arg(long)]
    check_config: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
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
    eprintln!("alephwm can't run a session yet; only --check-config works for now");
    ExitCode::FAILURE
}
