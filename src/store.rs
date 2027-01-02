//! Read only geometry near an input, and outgoing edges reached by the search.
use crate::{
    geo::{self, Point},
    names::normalize,
    problem,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Input {
    Text(String),
    Coordinate(Point),
}

#[derive(Clone, Serialize, Debug)]
pub struct Station {
    pub id: Option<String>,
    pub name: String,
    pub point: Point,
    pub stop_area: Option<i64>,
    pub station: bool,
    pub stop: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    matched: Option<Match>,
}
#[derive(Clone, Serialize, Debug)]
struct Match {
    matched_name: String,
    matched_tag: String,
    match_type: &'static str,
}
impl Station {
    pub fn title(&self) -> &str {
        self.display_name.as_deref().unwrap_or(&self.name)
    }
}
pub fn display(db: &Connection, group: Option<i64>, lang: &str, fallback: &str) -> Result<String> {
    if let Some(id) = group {
        let mut lang = lang.to_lowercase();
        let mut stmt = db.prepare_cached(
            "SELECT value FROM labels WHERE group_id=? AND tag=? COLLATE NOCASE ORDER BY seq",
        )?;
        while !lang.is_empty() {
            if let Some(name) = stmt
                .query_row(params![id, format!("name:{lang}")], |r| r.get(0))
                .optional()?
            {
                return Ok(name);
            }
            if let Some((short, _)) = lang.rsplit_once('-') {
                lang = short.to_owned();
            } else {
                break;
            }
        }
    }
    Ok(fallback.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Hit {
    score: (usize, bool, bool, bool),
    tag: String,
    text: String,
}
fn matching(db: &Connection, query: &str, exact: bool) -> Result<HashMap<i64, Hit>> {
    let key = normalize(query);
    ensure!(!key.is_empty(), "empty query");
    let predicate = if exact {
        "folded=?1"
    } else {
        "instr(folded,?1)>0"
    };
    let mut st = db.prepare_cached(&format!(
        "SELECT group_id,tag,value,folded FROM labels WHERE {predicate} ORDER BY group_id,seq"
    ))?;
    let mut rows = st.query([&key])?;
    let mut hits = HashMap::<i64, Hit>::new();
    while let Some(row) = rows.next()? {
        let (id, tag, text, folded): (i64, String, String, String) =
            (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
        if tag == "ref" && text != query {
            continue;
        }
        let kind = if text.to_lowercase() == query.to_lowercase() {
            0
        } else if folded == key {
            1
        } else {
            2
        };
        let hit = Hit {
            score: (
                kind,
                tag.starts_with("old_name"),
                tag != "name",
                !tag.starts_with("name") && tag != "ref",
            ),
            tag,
            text,
        };
        if hits.get(&id).is_none_or(|h| h.score > hit.score) {
            hits.insert(id, hit);
        }
    }
    Ok(hits)
}

fn read_station(db: &Connection, row: &Row, lang: Option<&str>) -> Result<Station> {
    let name: String = row.get("name")?;
    let display_name = match lang {
        Some(code) => Some(display(db, row.get("labels")?, code, &name)?),
        None => None,
    };
    Ok(Station {
        id: row.get("osm_id")?,
        name,
        point: [row.get("lat")?, row.get("lon")?],
        stop_area: row.get("area")?,
        station: row.get("station")?,
        stop: row.get("stop")?,
        display_name,
        matched: None,
    })
}

fn stations(
    db: &Connection,
    q: &str,
    exact: bool,
    lang: Option<&str>,
) -> Result<Vec<(Station, Hit)>> {
    let mut results = vec![];
    let mut direct = db.prepare_cached("SELECT * FROM stations WHERE osm_id=? AND name<>''")?;
    if let Some(row) = direct.query([q.to_ascii_lowercase()])?.next()? {
        let hit = Hit {
            score: (0, false, false, false),
            tag: "id".into(),
            text: q.to_string(),
        };
        return Ok(vec![(read_station(db, row, lang)?, hit)]);
    }
    let mut st = db.prepare_cached("SELECT * FROM stations WHERE labels=? AND name<>''")?;
    for (id, hit) in matching(db, q, exact)? {
        let mut rows = st.query([id])?;
        while let Some(row) = rows.next()? {
            let mut s = read_station(db, row, lang)?;
            let mut h = hit.clone();
            if exact && s.name.to_lowercase() == q.to_lowercase() {
                h.score = (0, false, false, false);
            } else if exact {
                s.matched = Some(Match {
                    matched_name: h.text.clone(),
                    matched_tag: h.tag.clone(),
                    match_type: if h.score.0 == 0 {
                        "exact"
                    } else {
                        "normalized"
                    },
                });
                h.score.0 += 1;
            }
            results.push((s, h));
        }
    }
    results.sort_by(|(a, x), (b, y)| {
        (x.score, !a.station, &a.name, &a.id).cmp(&(y.score, !b.station, &b.name, &b.id))
    });
    if exact && let Some((_, hit)) = results.first() {
        let best = hit.score;
        results.retain(|(_, h)| h.score == best);
    }
    Ok(results)
}

pub fn resolve(db: &Connection, v: &Input, lang: Option<&str>) -> Result<Station> {
    let point = match v {
        Input::Coordinate(p) => *p,
        Input::Text(raw) => {
            let q = raw.trim();
            if let Some((a, b)) = q.split_once(',')
                && let (Ok(a), Ok(b)) = (a.trim().parse(), b.trim().parse())
            {
                [a, b]
            } else {
                if q.contains(',') && !q.chars().any(char::is_alphabetic) {
                    return Err(problem(
                        "invalid_coordinate",
                        "expected latitude,longitude",
                        json!({}),
                    ));
                }
                let mut seen = HashSet::new();
                let mut options: Vec<_> = stations(db, q, true, lang)?
                    .into_iter()
                    .map(|(s, _)| s)
                    .filter(|s| s.stop_area.is_none_or(|id| seen.insert(id)))
                    .collect();
                return match options.len() {
                    0 => Err(problem(
                        "station_not_found",
                        q,
                        json!({"candidates":search(db,q,false,lang,10)?["results"]}),
                    )),
                    1 => Ok(options.remove(0)),
                    _ => Err(problem(
                        "ambiguous_station",
                        q,
                        json!({"candidates":options.iter().take(20).collect::<Vec<_>>()}),
                    )),
                };
            }
        }
    };
    if !(-90.0..=90.0).contains(&point[0]) || !(-180.0..=180.0).contains(&point[1]) {
        return Err(problem(
            "invalid_coordinate",
            "outside WGS84 range",
            json!({}),
        ));
    }
    Ok(Station {
        id: None,
        name: format!("{:?},{:?}", point[0], point[1]),
        point,
        station: false,
        stop: false,
        stop_area: None,
        display_name: None,
        matched: None,
    })
}

const LINES: &str = "SELECT id,coalesce(name,ref,cast(id as text)),ref,labels,origin,destination FROM relations WHERE type IN ('route','railway','route_master')";
pub fn search(
    db: &Connection,
    q: &str,
    line: bool,
    lang: Option<&str>,
    limit: usize,
) -> Result<Value> {
    let q = q.trim();
    let mut out = vec![];
    if line {
        let hits = matching(db, q, false)?;
        let mut st = db.prepare_cached(LINES)?;
        let mut rows = st.query([])?;
        let mut sorted = vec![];
        let explicit = q.trim_start_matches('r').parse::<i64>().ok();
        while let Some(r) = rows.next()? {
            let (id, name, rf, group): (i64, String, Option<String>, Option<i64>) =
                (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            let hit = if Some(id) == explicit {
                Hit {
                    tag: "id".into(),
                    text: q.into(),
                    score: (0, false, false, false),
                }
            } else if let Some(h) = group.and_then(|g| hits.get(&g)) {
                h.clone()
            } else {
                continue;
            };
            let mut record = json!({"id":id,"name":name,"ref":rf,"from":r.get::<_,Option<String>>(4)?,"to":r.get::<_,Option<String>>(5)?});
            if let Some(l) = lang {
                record["display_name"] = display(db, group, l, &name)?.into();
            }
            sorted.push(((hit.tag != "id", hit.score, name, id), record, hit));
        }
        sorted.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, record, hit) in sorted {
            out.push((record, hit))
        }
    } else {
        for (s, h) in stations(db, q, false, lang)? {
            out.push((json!(s), h))
        }
    }
    let total = out.len();
    let results: Vec<_> = out
        .into_iter()
        .take(limit)
        .map(|(mut r, h)| {
            r["matched_tag"] = h.tag.into();
            r["matched_name"] = h.text.into();
            r["match_type"] = ["exact", "normalized", "substring"][h.score.0].into();
            r
        })
        .collect();
    Ok(json!({"results":results,"total":total}))
}

fn members(db: &Connection, id: i64, selector: &str) -> Result<HashSet<i64>> {
    if !db
        .prepare_cached("SELECT 1 FROM relations WHERE id=?")?
        .exists([id])?
    {
        return Err(problem(
            "line_not_found",
            selector,
            json!({"selector":selector}),
        ));
    }
    // UNION deduplicates visited relations even in cyclic route masters.
    let mut stmt=db.prepare_cached("WITH RECURSIVE tree(id) AS (
        SELECT ?1 UNION SELECT m.member_id FROM tree t JOIN members m ON m.relation_id=t.id WHERE m.kind='r')
        SELECT m.member_id FROM tree t JOIN members m ON m.relation_id=t.id JOIN ways w ON w.id=m.member_id WHERE m.kind='w'")?;
    let result = stmt
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    if result.is_empty() {
        return Err(problem("no_track", selector, json!({"selector":selector})));
    }
    Ok(result)
}
pub fn select_line(db: &Connection, q: &str) -> Result<HashSet<i64>> {
    let q = q.trim();
    let missing = || problem("line_not_found", q, json!({"selector":q}));
    if let Some(digits) = q.strip_prefix(['r', 'w'])
        && !digits.is_empty()
        && digits.bytes().all(|n| n.is_ascii_digit())
    {
        let id = digits
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| problem("invalid_line_id", q, json!({"selector":q})))?;
        if q.starts_with('r') {
            return members(db, id, q);
        }
        return if db
            .prepare_cached("SELECT 1 FROM ways WHERE id=?")?
            .exists([id])?
        {
            Ok(HashSet::from([id]))
        } else {
            Err(missing())
        };
    }
    let (field, text) = if let Some(s) = q.strip_prefix("name:") {
        ("name", s)
    } else if let Some(s) = q.strip_prefix("ref:") {
        ("ref", s)
    } else if q.bytes().all(|c| c.is_ascii_digit()) {
        ("ref", q)
    } else {
        ("", q)
    };
    ensure!(!text.trim().is_empty(), "empty line selector");
    let predicate = match field {
        "ref" => "ref=?1",
        "name" => "name=?1",
        _ => "(name=?1 OR ref=?1)",
    };
    for table in ["relations", "ways"] {
        let condition = if table == "relations" {
            "type IN ('route','railway','route_master') AND "
        } else {
            ""
        };
        let query = |pred: &str| {
            db.prepare_cached(&format!(
                "SELECT id FROM {table} WHERE {condition}{pred} ORDER BY id"
            ))
        };
        let mut ids = query(predicate)?
            .query_map([text], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.is_empty() && field.is_empty() {
            let mut matches = vec![];
            let mut stmt = query("labels=?")?;
            for (key, hit) in matching(db, text, true)? {
                for id in stmt.query_map([key], |r| r.get::<_, i64>(0))? {
                    matches.push((hit.score, id?))
                }
            }
            matches.sort_unstable();
            if let Some(&(best, _)) = matches.first() {
                ids.extend(matches.into_iter().take_while(|v| v.0 == best).map(|v| v.1));
            }
        }
        if table == "ways" && !ids.is_empty() {
            return Ok(ids.into_iter().collect());
        }
        if ids.len() > 1 {
            let mut options = vec![];
            for id in ids.iter().take(20) {
                options.push(db.query_row(&format!("{LINES} AND id=?"),[id],|r|Ok(json!({"id":id,"name":r.get::<_,String>(1)?,"ref":r.get::<_,Option<String>>(2)?})))?);
            }
            return Err(problem(
                "ambiguous_line",
                q,
                json!({"selector":q,"candidates":options}),
            ));
        }
        if let Some(id) = ids.first() {
            return members(db, *id, q);
        }
    }
    Err(missing())
}

pub struct Shape {
    pub nodes: Vec<(i64, bool)>,
    pub points: Vec<Point>,
}
pub fn shape(db: &Connection, wid: i64) -> Result<Shape> {
    let mut stmt=db.prepare_cached("SELECT node_id,junction,lat_e7,lon_e7 FROM way_nodes JOIN nodes ON nodes.id=node_id WHERE way_id=? ORDER BY seq")?;
    let mut rows = stmt.query([wid])?;
    let mut shape = Shape {
        nodes: vec![],
        points: vec![],
    };
    while let Some(r) = rows.next()? {
        shape.nodes.push((r.get(0)?, r.get(1)?));
        shape.points.push(geo::degrees([r.get(2)?, r.get(3)?]));
    }
    ensure!(shape.points.len() > 1, "invalid way {wid}");
    Ok(shape)
}

// Geometry belongs to one read-only database and one continuous leg.
// Never cache projections, station permissions or routing decisions.
pub(crate) struct Shapes<'a> {
    db: &'a Connection,
    cache: RefCell<ShapeCache>,
}

#[derive(Default)]
struct ShapeCache {
    ways: HashMap<i64, Rc<Shape>>,
    points: usize,
    reads: usize,
    hits: usize,
}

impl<'a> Shapes<'a> {
    pub(crate) fn new(db: &'a Connection) -> Self {
        Self {
            db,
            cache: RefCell::default(),
        }
    }

    pub(crate) fn get(&self, way: i64) -> Result<Rc<Shape>> {
        let mut cache = self.cache.borrow_mut();
        if let Some(hit) = cache.ways.get(&way).cloned() {
            cache.hits += 1;
            return Ok(hit);
        }
        let result = Rc::new(shape(self.db, way)?);
        cache.reads += 1;
        // Bound both the map and its backing geometry on long itineraries.
        // An oversized way is still read and processed in full.
        if cache.ways.len() < 2_048 && cache.points + result.points.len() <= 16_384 {
            cache.points += result.points.len();
            cache.ways.insert(way, result.clone());
        }
        Ok(result)
    }

    pub(crate) fn stats(&self) -> (usize, usize) {
        let cache = self.cache.borrow();
        (cache.reads, cache.hits)
    }

    pub(crate) fn clear(&mut self) {
        *self.cache.get_mut() = ShapeCache::default();
    }
}

#[derive(Serialize, Clone)]
pub struct Nearby {
    pub way_id: i64,
    pub offset_m: f64,
    pub snapped_point: Point,
    pub mode: String,
    pub name: Option<String>,
    pub service: Option<String>,
    pub oneway: Option<String>,
    pub highspeed: Option<String>,
    pub usage: Option<String>,
    pub maxspeed: Option<String>,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    #[serde(skip)]
    pub pos: f64,
    #[serde(skip)]
    pub group: Option<i64>,
}

pub(crate) fn search_bounds(p: Point, radius: f64) -> [f64; 4] {
    let lat = (radius / geo::EARTH).to_degrees();
    let cos = (p[0].abs() + lat).min(90.).to_radians().cos();
    let lon = (lat / cos).min(180.);
    [p[0] - lat, p[0] + lat, p[1] - lon, p[1] + lon]
}

// The first box includes the search circle. The second lies entirely inside
// it, using the widest parallel in that box for a conservative longitude.
pub(crate) fn nested_bounds(p: Point, radius: f64) -> [f64; 8] {
    let [south, north, west, east] = search_bounds(p, radius);
    let [lat, lon] = p;
    let dy = (radius / geo::EARTH).to_degrees() / std::f64::consts::SQRT_2;
    let dx = dy / (lat.abs() - dy).max(0.).to_radians().cos();
    [
        south,
        north,
        west,
        east,
        lat - dy,
        lat + dy,
        lon - dx,
        lon + dx,
    ]
}

// A conservative distance to a way's R-tree box. Latitude and longitude
// gaps independently lower-bound the two terms of the haversine. Use the
// smallest cosine in the box and allow for wraparound at the antimeridian.
fn box_distance(p: Point, [south, north, west, east]: [f64; 4]) -> f64 {
    let lat = (south - p[0]).max(p[0] - north).max(0.);
    let lon = (west - p[1])
        .max(p[1] - east)
        .max(0.)
        .min((360. + p[1] - east).max(0.))
        .min((360. + west - p[1]).max(0.));
    let cos = south.abs().max(north.abs()).min(90.).to_radians().cos();
    let h = (lat.to_radians() * 0.5).sin().powi(2)
        + p[0].to_radians().cos() * cos * (lon.to_radians() * 0.5).sin().powi(2);
    // Chord length is no greater than arc length. Keep ties and roundoff.
    2. * geo::EARTH * h.sqrt() - 0.001
}

pub(crate) enum TrackFilter {
    Skip,
    Keep,
    Example(&'static str),
}

pub fn nearby(
    db: &Connection,
    p: Point,
    radius: f64,
    mode: Option<&str>,
    avoid_service: bool,
) -> Result<Vec<Nearby>> {
    nearby_where(
        db,
        p,
        radius,
        |_, kind, service| {
            if mode.is_none_or(|m| m == kind) && (!avoid_service || service.is_none()) {
                TrackFilter::Keep
            } else {
                TrackFilter::Skip
            }
        },
        |way| Ok(Rc::new(shape(db, way)?)),
    )
}

// Apply metadata restrictions before fetching or projecting a polyline.
pub(crate) fn nearby_where(
    db: &Connection,
    p: Point,
    radius: f64,
    accept: impl Fn(i64, &str, Option<&str>) -> TrackFilter,
    load: impl Fn(i64) -> Result<Rc<Shape>>,
) -> Result<Vec<Nearby>> {
    let mut stmt=db.prepare_cached("SELECT w.id,w.name,w.ref,w.mode,w.service,w.oneway,w.highspeed,w.usage,w.maxspeed,w.labels,
        b.min_lat,b.max_lat,b.min_lon,b.max_lon FROM way_bounds b CROSS JOIN ways w ON b.id=w.id WHERE b.max_lat>=?1 AND b.min_lat<=?2 AND b.max_lon>=?3 AND b.min_lon<=?4")?;
    let mut rows = stmt.query(search_bounds(p, radius))?;
    let mut near = vec![];
    let mut examples = HashMap::<_, f64>::new();
    while let Some(r) = rows.next()? {
        let way_id = r.get(0)?;
        let kind = r.get_ref(3)?.as_str()?;
        let service = r.get_ref(4)?.as_str_or_null()?;
        let filter = accept(way_id, kind, service);
        if matches!(filter, TrackFilter::Skip) {
            continue;
        }
        let lower = box_distance(p, [r.get(10)?, r.get(11)?, r.get(12)?, r.get(13)?]);
        if lower > radius {
            continue;
        }
        // Routing only displays the nearest rejection per (reason, line).
        // Never prune an eligible track or an example that could win a tie.
        let example = if let TrackFilter::Example(reason) = filter {
            let key = r.get::<_, Option<String>>(1)?.or(r.get(2)?);
            let best = examples.entry((reason, key)).or_insert(radius);
            if lower > *best {
                continue;
            }
            Some(best)
        } else {
            None
        };
        let (offset_m, snapped_point, pos) = geo::project(&load(way_id)?.points, p);
        if offset_m <= radius {
            if let Some(best) = example {
                *best = best.min(offset_m);
            }
            near.push(Nearby {
                way_id,
                name: r.get(1)?,
                reference: r.get(2)?,
                mode: kind.to_owned(),
                service: service.map(str::to_owned),
                oneway: r.get(5)?,
                highspeed: r.get(6)?,
                usage: r.get(7)?,
                maxspeed: r.get(8)?,
                group: r.get(9)?,
                offset_m,
                snapped_point,
                pos,
            });
        }
    }
    near.sort_by(|a, b| {
        a.offset_m
            .total_cmp(&b.offset_m)
            .then(a.way_id.cmp(&b.way_id))
    });
    Ok(near)
}

/// KML uses an explicit track colour first. Only an unambiguous passenger
/// relation colour is inherited, and only along other passenger relations.
pub fn colour(db: &Connection, way: i64, leg: usize) -> Result<String> {
    fn rgb(s: &str) -> Option<String> {
        let s = s.trim().strip_prefix('#')?;
        if !s.bytes().all(|x| x.is_ascii_hexdigit()) {
            return None;
        }
        match s.len() {
            6 => Some(s.to_ascii_lowercase()),
            3 => Some(
                s.to_ascii_lowercase()
                    .chars()
                    .flat_map(|c| [c, c])
                    .collect(),
            ),
            _ => None,
        }
    }
    let own: Option<String> = db
        .prepare_cached("SELECT colour FROM ways WHERE id=?")?
        .query_row([way], |r| r.get(0))?;
    if let Some(c) = own.as_deref().and_then(rgb) {
        return Ok(c);
    }
    let mut stmt=db.prepare_cached("WITH RECURSIVE ancestors(kind,id) AS (
        SELECT 'w',?1
        UNION SELECT 'r',r.id FROM ancestors a JOIN members m ON m.kind=a.kind AND m.member_id=a.id
        JOIN relations r ON r.id=m.relation_id
        WHERE r.type IN ('route','route_master') AND r.route IN ('railway','train','subway','tram','monorail','light_rail')
    ) SELECT r.colour FROM ancestors a JOIN relations r ON r.id=a.id WHERE a.kind='r' AND r.colour IS NOT NULL")?;
    let mut rows = stmt.query([way])?;
    let mut colors = HashSet::new();
    while let Some(row) = rows.next()? {
        if let Some(c) = rgb(row.get_ref(0)?.as_str()?) {
            colors.insert(c);
        }
    }
    let palette = ["1976d2", "8e44ad", "00897b", "e67e22", "c0392b"];
    Ok(if colors.len() == 1 {
        colors.into_iter().next().unwrap()
    } else {
        palette[leg % palette.len()].to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_geometry_does_not_reuse_the_projection_or_outlive_the_leg() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute_batch(
            "INSERT INTO nodes VALUES (1,0,0),(2,0,100000);
             INSERT INTO ways(id,mode) VALUES (10,'rail');
             INSERT INTO way_bounds VALUES (10,0,0,0,0.01);
             INSERT INTO way_nodes VALUES (10,0,1,1),(10,1,2,1);",
        )?;
        let mut shapes = Shapes::new(&db);
        for lon in [0.002, 0.008] {
            let hits = nearby_where(
                &db,
                [0., lon],
                100.,
                |_, _, _| TrackFilter::Keep,
                |way| shapes.get(way),
            )?;
            assert_eq!(hits.len(), 1);
            assert!((hits[0].pos - lon / 0.01).abs() < 1e-9);
        }
        assert_eq!(shapes.stats(), (1, 1));
        shapes.clear();
        shapes.get(10)?;
        assert_eq!(shapes.stats(), (1, 0));
        Ok(())
    }

    #[test]
    fn box_lower_bound_includes_ties_high_latitudes_and_wrapping() {
        for (p, bounds, point) in [
            ([0., 0.], [0., 0., 0., 1.], [0., 0.]),
            (
                [75., 100.],
                [75.001, 75.1, 100.002, 100.004],
                [75.001, 100.002],
            ),
            (
                [-88., -179.999],
                [-88.1, -87.9, 179.998, 179.999],
                [-88., 179.999],
            ),
        ] {
            assert!(box_distance(p, bounds) <= geo::distance(p, point));
        }
        assert!(box_distance([0., 0.], [0.004, 0.005, 0.004, 0.005]) > 500.);
    }
}
