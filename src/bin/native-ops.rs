#![forbid(unsafe_code)]

use anyhow::Result;
use clap::{Parser, Subcommand};
use track_scrapper_v2::native_ops::{migration, recovery, resources, slate, worker};

#[derive(Debug, Parser)]
#[command(
    name = "native-ops",
    about = "Native durable pipeline installation and recovery"
)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    WorkerInstall(worker::WorkerInstallArgs),
    WorkerLaunch(worker::WorkerLaunchArgs),
    Migration {
        #[command(subcommand)]
        command: migration::MigrationCommand,
    },
    Recovery(recovery::RecoveryArgs),
    SlateReconcile(slate::SlateReconcileArgs),
    SlateAthletic(slate::athletic::Args),
    AthleticApi(slate::athletic::api::Args),
    AthleticBrowser(slate::athletic::browser::Args),
    Athletic {
        #[command(subcommand)]
        command: slate::athletic::manage::CommandAction,
    },
    Resources {
        #[command(subcommand)]
        command: resources::ResourceCommand,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    match Arguments::parse().command {
        Command::WorkerInstall(args) => worker::run_install(args).await,
        Command::WorkerLaunch(args) => worker::run_launch(args).await,
        Command::Migration { command } => migration::run(command).await,
        Command::Recovery(args) => Box::pin(recovery::run(args)).await,
        Command::SlateReconcile(args) => slate::run(&args),
        Command::AthleticApi(args) => Box::pin(slate::athletic::api::run(args)).await,
        Command::AthleticBrowser(args) => Box::pin(slate::athletic::browser::run(args)).await,
        Command::Athletic { command } => Box::pin(slate::athletic::manage::run(command)).await,
        Command::SlateAthletic(args) => slate::athletic::run(&args).await,
        Command::Resources { command } => resources::run(command).await,
    }
}
