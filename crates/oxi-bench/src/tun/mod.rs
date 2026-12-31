mod compare;
mod report;
mod run;

use anyhow::Result;
use clap::Subcommand;
use std::process::ExitCode;

#[derive(Subcommand)]
pub enum Command {
    /// Measure direct veth and ClashRS TUN throughput in a private network
    /// namespace
    Run(run::Args),
    /// Compare TUN benchmark results and generate a Markdown report
    Compare(compare::Args),
}

pub fn run(command: Command) -> Result<ExitCode> {
    match command {
        Command::Run(args) => {
            run::run(args)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Compare(args) => compare::run(args),
    }
}
