use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use rail_explorer::{
    failure, index, journey,
    routing::{Leg, round},
    store,
};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read},
    path::PathBuf,
    process::ExitCode,
};

#[derive(Parser)]
#[command(
    name = "rail",
    version,
    about = "Explore OpenStreetMap railways using a local SQLite v3 database"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Single v3 SQLite file
    #[arg(long, global = true, conflicts_with = "data_dir")]
    db: Option<PathBuf>,
    /// Directory containing rail.db
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[arg(long, global = true)]
    region: Option<String>,
    /// Preferred display language. Search uses every available language.
    #[arg(long, global = true)]
    lang: Option<String>,
    /// All current commands run offline
    #[arg(long, global = true)]
    offline: bool,
    #[arg(long, global = true)]
    json: bool,
}
#[derive(Args)]
struct Search {
    query: String,
    #[arg(long,default_value_t=20,value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
}
#[derive(Args)]
struct Report {
    #[arg(long, conflicts_with = "summary")]
    details: bool,
    #[arg(long)]
    summary: bool,
    #[arg(long)]
    diagnostics: bool,
}
#[derive(Subcommand)]
enum Command {
    /// Build from a local .osm.pbf, refusing to overwrite existing files
    Index { source: PathBuf },
    /// Show the source, date and counts
    Info,
    /// Check SQLite integrity, R*Trees and graph references
    Validate,
    /// Find stations by OSM name, alias or ID
    Station(Search),
    /// Find line relations by name, ref or ID
    Line(Search),
    /// Project a name, ID or WGS84 lat,lon onto nearby tracks
    Nearby {
        #[arg(long, allow_hyphen_values = true)]
        point: String,
        #[arg(long,value_parser=["rail","subway","monorail","light_rail"])]
        mode: Option<String>,
        #[arg(long,default_value_t=200,value_parser=clap::value_parser!(u32).range(1..=5000))]
        radius: u32,
        #[arg(long,default_value_t=20,value_parser=clap::value_parser!(u32).range(1..=100))]
        limit: u32,
        #[arg(long)]
        avoid_service: bool,
    },
    /// Route through ordered stations, OSM IDs or lat,lon pairs
    Route {
        #[arg(long, allow_hyphen_values = true)]
        from: String,
        #[arg(long, allow_hyphen_values = true)]
        to: String,
        #[arg(long, allow_hyphen_values = true)]
        via: Vec<String>,
        #[arg(long)]
        mode: Option<String>,
        #[arg(long, conflicts_with = "relation_id")]
        line: Option<String>,
        #[arg(long)]
        relation_id: Option<i64>,
        #[arg(long)]
        prefer_line: Vec<String>,
        #[arg(long)]
        avoid_line: Vec<String>,
        #[arg(long)]
        prefer_highspeed: bool,
        #[arg(long)]
        avoid_service: bool,
        #[command(flatten)]
        report: Report,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Read a journey with independent legs from JSON (use - for stdin)
    Build {
        file: String,
        #[command(flatten)]
        report: Report,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// One JSON request per line. Continue after failed rows.
    Batch {
        #[arg(long, default_value = "-")]
        input: String,
        #[command(flatten)]
        report: Report,
    },
}
fn input_stream(file: &str) -> Result<Box<dyn BufRead>> {
    if file == "-" {
        Ok(Box::new(io::stdin().lock()))
    } else {
        Ok(Box::new(BufReader::new(File::open(file)?)))
    }
}
fn run(args: Cli) -> Result<bool> {
    let db_path = args.db.unwrap_or_else(|| {
        let root = args
            .data_dir
            .or_else(|| std::env::var_os("RAIL_DATA_DIR").map(PathBuf::from))
            .unwrap_or_else(|| ".".into());
        if root.is_file() {
            root
        } else {
            root.join("rail.db")
        }
    });
    let lang = args.lang.as_deref();
    if let Command::Index { source } = args.command {
        let mut info = index::build(
            &source,
            &db_path,
            args.region.as_deref().unwrap_or("custom"),
        )?;
        info["ok"] = true.into();
        info["database"] = json!(db_path.canonicalize()?);
        println!("{info}");
        return Ok(true);
    }
    if !db_path.is_file() {
        println!(
            "{}",
            json!({"ok":false,"code":"missing_index","database":db_path,"error":"Use rail index with a local PBF or specify --db."})
        );
        return Ok(false);
    }
    let (db, mut info) =
        index::open(&db_path).with_context(|| format!("cannot open {}", db_path.display()))?;
    if let Some(expected) = args.region {
        ensure!(info["region"] == expected, "region mismatch")
    }
    let process = |spec: journey::Spec, opts: &Report, output: Option<PathBuf>| -> Result<Value> {
        let options = journey::Options {
            details: opts.details,
            summary: opts.summary,
            diagnostics: opts.diagnostics,
            lang,
        };
        journey::plan(&db, &info, spec, &options, output.as_deref())
    };
    let mut result = match args.command {
        Command::Info | Command::Validate => {
            if matches!(args.command, Command::Validate) {
                index::validate(&db, &info)?
            }
            info["database"] = json!(db_path.canonicalize()?);
            info.clone()
        }
        Command::Station(s) => store::search(&db, &s.query, false, lang, s.limit as usize)?,
        Command::Line(s) => store::search(&db, &s.query, true, lang, s.limit as usize)?,
        Command::Nearby {
            point,
            mode,
            radius,
            limit,
            avoid_service,
        } => {
            let p = store::resolve(&db, &store::Input::Text(point), lang)?.point;
            let mut rows = store::nearby(&db, p, radius as f64, mode.as_deref(), avoid_service)?;
            let total = rows.len();
            rows.truncate(limit as usize);
            let mut results = vec![];
            for h in rows {
                let mut r = json!(h);
                r["offset_m"] = round(h.offset_m).into();
                if let Some(l) = lang {
                    let fallback = h.name.or(h.reference).unwrap_or_default();
                    r["display_name"] = store::display(&db, h.group, l, &fallback)?.into();
                }
                results.push(r);
            }
            json!({"total":total,"results":results,"point":p,"radius_m":radius})
        }
        Command::Route {
            from,
            to,
            via,
            mode,
            line,
            relation_id,
            prefer_line,
            avoid_line,
            prefer_highspeed,
            avoid_service,
            report,
            output,
        } => {
            let leg = Leg {
                from: store::Input::Text(from),
                to: store::Input::Text(to),
                via: via.into_iter().map(store::Input::Text).collect(),
                mode,
                line,
                relation_id,
                prefer_line,
                avoid_line,
                prefer_highspeed,
                avoid_service,
            };
            process(journey::Spec::single(leg), &report, output)?
        }
        Command::Build {
            file,
            report,
            output,
        } => {
            let mut input = String::new();
            input_stream(&file)?.read_to_string(&mut input)?;
            process(
                serde_json::from_str(input.trim_start_matches('\u{feff}'))?,
                &report,
                output,
            )?
        }
        Command::Batch { input, report } => {
            let mut ok = true;
            for (i, line) in input_stream(&input)?.lines().enumerate() {
                let line = line?;
                let line = line.trim_start_matches('\u{feff}').trim();
                if line.is_empty() {
                    continue;
                }
                let response = (|| -> Result<Value> {
                    let value: Value = serde_json::from_str(line)?;
                    let spec = if value.get("legs").is_some() {
                        serde_json::from_value(value)?
                    } else {
                        journey::Spec::single(serde_json::from_value(value)?)
                    };
                    process(spec, &report, None)
                })();
                let mut row = response.unwrap_or_else(failure);
                ok &= row["ok"] == true;
                row["row"] = (i + 1).into();
                println!("{row}");
            }
            return Ok(ok);
        }
        Command::Index { .. } => unreachable!(),
    };
    result["ok"] = true.into();
    result["region"] = info["region"].clone();
    result["data_date"] = info["data_date"].clone();
    println!("{result}");
    Ok(true)
}
fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            println!("{}", failure(e));
            ExitCode::FAILURE
        }
    }
}
