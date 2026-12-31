//! Download only published v3 snapshots. A single atomic state file selects the
//! active and rollback generations, so a partial download is never queryable.
use crate::{
    index,
    network::{self, cache, now},
    problem,
};
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const CATALOG: &str =
    "https://raw.githubusercontent.com/Sowevo/RailExplorer/main/data/manifest.json";
const DAY: u64 = 86_400;

#[derive(Subcommand)]
pub enum Action {
    /// Show installed and published regions
    List,
    /// Refresh the catalog without installing anything
    Check,
    /// Install the published v3 snapshot
    Install { region: String },
    /// Update a region (also releases a rollback pin)
    Update {
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        region: Option<String>,
        #[arg(long)]
        all: bool,
    },
    /// Swap active and previous versions and pause automatic updates
    Rollback { region: String },
    /// Remove partial downloads and unreferenced snapshots
    Clean { region: Option<String> },
    /// Remove this region's managed snapshots
    Remove { region: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Item {
    region: String,
    index_format: u32,
    build_id: String,
    data_date: String,
    source_sha256: String,
    url: String,
    compressed_size: u64,
    size: u64,
    sha256: String,
    database_sha256: String,
}
#[derive(Deserialize)]
struct Catalog {
    index_format: u32,
    regions: BTreeMap<String, Item>,
}
#[derive(Default, Serialize, Deserialize)]
struct State {
    current: Option<Item>,
    previous: Option<Item>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    checked: u64,
}
fn valid_region(name: &str) -> bool {
    let mut b = name.bytes();
    name.len() <= 64
        && b.next().is_some_and(|x| x.is_ascii_lowercase())
        && b.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
        && !matches!(name, "custom" | "aux" | "nul" | "con" | "prn")
        && !(name.len() == 4
            && (name.starts_with("com") || name.starts_with("lpt"))
            && name.as_bytes()[3].is_ascii_digit())
}
fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn hash_file(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}
impl Item {
    fn validate(&self, region: &str) -> Result<()> {
        ensure!(
            valid_region(region) && self.region == region,
            "Invalid region {region}"
        );
        ensure!(
            self.index_format == 3 && !self.build_id.is_empty(),
            "Incompatible data format"
        );
        ensure!(
            self.size > 0
                && self.compressed_size > 0
                && self.compressed_size <= 2_147_483_648
                && self.size <= 32 * 1024 * 1024 * 1024,
            "Invalid snapshot size"
        );
        ensure!(
            digest(&self.sha256) && digest(&self.database_sha256) && digest(&self.source_sha256),
            "Invalid SHA-256"
        );
        self.day()?;
        Ok(())
    }
    fn day(&self) -> Result<i64> {
        let date = chrono::NaiveDate::parse_from_str(&self.data_date, "%Y-%m-%d")?;
        Ok(date
            .signed_duration_since(chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap())
            .num_days())
    }
    fn path(&self, dir: &Path) -> PathBuf {
        dir.join(format!("{}.db", self.database_sha256))
    }
    fn verify(&self, path: &Path) -> Result<()> {
        ensure!(
            fs::metadata(path)?.len() == self.size && hash_file(path)? == self.database_sha256,
            "Database size or SHA-256 mismatch"
        );
        let (db, info) = index::open(path)?;
        ensure!(
            info["region"] == self.region
                && info["build_id"] == self.build_id
                && info["data_date"] == self.data_date
                && info["source_sha256"] == self.source_sha256,
            "Database metadata mismatch"
        );
        index::validate(&db, &info)
    }
}
fn region_dir(region: &str) -> Result<PathBuf> {
    ensure!(valid_region(region), "Invalid managed region");
    Ok(cache()?.join("regions").join(region))
}
fn load(dir: &Path, region: &str) -> Result<State> {
    let path = dir.join("managed.json");
    if !path.try_exists()? {
        return Ok(State::default());
    }
    let state: State = serde_json::from_slice(&fs::read(&path)?)?;
    for item in state.current.iter().chain(&state.previous) {
        item.validate(region)?;
    }
    Ok(state)
}
fn save(dir: &Path, s: &State) -> Result<()> {
    network::write(&dir.join("managed.json"), &serde_json::to_vec_pretty(s)?)
}
fn manifest(offline: bool) -> Result<BTreeMap<String, Item>> {
    let path = cache()?.join("manifest.json");
    let src = env::var("RAIL_MANIFEST_URL").unwrap_or_else(|_| CATALOG.into());
    let bytes = if offline {
        if !path.try_exists()? {
            return Ok(BTreeMap::new());
        }
        fs::read(&path)?
    } else {
        let response = network::client(30)?
            .get(network::url(&src, true)?)
            .send()?
            .error_for_status()?;
        network::bounded(response, 2 * 1024 * 1024)?
    };
    let cat: Catalog = serde_json::from_slice(&bytes).context("Invalid data catalog")?;
    ensure!(cat.index_format == 3, "Expected v3 data catalog");
    for (name, item) in &cat.regions {
        item.validate(name)?;
        if !offline {
            network::url(&item.url, src.starts_with("http://"))?;
        }
    }
    if !offline {
        network::write(&path, &bytes)?;
    }
    Ok(cat.regions)
}

// A partial archive is addressed by its expected digest. Never append to a
// server's full response or accept a different byte range after a redirect.
fn download(item: &Item, part: &Path) -> Result<()> {
    let mut offset = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if offset >= item.compressed_size {
        if offset == item.compressed_size && hash_file(part)? == item.sha256 {
            return Ok(());
        }
        fs::remove_file(part)?;
        offset = 0;
    }
    ensure!(
        fs2::available_space(part.parent().unwrap())?
            >= item.compressed_size - offset + item.size + 1024 * 1024,
        "Insufficient disk space"
    );
    let mut get = network::client(1800)?
        .get(&item.url)
        .header("Accept-Encoding", "identity");
    if offset > 0 {
        get = get.header("Range", format!("bytes={offset}-"));
    }
    let mut response = get.send()?.error_for_status()?;
    match response.status().as_u16() {
        200 => offset = 0,
        206 => {
            let expected = format!(
                "bytes {offset}-{}/{}",
                item.compressed_size - 1,
                item.compressed_size
            );
            ensure!(
                response
                    .headers()
                    .get("Content-Range")
                    .is_some_and(|x| x == expected.as_str()),
                "Download returned the wrong byte range"
            );
        }
        status => bail!("Unexpected HTTP status {status}"),
    }
    let remaining = item.compressed_size - offset;
    ensure!(
        response.content_length().is_none_or(|n| n == remaining),
        "Wrong download length"
    );
    let mut out = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(offset == 0)
        .append(offset != 0)
        .open(part)?;
    let mut buf = [0u8; 65536];
    let mut written = offset;
    let mut progress = written;
    eprintln!(
        "{}: downloading {} bytes from offset {offset}",
        item.region, item.compressed_size
    );
    loop {
        let n = response.read(&mut buf)?;
        if n == 0 {
            break;
        }
        written += n as u64;
        ensure!(
            written <= item.compressed_size,
            "Archive exceeds declared size"
        );
        out.write_all(&buf[..n])?;
        if written - progress >= 8 * 1024 * 1024 {
            eprintln!("{}: {}%", item.region, written * 100 / item.compressed_size);
            progress = written;
        }
    }
    drop(out);
    ensure!(
        written == item.compressed_size,
        "Incomplete archive. Retry to resume."
    );
    if hash_file(part)? != item.sha256 {
        fs::remove_file(part)?;
        bail!("Archive SHA-256 mismatch")
    }
    Ok(())
}
fn install(dir: &Path, item: &Item) -> Result<()> {
    let path = item.path(dir);
    if path.is_file() && item.verify(&path).is_ok() {
        return Ok(());
    }
    let part = dir.join(format!("{}.part", item.sha256));
    download(item, &part)?;
    eprintln!("{}: verifying rail.db", item.region);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut zip = zip::ZipArchive::new(File::open(&part)?)?;
        // No archive paths are ever used as extraction destinations.
        let db = zip.by_name("rail.db")?;
        ensure!(
            db.is_file() && !db.is_symlink() && db.size() == item.size,
            "Wrong rail.db entry"
        );
        let copied = io::copy(&mut db.take(item.size + 1), &mut tmp)?;
        ensure!(copied == item.size, "Wrong database length");
    }
    tmp.as_file().sync_all()?;
    item.verify(tmp.path())?;
    tmp.persist(&path)?;
    let _ = fs::remove_file(&part);
    eprintln!(
        "{}: verified {} · © OpenStreetMap contributors (ODbL 1.0), Geofabrik",
        item.region, item.data_date
    );
    Ok(())
}

fn clean(dir: &Path, s: &State) -> Result<()> {
    let keep: Vec<_> = s
        .current
        .iter()
        .chain(&s.previous)
        .map(|i| i.path(dir))
        .collect();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if matches!(
            path.extension().and_then(|x| x.to_str()),
            Some("db" | "part")
        ) && path
            .file_stem()
            .and_then(|x| x.to_str())
            .is_some_and(digest)
            && !keep.contains(&path)
        {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn roots() -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    let dir = cache()?.join("regions");
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if let Some(s) = entry.file_name().to_str()
                && valid_region(s)
                && entry.file_type()?.is_dir()
            {
                found.insert(s.to_owned());
            }
        }
    }
    Ok(found)
}
fn due(state: &State) -> Result<bool> {
    let policy = env::var("RAIL_AUTO_UPDATE").unwrap_or_else(|_| "7d".into());
    let Some(current) = state.current.as_ref() else {
        return Ok(true);
    };
    if policy == "never" || state.pinned || now().saturating_sub(state.checked) < DAY {
        return Ok(false);
    }
    let days = policy
        .strip_suffix('d')
        .and_then(|x| x.parse::<u32>().ok())
        .context("RAIL_AUTO_UPDATE must be never or a number of days, e.g. 7d")?;
    Ok((now() / DAY) as i64 - current.day()? >= i64::from(days))
}

fn lock(dir: &Path) -> Result<File> {
    fs::create_dir_all(dir)?;
    ensure!(
        !dir.is_symlink(),
        "Refusing to manage a linked region directory"
    );
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(dir.join("lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn replace(dir: &Path, s: &mut State, item: &Item) -> Result<()> {
    ensure!(
        s.current
            .as_ref()
            .is_none_or(|old| old.data_date <= item.data_date),
        "Refusing to downgrade. Use rollback instead."
    );
    let changed = s
        .current
        .as_ref()
        .is_none_or(|old| old.database_sha256 != item.database_sha256);
    if changed || !item.path(dir).is_file() || fs::metadata(item.path(dir))?.len() != item.size {
        install(dir, item)?;
    }
    if changed
        && let Some(old) = s.current.take()
        && old.path(dir).is_file()
    {
        s.previous = Some(old);
    }
    s.current = Some(item.clone());
    s.checked = now();
    s.pinned = false;
    save(dir, s)?;
    if let Err(err) = clean(dir, s) {
        eprintln!("Cleanup deferred: {err}");
    }
    Ok(())
}
fn available<'a>(catalog: &'a BTreeMap<String, Item>, region: &str) -> Result<&'a Item> {
    catalog
        .get(region)
        .with_context(|| format!("No snapshot for {region}. See rail data list"))
}

/// Called only for the default managed cache. Explicit paths bypass this code.
pub fn resolve(region: &str, download: bool) -> Result<PathBuf> {
    let dir = region_dir(region)?;
    let current = |state: &State| {
        state
            .current
            .as_ref()
            .map(|x| x.path(&dir))
            .filter(|p| p.is_file())
    };
    let initial = load(&dir, region)?;
    if !download {
        return current(&initial).ok_or_else(|| {
            problem(
                "missing_index",
                "No local snapshot. Use rail data install when online.",
                json!({"region":region}),
            )
        });
    }
    if let Some(path) = current(&initial)
        && !due(&initial)?
    {
        return Ok(path);
    }
    let _lock = lock(&dir)?;
    let mut state = load(&dir, region)?;
    let old = current(&state);
    if let Some(path) = &old {
        if !due(&state)? {
            return Ok(path.clone());
        }
        // Limit retries after failed refreshes without masking explicit updates.
        state.checked = now();
        if let Err(err) = save(&dir, &state) {
            eprintln!("Cannot save check time: {err}");
        }
    }
    let result =
        manifest(false).and_then(|items| replace(&dir, &mut state, available(&items, region)?));
    if let Err(err) = result {
        if let Some(path) = old {
            eprintln!("Update failed, using local {region} database: {err:#}");
            return Ok(path);
        }
        return Err(err);
    }
    current(&state).context("No installed database")
}

fn apply(action: &Action, region: &str, items: &BTreeMap<String, Item>) -> Result<Value> {
    let dir = region_dir(region)?;
    let _lock = lock(&dir)?;
    let mut state = load(&dir, region)?;
    match action {
        Action::Rollback { .. } => {
            let item = state.previous.as_ref().context("No previous version")?;
            item.verify(&item.path(&dir))?;
            std::mem::swap(&mut state.current, &mut state.previous);
            state.pinned = true;
            save(&dir, &state)?;
        }
        Action::Remove { .. } => {
            state = State::default();
            let p = dir.join("managed.json");
            if p.try_exists()? {
                fs::remove_file(p)?;
            }
            clean(&dir, &state)?;
        }
        Action::Clean { .. } => clean(&dir, &state)?,
        Action::Install { .. } | Action::Update { .. } => {
            let item = available(items, region)?;
            // Explicit install can also repair a corrupt generation. An ordinary
            // update with an identical database digest only checks the catalog.
            if matches!(action, Action::Install { .. })
                && state
                    .current
                    .as_ref()
                    .is_some_and(|cur| cur.database_sha256 == item.database_sha256)
            {
                install(&dir, item)?;
            }
            replace(&dir, &mut state, item)?;
        }
        _ => unreachable!(),
    }
    Ok(
        json!({"ok":true,"region":region,"current":state.current,"previous":state.previous,
        "database":state.current.as_ref().map(|i|i.path(&dir)),"pinned":state.pinned}),
    )
}

pub fn manage(action: Action, offline: bool) -> Result<Value> {
    let mut names = roots()?;
    let target = match &action {
        Action::List | Action::Check => {
            let items = manifest(offline)?;
            names.extend(items.keys().cloned());
            let mut rows = Vec::new();
            for name in names {
                let dir = region_dir(&name)?;
                let s = load(&dir, &name)?;
                let item = items.get(&name);
                if item.is_none() && s.current.is_none() {
                    continue;
                }
                let update = s.current.as_ref().zip(item).is_some_and(|(a, b)| {
                    a.data_date <= b.data_date && a.database_sha256 != b.database_sha256
                });
                rows.push(json!({"region":name,"available":item,"current":s.current,"previous":s.previous,
                    "installed":s.current.as_ref().is_some_and(|i|i.path(&dir).is_file()),"pinned":s.pinned,"update":update}));
            }
            return Ok(json!({"ok":true,"regions":rows,"offline":offline}));
        }
        Action::Install { region } | Action::Remove { region } | Action::Rollback { region } => {
            Some(region)
        }
        Action::Update { region, .. } | Action::Clean { region } => region.as_ref(),
    };
    if let Some(name) = target {
        region_dir(name)?;
    }
    if matches!(action, Action::Update { .. }) && target.is_none() {
        names.retain(|name| region_dir(name).is_ok_and(|dir| dir.join("managed.json").is_file()));
    }
    let items = if matches!(action, Action::Install { .. } | Action::Update { .. }) {
        if offline {
            return Err(problem(
                "data_offline",
                "Downloads disabled in offline mode",
                json!({}),
            ));
        }
        if target.is_some() || !names.is_empty() {
            manifest(false)?
        } else {
            BTreeMap::new()
        }
    } else {
        BTreeMap::new()
    };
    if let Some(name) = target {
        return apply(&action, name, &items);
    }
    let mut results = vec![];
    let mut failures = BTreeMap::new();
    for name in names {
        match apply(&action, &name, &items) {
            Ok(row) => results.push(row),
            Err(err) => {
                failures.insert(name, format!("{err:#}"));
            }
        }
    }
    if !failures.is_empty() {
        return Err(problem(
            "data_failed",
            "Some regions failed",
            json!({"results":results,"failed":failures}),
        ));
    }
    Ok(json!({"ok":true,"results":results}))
}
