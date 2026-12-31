mod affinity;
mod env;
mod process;
mod proxy;
mod stats;
mod tun;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "oxi-bench",
    about = "Proxy and TUN throughput benchmark runner and formatter for ClashRS"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Proxy E2E throughput benchmarks and reporting
    Proxy {
        #[command(subcommand)]
        command: proxy::Command,
    },
    /// TUN throughput benchmarks and comparison
    Tun {
        #[command(subcommand)]
        command: tun::Command,
    },
}

fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    match cli.command {
        Command::Proxy { command } => {
            proxy::run(command)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Tun { command } => tun::run(command),
    }
}
