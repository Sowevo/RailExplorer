//! Only railway nodes and station geometries survive the PBF scan.
//! Recording block offsets keeps input order independent of n/w/r ordering.
use crate::{
    geo::{Point, degrees},
    names::{Tags, name, tag},
};
use anyhow::{Result, bail, ensure};
use chrono::DateTime;
use osmpbf::{Blob, BlobDecode, BlobReader, ByteOffset, PrimitiveBlock, RelMemberType};
use rayon::prelude::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

pub type Id = i64;
pub type Key = (char, Id);
pub struct Way {
    pub nodes: Vec<Id>,
    pub tags: Tags,
}
#[derive(Clone)]
pub struct Member {
    pub key: Key,
    pub role: String,
}
#[derive(Clone)]
pub struct Relation {
    pub tags: Tags,
    pub members: Vec<Member>,
}
#[derive(Default)]
pub struct Station {
    pub tags: Tags,
    pub point: Option<Point>,
    pub area: Option<Id>,
    pub title: String,
    pub station: bool,
    pub stop: bool,
    rail: bool,
    bus: bool,
}
#[derive(Default)]
pub struct Node {
    pub coords: Option<[i32; 2]>,
    pub rail: bool,
    pub junction: bool,
}
#[derive(Default)]
pub struct Map {
    pub timestamp: Option<String>,
    pub ways: BTreeMap<Id, Way>,
    pub nodes: HashMap<Id, Node>,
    pub relations: BTreeMap<Id, Relation>,
    pub stations: BTreeMap<Key, Station>,
    pub areas: BTreeMap<Id, Relation>,
    platforms: HashMap<Id, Vec<Id>>,
    route_stops: HashSet<Key>,
}

fn track_type(s: &str) -> bool {
    matches!(s, "rail" | "subway" | "light_rail" | "monorail")
}
fn feature(k: &str, v: &str) -> bool {
    (k == "railway" && matches!(v, "station" | "halt" | "stop" | "tram_stop" | "platform"))
        || (k == "public_transport" && matches!(v, "station" | "stop_position" | "platform"))
}
fn copy_tags<'a>(iter: impl Iterator<Item = (&'a str, &'a str)>) -> Tags {
    iter.map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}
fn bus_only(tags: &Tags) -> bool {
    (tag(tags, "bus") == Some("yes")
        || tag(tags, "highway") == Some("bus_stop")
        || tag(tags, "amenity") == Some("bus_station"))
        && !rail_mode(tags)
}
fn rail_mode(tags: &Tags) -> bool {
    ["train", "subway", "light_rail", "monorail", "tram"]
        .iter()
        .any(|k| tag(tags, k) == Some("yes"))
}
impl Station {
    fn new(tags: Tags, point: Option<Point>) -> Self {
        let rw = tag(&tags, "railway");
        let pt = tag(&tags, "public_transport");
        let bus = bus_only(&tags);
        let rail = !bus && (rw.is_some_and(|v| feature("railway", v)) || rail_mode(&tags));
        let station =
            matches!(rw, Some("station" | "halt" | "tram_stop")) || (pt == Some("station") && rail);
        let stop = point.is_some() && (pt == Some("stop_position") || rw == Some("stop"));
        Self {
            title: name(&tags).to_owned(),
            tags,
            point,
            area: None,
            station,
            stop,
            bus,
            rail,
        }
    }
}

fn scan(
    blobs: impl Iterator<Item = osmpbf::Result<Blob>>,
    mut visit: impl FnMut(ByteOffset, BlobDecode<'_>) -> Result<()>,
) -> Result<()> {
    let mut blobs = blobs.fuse();
    loop {
        let batch = blobs
            .by_ref()
            .take(12)
            .collect::<osmpbf::Result<Vec<_>>>()?;
        if batch.is_empty() {
            break;
        }
        // Decode a bounded batch in parallel. Apply in input order for reproducibility.
        let blocks = batch.par_iter().map(Blob::decode).collect::<Vec<_>>();
        for (blob, block) in batch.iter().zip(blocks) {
            visit(blob.offset().expect("seekable PBF reader"), block?)?;
        }
    }
    Ok(())
}

impl Map {
    pub fn read(path: &Path) -> Result<Self> {
        let mut map = Map::default();
        let (mut nodes, mut relations) = (Vec::new(), Vec::new());
        let mut reader = BlobReader::seekable_from_path(path)?;
        let mut header = false;
        eprintln!("Reading OSM ways…");
        scan(&mut reader, |pos, block| {
            match block {
                BlobDecode::OsmHeader(h) => {
                    header = true;
                    for feat in h.required_features() {
                        ensure!(
                            matches!(
                                feat.as_str(),
                                "OsmSchema-V0.6" | "DenseNodes" | "LocationsOnWays"
                            ),
                            "unsupported PBF feature {feat}"
                        );
                    }
                    map.timestamp = h
                        .osmosis_replication_timestamp()
                        .and_then(|t| DateTime::from_timestamp(t, 0))
                        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
                }
                BlobDecode::OsmData(b) => {
                    if b.groups()
                        .any(|g| g.nodes().next().is_some() || g.dense_nodes().next().is_some())
                    {
                        nodes.push(pos)
                    }
                    if b.groups().any(|g| g.relations().next().is_some()) {
                        relations.push(pos)
                    }
                    map.ways(&b)?;
                }
                _ => {}
            }
            Ok(())
        })?;
        ensure!(header && !map.ways.is_empty(), "no railways in PBF");
        eprintln!("{} ways. Resolving relations…", map.ways.len());
        scan(
            relations.into_iter().map(|p| reader.blob_from_offset(p)),
            |_, block| {
                if let BlobDecode::OsmData(b) = block {
                    map.relations(&b)?
                }
                Ok(())
            },
        )?;
        map.retain_ancestors();
        eprintln!("Reading coordinates and station features…");
        scan(
            nodes.into_iter().map(|p| reader.blob_from_offset(p)),
            |_, block| {
                if let BlobDecode::OsmData(b) = block {
                    for g in b.groups() {
                        for n in g.nodes() {
                            map.node(n.id(), n.nano_lat(), n.nano_lon(), n.tags())?;
                        }
                        for n in g.dense_nodes() {
                            map.node(n.id(), n.nano_lat(), n.nano_lon(), n.tags())?;
                        }
                    }
                }
                Ok(())
            },
        )?;
        map.finish_stations();
        for (id, n) in &map.nodes {
            if n.rail && n.coords.is_none() {
                bail!("missing railway node {id}")
            }
        }
        Ok(map)
    }

    fn ways(&mut self, b: &PrimitiveBlock) -> Result<()> {
        for g in b.groups() {
            for w in g.ways() {
                if w.tags().any(|(k, v)| k == "railway" && track_type(v)) {
                    let nodes: Vec<_> = w.refs().collect();
                    ensure!(nodes.len() >= 2, "incomplete way {}", w.id());
                    for id in &nodes {
                        let n = self.nodes.entry(*id).or_default();
                        n.junction = n.rail; // Also covers repeated nodes within a loop.
                        n.rail = true;
                    }
                    self.ways.insert(
                        w.id(),
                        Way {
                            nodes,
                            tags: copy_tags(w.tags()),
                        },
                    );
                }
                if w.tags().any(|(k, v)| feature(k, v)) {
                    self.stations
                        .insert(('w', w.id()), Station::new(copy_tags(w.tags()), None));
                    for id in w.refs() {
                        self.nodes.entry(id).or_default();
                    }
                    self.platforms.insert(w.id(), w.refs().collect());
                }
            }
        }
        Ok(())
    }
    fn relations(&mut self, b: &PrimitiveBlock) -> Result<()> {
        for g in b.groups() {
            for r in g.relations() {
                let area = r.tags().any(|p| p == ("public_transport", "stop_area"));
                let direct = r.members().any(|m| {
                    m.member_type == RelMemberType::Way && self.ways.contains_key(&m.member_id)
                });
                if !area
                    && !direct
                    && !r
                        .members()
                        .any(|m| m.member_type == RelMemberType::Relation)
                {
                    continue;
                }
                let tags = copy_tags(r.tags());
                let route = direct
                    && tag(&tags, "type") == Some("route")
                    && matches!(
                        tag(&tags, "route"),
                        Some("train" | "subway" | "light_rail" | "monorail" | "tram")
                    );
                let mut members = vec![];
                for m in r.members() {
                    let kind = match m.member_type {
                        RelMemberType::Node => 'n',
                        RelMemberType::Way => 'w',
                        RelMemberType::Relation => 'r',
                    };
                    let key = (kind, m.member_id);
                    let role = m.role()?.to_owned();
                    let stop = route && matches!(role.split('_').next(), Some("stop" | "platform"));
                    if stop {
                        self.route_stops.insert(key);
                    }
                    if (area || stop) && kind == 'n' {
                        self.nodes.entry(m.member_id).or_default();
                        self.stations.entry(key).or_default();
                    }
                    members.push(Member { key, role });
                }
                let rel = Relation { tags, members };
                if area {
                    self.areas.insert(r.id(), rel.clone());
                }
                self.relations.insert(r.id(), rel);
            }
        }
        Ok(())
    }

    fn retain_ancestors(&mut self) {
        let mut parents = HashMap::<Id, Vec<Id>>::new();
        let mut todo = vec![];
        for (&id, r) in &self.relations {
            let mut direct = false;
            for m in &r.members {
                match m.key {
                    ('w', key) if self.ways.contains_key(&key) => direct = true,
                    ('r', key) => parents.entry(key).or_default().push(id),
                    _ => {}
                }
            }
            if direct {
                todo.push(id)
            }
        }
        let mut keep = HashSet::new();
        while let Some(id) = todo.pop() {
            if keep.insert(id)
                && let Some(next) = parents.remove(&id)
            {
                todo.extend(next)
            }
        }
        self.relations.retain(|id, _| keep.contains(id));
    }

    fn node<'a>(
        &mut self,
        id: Id,
        lat: i64,
        lon: i64,
        tags: impl Iterator<Item = (&'a str, &'a str)> + Clone,
    ) -> Result<()> {
        let slot = self.nodes.get_mut(&id);
        let feature = tags.clone().any(|(k, v)| feature(k, v));
        if slot.is_none() && !feature {
            return Ok(());
        }
        ensure!(
            lat % 100 == 0 && lon % 100 == 0,
            "node {id} exceeds E7 precision"
        );
        let coords = [i32::try_from(lat / 100)?, i32::try_from(lon / 100)?];
        if let Some(n) = slot {
            n.coords = Some(coords)
        }
        if feature {
            self.stations.insert(
                ('n', id),
                Station::new(copy_tags(tags), Some(degrees(coords))),
            );
        } else if let Some(s) = self.stations.get_mut(&('n', id)) {
            s.point = Some(degrees(coords))
        }
        Ok(())
    }

    fn finish_stations(&mut self) {
        for (id, nodes) in self.platforms.drain() {
            // Accumulate E7 integers to avoid rounding drift on long platform rings.
            let mut sum = [0_i64, 0_i64];
            let mut count = 0.;
            for point in nodes.iter().filter_map(|id| self.nodes[id].coords) {
                sum[0] += i64::from(point[0]);
                sum[1] += i64::from(point[1]);
                count += 1.;
            }
            if count > 0. {
                self.stations.get_mut(&('w', id)).unwrap().point =
                    Some(sum.map(|v| v as f64 / (count * crate::geo::SCALE)));
            }
        }
        for k in &self.route_stops {
            if let Some(s) = self.stations.get_mut(k) {
                s.rail = true;
            }
        }
        let mut areas: HashMap<Key, HashSet<Id>> = HashMap::new();
        for (&id, r) in &self.areas {
            let rail = !bus_only(&r.tags)
                && r.members
                    .iter()
                    .any(|m| self.stations.get(&m.key).is_some_and(|s| s.rail));
            for m in &r.members {
                if let Some(st) = self.stations.get_mut(&m.key) {
                    areas.entry(m.key).or_default().insert(id);
                    st.rail |= rail && !st.bus;
                }
            }
        }
        for (k, ids) in areas {
            if ids.len() != 1 {
                continue;
            }
            let area = *ids.iter().next().unwrap();
            let st = self.stations.get_mut(&k).unwrap();
            st.area = Some(area);
            let title = name(&self.areas[&area].tags);
            if !title.is_empty() {
                st.title = title.to_owned()
            }
        }
        self.stations.retain(|k, s| {
            let keep = s.rail && !s.bus && s.point.is_some() && (!s.title.is_empty() || s.station);
            if keep
                && k.0 == 'n'
                && let Some(n) = self.nodes.get_mut(&k.1)
            {
                n.junction = true;
            }
            keep
        });
        self.nodes.retain(|_, n| n.rail);
    }
}
