//! Standalone builder for data pipelines. Same implementation as rail index.
use clap::Parser;
use rail_explorer::{failure, index};
use serde_json::json;
use std::{path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(
    version,
    about = "Build a new Rail Explorer SQLite v3 snapshot from a local OSM PBF"
)]
struct Args {
    source: PathBuf,
    #[arg(long)]
    db: PathBuf,
    #[arg(long, default_value = "custom")]
    region: String,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match index::build(&args.source, &args.db, &args.region) {
        Ok(mut info) => {
            info["ok"] = true.into();
            info["database"] = json!(args.db);
            println!("{info}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            println!("{}", failure(err));
            ExitCode::FAILURE
        }
    }
}
