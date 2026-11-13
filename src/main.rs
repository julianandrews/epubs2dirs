#![forbid(unsafe_code)]

use std::io::Write;

use anyhow::Context;
use clap::Parser;
use tracing_subscriber::EnvFilter;

use epubs2dirs::cli::Cli;
use epubs2dirs::config::Config;
use epubs2dirs::engine::Engine;
use epubs2dirs::report::render_summary;

fn main() {
    let cli = Cli::parse();
    init_tracing(cli.verbose);

    if let Err(err) = run(cli) {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    let config = Config::load(cli).context("load configuration")?;
    tracing::info!(
        root = %config.root.display(),
        by_author = %config.by_author.display(),
        dry_run = config.dry_run,
        strict = config.strict,
        "starting epubs2dirs"
    );

    let mut engine = Engine::from_config(config)?;
    let report = engine.run_once()?;
    print!("{}", render_summary(&report));
    let _ = std::io::stdout().flush();

    if report.strict_failed() {
        std::process::exit(1);
    }
    Ok(())
}

fn init_tracing(verbose: u8) {
    let default = match verbose {
        0 => "info",
        1 => "debug",
        _ => "trace",
    };
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(format!("epubs2dirs={default}")));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}
