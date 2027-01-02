mod corrections;

use crate::{
    geo::{degrees, distance},
    names::{Tags, is_label, normalize, tag},
    pbf::Map,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs, path::Path};

#[derive(Default)]
struct Groups(HashMap<Tags, i64>);
impl Groups {
    fn add(&mut self, tags: &Tags, area: Option<&Tags>, primary: Option<&str>) -> Option<i64> {
        // Preserve the primary label and stop_area aliases first. Two languages
        // can use identical text, so lexical sorting alone loses attribution.
        let mut set: Tags = vec![];
        if let Some(title) = primary.filter(|s| !s.is_empty()) {
            set.push(("name".into(), title.into()));
        }
        for source in area.into_iter().chain([tags]) {
            let mut fields: Vec<_> = source.iter().filter(|(k, _)| is_label(k)).collect();
            fields.sort_unstable();
            for (k, v) in fields {
                for part in v.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                    if !set.iter().any(|(tag, s)| tag == k && s == part) {
                        set.push((k.clone(), part.into()));
                    }
                }
            }
        }
        if set.is_empty() {
            return None;
        }
        let next = self.0.len() as i64 + 1;
        Some(*self.0.entry(set).or_insert(next))
    }
    fn save(self, db: &Connection) -> Result<()> {
        let mut insert = db.prepare("INSERT INTO labels VALUES(?,?,?,?,?)")?;
        let mut sets: Vec<_> = self.0.into_iter().collect();
        sets.sort_unstable_by_key(|s| s.1);
        for (tags, key) in sets {
            for (seq, (tag, value)) in tags.into_iter().enumerate() {
                insert.execute(params![key, seq, tag, value, normalize(&value)])?;
            }
        }
        Ok(())
    }
}

fn geometry(db: &Connection, map: &Map, groups: &mut Groups) -> Result<()> {
    let mut node = db.prepare("INSERT INTO nodes VALUES (?,?,?)")?;
    let mut ids: Vec<_> = map.nodes.keys().collect();
    ids.sort_unstable();
    for id in ids {
        let [lat, lon] = map.nodes[id].coords.context("unresolved node")?;
        node.execute(params![id, lat, lon])?;
    }
    let mut way = db.prepare("INSERT INTO ways VALUES(?,?,?,?,?,?,?,?,?,?,?,?)")?;
    let mut shape = db.prepare("INSERT INTO way_nodes VALUES(?,?,?,?)")?;
    let mut edge = db.prepare("INSERT INTO edges VALUES(?,?,?,?,?,?,?,?,?,?,?)")?;
    let mut bounds = db.prepare("INSERT INTO way_bounds VALUES(?,?,?,?,?)")?;
    for (&id, w) in &map.ways {
        let attr = |k: &str| tag(&w.tags, k);
        let dir = attr("oneway");
        way.execute(params![
            id,
            attr("name"),
            attr("ref"),
            attr("railway"),
            attr("service"),
            dir,
            attr("highspeed"),
            attr("usage"),
            attr("maxspeed"),
            attr("operator"),
            groups.add(&w.tags, None, attr("name")),
            attr("colour")
        ])?;
        let mut emit = |a: usize, b: usize, m: f64| -> Result<()> {
            let dest = w.nodes[b];
            let [lat, lon] = map.nodes[&dest]
                .coords
                .context("unresolved edge destination")?;
            edge.execute(params![
                w.nodes[a],
                id,
                a,
                b,
                dest,
                m,
                lat,
                lon,
                attr("railway"),
                attr("service"),
                attr("highspeed") == Some("yes")
            ])?;
            Ok(())
        };
        let mut start = 0;
        let mut length = 0.;
        let mut prev = [0.; 2];
        let (mut min, mut max) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for (i, n) in w.nodes.iter().enumerate() {
            let nd = &map.nodes[n];
            let p = degrees(nd.coords.context("unresolved node")?);
            for j in 0..2 {
                min[j] = min[j].min(p[j]);
                max[j] = max[j].max(p[j]);
            }
            let junction = i == 0 || i + 1 == w.nodes.len() || nd.junction;
            shape.execute(params![id, i, n, junction])?;
            if i > 0 {
                length += distance(prev, p);
                if junction {
                    if dir != Some("-1") {
                        emit(start, i, length)?;
                    }
                    if !matches!(dir, Some("yes" | "true" | "1")) {
                        emit(i, start, length)?;
                    }
                    start = i;
                    length = 0.;
                }
            }
            prev = p;
        }
        bounds.execute(params![id, min[0], max[0], min[1], max[1]])?;
    }
    Ok(())
}

fn attributes(db: &Connection, map: &Map, groups: &mut Groups) -> Result<()> {
    let mut rel = db.prepare("INSERT INTO relations VALUES(?,?,?,?,?,?,?,?,?)")?;
    let mut member = db.prepare("INSERT INTO members VALUES(?,?,?,?,?)")?;
    for (&id, r) in &map.relations {
        let attr = |k: &str| tag(&r.tags, k);
        rel.execute(params![
            id,
            attr("name"),
            attr("ref"),
            attr("type"),
            attr("route").or_else(|| attr("route_master")),
            groups.add(&r.tags, None, None),
            attr("colour"),
            attr("from"),
            attr("to")
        ])?;
        for (seq, m) in r.members.iter().enumerate() {
            member.execute(params![id, seq, m.key.0.to_string(), m.key.1, m.role])?;
        }
    }
    let mut station = db.prepare("INSERT INTO stations VALUES(?,?,?,?,?,?,?,?,?)")?;
    let mut bounds = db.prepare("INSERT INTO station_bounds VALUES(?,?,?,?,?)")?;
    for (i, (&(kind, id), s)) in map.stations.iter().enumerate() {
        let [lat, lon] = s.point.context("missing station coordinate")?;
        let group = groups.add(&s.tags, s.area.map(|a| &map.areas[&a].tags), Some(&s.title));
        station.execute(params![
            i + 1,
            format!("{kind}{id}"),
            s.title,
            lat,
            lon,
            s.area,
            s.station,
            s.stop,
            group
        ])?;
        bounds.execute(params![i + 1, lat, lat, lon, lon])?;
    }
    Ok(())
}

pub fn build(source: &Path, file: &Path, region: &str) -> Result<Value> {
    build_with_corrections(source, file, region, None)
}

pub fn build_with_corrections(
    source: &Path,
    file: &Path,
    region: &str,
    corrections: Option<&Path>,
) -> Result<Value> {
    ensure!(
        !file.exists(),
        "database already exists, choose another path"
    );
    let rules = corrections::Rules::load(corrections, region)?;
    let parent = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut hash = Sha256::new();
    let mut input = fs::File::open(source)?;
    let stamp = input.metadata()?;
    std::io::copy(&mut input, &mut hash)?;
    let digest = format!("{:x}", hash.finalize());
    let mut map = Map::read(source)?;
    let after = source.metadata()?;
    ensure!(
        stamp.len() == after.len() && stamp.modified()? == after.modified()?,
        "PBF changed during import"
    );
    let report = rules.apply(&mut map)?;
    let mut build_id = format!("{region}-{}-{}", &digest[..16], env!("CARGO_PKG_VERSION"));
    if let Some(r) = &report {
        build_id.push_str(&format!("-fix-{}", &r.sha256[..16]));
    }
    let tmp = tempfile::NamedTempFile::new_in(parent)?.into_temp_path();
    eprintln!("Writing SQLite graph and spatial indexes…");
    let mut db = Connection::open(&tmp)?;
    db.execute_batch("PRAGMA cache_size=-65536; PRAGMA journal_mode=DELETE;")?;
    let tx = db.transaction()?;
    tx.execute_batch(include_str!("schema.sql"))?;
    let mut groups = Groups::default();
    geometry(&tx, &map, &mut groups)?;
    attributes(&tx, &map, &mut groups)?;
    groups.save(&tx)?;
    tx.execute_batch(
        "CREATE INDEX by_member ON members(kind,member_id);
        CREATE INDEX station_name ON stations(name);
        CREATE INDEX station_group ON stations(labels);
        CREATE INDEX way_group ON ways(labels);
        CREATE INDEX relation_group ON relations(labels);
        CREATE INDEX by_key ON labels(folded,group_id); ANALYZE;",
    )?;
    let mut info = json!({"region":region,"data_timestamp":map.timestamp,"data_date":map.timestamp.as_ref().map(|s|&s[..10]),
        "index_format":3,"source_sha256":digest,"generator":env!("CARGO_PKG_VERSION"),
        "build_id":build_id,
        "counts":{"nodes":map.nodes.len(),"ways":map.ways.len(),"stations":map.stations.len(),
            "relations":map.relations.len(),"edges":count(&tx,"edges")?}});
    drop(map);
    if let Some(r) = report {
        info["corrections"] = json!(r);
    }
    for (key, v) in info.as_object().unwrap() {
        tx.execute(
            "INSERT INTO metadata VALUES(?,?)",
            params![key, v.to_string()],
        )?;
    }
    tx.commit()?;
    db.execute_batch("VACUUM")?;
    db.close().map_err(|(_, e)| e)?;
    eprintln!("Checking database…");
    {
        let (conn, values) = open(&tmp)?;
        validate(&conn, &values)?;
    }
    tmp.persist_noclobber(file)?;
    Ok(info)
}

pub fn open(file: &Path) -> Result<(Connection, Value)> {
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch(
        "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA cache_size=-8192; BEGIN;",
    )?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let app: i64 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    ensure!(
        version == 3 && app == 0x5241494c,
        "expected Rail Explorer SQLite v3"
    );
    let mut info = json!({});
    let mut q = db.prepare("SELECT key,value FROM metadata")?;
    for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (k, v) = row?;
        info[k] = serde_json::from_str(&v)?;
    }
    drop(q);
    ensure!(
        info["index_format"] == 3 && info["region"].is_string(),
        "invalid database metadata"
    );
    Ok((db, info))
}

fn count(db: &Connection, table: &str) -> Result<i64> {
    Ok(db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?)
}

pub fn validate(db: &Connection, info: &Value) -> Result<()> {
    let check: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    ensure!(check == "ok", "SQLite integrity check: {check}");
    for table in ["ways", "nodes", "stations", "relations", "edges"] {
        ensure!(
            count(db, table)? == info["counts"][table],
            "wrong {table} count"
        );
    }
    for (idx, table) in [("way_bounds", "ways"), ("station_bounds", "stations")] {
        let result: String = db.query_row("SELECT rtreecheck(?)", [idx], |r| r.get(0))?;
        ensure!(
            result == "ok" && count(db, idx)? == count(db, table)?,
            "invalid {idx}"
        );
    }
    let missing: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM way_nodes p
      LEFT JOIN nodes n ON p.node_id=n.id WHERE n.id IS NULL)",
        [],
        |r| r.get(0),
    )?;
    ensure!(!missing, "missing shape node");
    let bad: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM edges e
        LEFT JOIN way_nodes s ON s.way_id=e.way_id AND s.seq=e.a
        LEFT JOIN way_nodes t ON t.way_id=e.way_id AND t.seq=e.b
        LEFT JOIN ways w ON w.id=e.way_id
        LEFT JOIN nodes n ON n.id=e.dst
        WHERE s.node_id IS NOT e.src OR t.node_id IS NOT e.dst OR e.meters<0 OR e.a=e.b
        OR n.lat_e7 IS NOT e.lat_e7 OR n.lon_e7 IS NOT e.lon_e7 OR w.mode IS NOT e.mode
        OR w.service IS NOT e.service OR (w.highspeed IS 'yes') IS NOT e.highspeed
        OR (e.a<e.b AND w.oneway='-1') OR (e.a>e.b AND w.oneway IN ('yes','1','true')))",
        [],
        |r| r.get(0),
    )?;
    ensure!(!bad, "invalid edge endpoints");
    Ok(())
}

/// Read-only candidates for human review. Never feed these into the rule list automatically.
pub fn direction_gaps(db: &Connection) -> Result<Vec<Value>> {
    let mut query = db.prepare(include_str!("index/direction_gaps.sql"))?;
    let mut rows = query.query([])?;
    let mut gaps = Vec::new();
    while let Some(row) = rows.next()? {
        let ways = row
            .get_ref(4)?
            .as_str()?
            .split(',')
            .map(str::parse::<i64>)
            .collect::<Result<Vec<_>, _>>()?;
        gaps.push(json!({
            "mode": row.get::<_,String>(0)?, "name": row.get::<_,Option<String>>(1)?,
            "ref": row.get::<_,Option<String>>(2)?, "meters": row.get::<_,f64>(3)?,
            "suspect_ways": ways, "incoming_way": row.get::<_,i64>(5)?,
            "outgoing_way": row.get::<_,i64>(6)?,
            "point": [row.get::<_,f64>(7)?,row.get::<_,f64>(8)?],
        }));
    }
    Ok(gaps)
}
