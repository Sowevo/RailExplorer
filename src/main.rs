use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use rail_explorer::{
    data, failure, index, journey, preview,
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
    /// Managed region, e.g. china or japan. With --db, verify the file region only.
    #[arg(long, global = true, id = "selected_region", value_name = "REGION")]
    region: Option<String>,
    /// Preferred display language. Search uses every available language.
    #[arg(long, global = true)]
    lang: Option<String>,
    /// Disable all network requests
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
    /// Include candidate selection, rejected tracks and search statistics, including failures
    #[arg(long)]
    diagnostics: bool,
}
#[derive(Args)]
struct Render {
    /// Write a PNG map using online OpenStreetMap tiles
    #[arg(long)]
    preview: Option<PathBuf>,
    /// Width x height in pixels, e.g. 1600x1200
    #[arg(long, requires = "preview")]
    size: Option<preview::Size>,
}
#[derive(Args)]
struct ContextStops {
    /// Earlier stops of the same service, in travel order. For line inference only.
    #[arg(long, value_name = "STATION")]
    context_before: Vec<String>,
    /// Later stops of the same service, in travel order. For line inference only.
    #[arg(long, value_name = "STATION")]
    context_after: Vec<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Render local KML to PNG using online OpenStreetMap tiles (no rail database)
    Preview {
        file: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        size: Option<preview::Size>,
    },
    /// Install, check, update, roll back and remove managed snapshots
    Data {
        #[command(subcommand)]
        action: data::Action,
    },
    /// Build from a local .osm.pbf, refusing to overwrite existing files
    Index {
        source: PathBuf,
        /// Use this JSON rule list instead of the built-in corrections
        #[arg(long)]
        corrections: Option<PathBuf>,
    },
    /// Show the source, date and counts
    Info,
    /// Check SQLite integrity, R*Trees and graph references
    Validate {
        /// List possible short one-way reversals for manual review
        #[arg(long)]
        direction_gaps: bool,
    },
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
        /// Exclude all tracks with an OSM service tag, including at stops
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
        #[command(flatten)]
        context: Box<ContextStops>,
        #[arg(long)]
        mode: Option<String>,
        /// Restrict every track, including station approaches, to this line
        #[arg(long, conflicts_with = "relation_id")]
        line: Option<String>,
        #[arg(long)]
        relation_id: Option<i64>,
        /// Prefer this line when selecting tracks and routing, allowing connecting lines
        #[arg(long)]
        prefer_line: Vec<String>,
        #[arg(long)]
        avoid_line: Vec<String>,
        #[arg(long)]
        prefer_highspeed: bool,
        /// Exclude all tracks with an OSM service tag, including at stops
        #[arg(long)]
        avoid_service: bool,
        #[command(flatten)]
        report: Report,
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[command(flatten)]
        render: Render,
    },
    /// Read a journey with independent legs from JSON (use - for stdin)
    Build {
        file: String,
        #[command(flatten)]
        report: Report,
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[command(flatten)]
        render: Render,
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
    let offline = args.offline || std::env::var("RAIL_OFFLINE").as_deref() == Ok("1");
    if let Command::Data { action } = args.command {
        ensure!(
            args.db.is_none() && args.data_dir.is_none() && args.region.is_none(),
            "rail data uses the managed cache and positional region names only"
        );
        println!("{}", data::manage(action, offline)?);
        return Ok(true);
    }
    let requested = match &args.command {
        Command::Preview { file, output, size } => {
            let target = preview::Target {
                path: output,
                size: *size,
            };
            target.validate(offline)?;
            let image = preview::from_kml(file, target).map_err(|e| preview::failed(e, None))?;
            println!("{image}");
            return Ok(true);
        }
        Command::Route { render, .. } | Command::Build { render, .. } => {
            render.preview.clone().map(|path| (path, render.size))
        }
        _ => None,
    };
    let preview = requested
        .as_ref()
        .map(|(path, size)| preview::Target { path, size: *size });
    if let Some(target) = preview {
        target.validate(offline)?;
    }
    let spec = if let Command::Build { file, .. } = &args.command {
        let mut raw = String::new();
        input_stream(file)?.read_to_string(&mut raw)?;
        Some(serde_json::from_str::<journey::Spec>(
            raw.trim_start_matches('\u{feff}'),
        )?)
    } else {
        None
    };
    if let (Some(region), Some(other)) =
        (&args.region, spec.as_ref().and_then(|s| s.region.as_ref()))
    {
        ensure!(region == other, "region mismatch");
    }
    let region = args
        .region
        .as_deref()
        .or_else(|| spec.as_ref().and_then(|s| s.region.as_deref()));
    let explicit = args
        .data_dir
        .or_else(|| std::env::var_os("RAIL_DATA_DIR").map(PathBuf::from));
    let db_path = if let Some(file) = args.db {
        file
    } else if let Some(path) = explicit {
        if path.is_file() {
            path
        } else {
            path.join("rail.db")
        }
    } else if let Some(name) =
        region.filter(|n| *n != "custom" && !matches!(args.command, Command::Index { .. }))
    {
        data::resolve(
            name,
            !offline && !matches!(args.command, Command::Info | Command::Validate { .. }),
        )?
    } else {
        PathBuf::from("rail.db")
    };
    let lang = args.lang.as_deref();
    if let Command::Index {
        source,
        corrections,
    } = args.command
    {
        let mut info = index::build_with_corrections(
            &source,
            &db_path,
            args.region.as_deref().unwrap_or("custom"),
            corrections.as_deref(),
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
    if let Some(expected) = region {
        ensure!(info["region"] == expected, "region mismatch")
    }
    let process = |spec: journey::Spec, opts: &Report, output: Option<PathBuf>| -> Result<Value> {
        let options = journey::Options {
            preview,
            details: opts.details,
            summary: opts.summary,
            diagnostics: opts.diagnostics,
            lang,
        };
        journey::plan(&db, &info, spec, &options, output.as_deref())
    };
    let mut result = match args.command {
        Command::Info | Command::Validate { .. } => {
            if let Command::Validate { direction_gaps } = args.command {
                index::validate(&db, &info)?;
                if direction_gaps {
                    info["direction_gaps"] = json!(index::direction_gaps(&db)?);
                }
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
            context,
            mode,
            line,
            relation_id,
            prefer_line,
            avoid_line,
            prefer_highspeed,
            avoid_service,
            report,
            output,
            ..
        } => {
            let leg = Leg {
                from: store::Input::Text(from),
                to: store::Input::Text(to),
                via: via.into_iter().map(store::Input::Text).collect(),
                context_before: context.context_before,
                context_after: context.context_after,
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
        Command::Build { report, output, .. } => process(spec.unwrap(), &report, output)?,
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
        Command::Index { .. } | Command::Data { .. } | Command::Preview { .. } => unreachable!(),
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
