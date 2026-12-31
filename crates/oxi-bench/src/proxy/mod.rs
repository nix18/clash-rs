mod fixtures;
mod format;
mod run;

use anyhow::Result;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum Command {
    /// Measure receiver throughput through the same named tunnels on all cores
    Run(run::Args),
    /// Format throughput results JSONL as a Markdown report
    Format(format::Args),
    /// Collect host environment metadata as JSON for proxy throughput reports
    Env,
}

pub fn run(command: Command) -> Result<()> {
    match command {
        Command::Run(args) => run::run(args),
        Command::Format(args) => format::run(args),
        Command::Env => {
            println!("{}", serde_json::to_string(&crate::env::proxy())?);
            Ok(())
        }
    }
}
