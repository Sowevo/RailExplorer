use crate::{
    geo::{self, Point},
    problem,
    store::{self, Input, Nearby, Station},
};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cmp::Ordering,
    collections::{BinaryHeap, HashMap, HashSet},
    time::Instant,
};

const MAX_STATES: usize = 500_000;
const OFFSET_WEIGHT: f64 = 10.0;
pub fn round(m: f64) -> f64 {
    (m * 10.).round_ties_even() / 10.
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Selectors {
    One(String),
    Many(Vec<String>),
}
fn selectors<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Vec<String>, D::Error> {
    Ok(match Selectors::deserialize(d)? {
        Selectors::One(s) => vec![s],
        Selectors::Many(v) => v,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Leg {
    pub from: Input,
    pub to: Input,
    #[serde(default)]
    pub via: Vec<Input>,
    pub mode: Option<String>,
    pub line: Option<String>,
    pub relation_id: Option<i64>,
    #[serde(default, deserialize_with = "selectors")]
    pub prefer_line: Vec<String>,
    #[serde(default, deserialize_with = "selectors")]
    pub avoid_line: Vec<String>,
    #[serde(default)]
    pub prefer_highspeed: bool,
    #[serde(default)]
    pub avoid_service: bool,
}

struct Policy {
    mode: Option<String>,
    allowed: Option<HashSet<i64>>,
    preferred: HashSet<i64>,
    excluded: HashSet<i64>,
    prefer_highspeed: bool,
    avoid_service: bool,
}
impl Policy {
    fn new(db: &Connection, l: &Leg) -> Result<Self> {
        ensure!(
            matches!(
                l.mode.as_deref(),
                None | Some("rail" | "subway" | "light_rail" | "monorail")
            ),
            "invalid mode"
        );
        ensure!(
            l.line.is_none() || l.relation_id.is_none(),
            "line conflicts with relation_id"
        );
        ensure!(l.relation_id.is_none_or(|n| n > 0), "invalid relation_id");
        let line = l
            .line
            .clone()
            .or_else(|| l.relation_id.map(|id| format!("r{id}")));
        let union = |selectors: &[String]| -> Result<HashSet<i64>> {
            ensure!(selectors.len() <= 20, "at most 20 selectors");
            let mut set = HashSet::new();
            for q in selectors {
                set.extend(store::select_line(db, q)?)
            }
            Ok(set)
        };
        let allowed = line
            .as_deref()
            .map(|q| store::select_line(db, q))
            .transpose()?;
        let preferred = union(&l.prefer_line)?;
        let excluded = union(&l.avoid_line)?;
        ensure!(
            preferred.is_empty() || !preferred.is_subset(&excluded),
            "all preferred tracks excluded"
        );
        Ok(Self {
            mode: l.mode.clone(),
            allowed,
            preferred,
            excluded,
            prefer_highspeed: l.prefer_highspeed,
            avoid_service: l.avoid_service,
        })
    }
    fn accepts(&self, id: i64, mode: &str, service: Option<&str>) -> bool {
        self.mode.as_deref().is_none_or(|m| m == mode)
            && !self.excluded.contains(&id)
            && self.allowed.as_ref().is_none_or(|s| s.contains(&id))
            && !(self.avoid_service && service.is_some())
            && !matches!(service, Some("yard" | "siding" | "spur" | "crossover"))
    }
    fn weight(&self, id: i64, highspeed: bool) -> f64 {
        let mut w = 1.;
        if !self.preferred.is_empty() && !self.preferred.contains(&id) {
            w += 0.25
        }
        if self.prefer_highspeed && !highspeed {
            w += 0.2
        }
        w
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Vertex {
    Node(i64),
    Split(i64, u64),
}
#[derive(Clone, Copy, Debug)]
struct Candidate {
    v: Vertex,
    p: Point,
    offset: f64,
    way: i64,
}
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Span {
    pub way_id: i64,
    pub span: [f64; 2],
}
#[derive(Clone, Copy)]
struct Edge {
    to: Vertex,
    point: Point,
    section: Span,
    meters: f64,
    weight: f64,
}

struct Graph<'a> {
    db: &'a Connection,
    policy: Policy,
    // Only the few ways with projections need a request-specific replacement.
    cuts: HashMap<i64, Vec<f64>>,
    overlay: HashMap<Vertex, Vec<Edge>>,
    // The reference engine attaches all edges of a way on its first expansion.
    // Preserve that order for equal-cost parallel edges without loading entire ways.
    first_seen: HashMap<i64, usize>,
}
impl Graph<'_> {
    fn candidates(&mut self, stops: &[Station]) -> Result<Vec<Vec<Candidate>>> {
        let mut all = vec![];
        let mut names = vec![];
        let mut choices = vec![];
        for s in stops {
            let radius = if s.id.is_none() { 100. } else { 500. };
            let mut hits = store::nearby(
                self.db,
                s.point,
                radius,
                self.policy.mode.as_deref(),
                self.policy.avoid_service,
            )?;
            hits.retain(|h| self.policy.accepts(h.way_id, &h.mode, h.service.as_deref()));
            let Some(first) = hits.first() else {
                return Err(problem(
                    "no_track",
                    &s.name,
                    json!({"point":s.point,"radius_m":radius}),
                ));
            };
            let best = first.offset_m;
            self.policy.mode.get_or_insert_with(|| first.mode.clone());
            if best <= 0.01 || s.stop {
                hits.truncate(1);
            }
            hits.retain(|h| {
                h.offset_m <= best + 100. && Some(&h.mode) == self.policy.mode.as_ref()
            });
            let mut initial = HashSet::new();
            let mut options = vec![];
            for h in hits.iter().take_while(|h| h.offset_m <= best + 25.) {
                self.anchor(h, &mut options)?;
                if let Some(name) = &h.name {
                    initial.insert(name.clone());
                }
                if options.len() == 4 {
                    break;
                }
            }
            names.push(initial);
            choices.push(options);
            all.push(hits);
        }
        // Supplement distant main tracks using the neighbours' initial names only.
        for (i, hits) in all.iter().enumerate() {
            for h in hits {
                if choices[i].len() >= 8 {
                    break;
                }
                if let Some(n) = &h.name
                    && ((i > 0 && names[i - 1].contains(n))
                        || (i + 1 < names.len() && names[i + 1].contains(n)))
                {
                    self.anchor(h, &mut choices[i])?;
                }
            }
        }
        for (&wid, cuts) in &self.cuts {
            let h = all.iter().flatten().find(|h| h.way_id == wid).unwrap();
            let shape = store::shape(self.db, wid)?;
            let mut points: Vec<_> = shape
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.1)
                .map(|(i, _)| i as f64)
                .collect();
            points.extend(cuts);
            points.sort_by(f64::total_cmp);
            points.dedup();
            let vertex = |pos: f64| {
                if pos.fract() == 0. {
                    Vertex::Node(shape.nodes[pos as usize].0)
                } else {
                    Vertex::Split(wid, pos.to_bits())
                }
            };
            let mut add = |a: f64, b: f64, meters: f64| {
                self.overlay.entry(vertex(a)).or_default().push(Edge {
                    to: vertex(b),
                    point: geo::at(&shape.points, b),
                    section: Span {
                        way_id: wid,
                        span: [a, b],
                    },
                    meters,
                    weight: self
                        .policy
                        .weight(wid, h.highspeed.as_deref() == Some("yes")),
                });
            };
            for pair in points.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                let meters = geo::length(&geo::slice(&shape.points, a, b));
                if h.oneway.as_deref() != Some("-1") {
                    add(a, b, meters);
                }
                if !matches!(h.oneway.as_deref(), Some("yes" | "true" | "1")) {
                    add(b, a, meters);
                }
            }
        }
        Ok(choices)
    }
    fn anchor(&mut self, h: &Nearby, choices: &mut Vec<Candidate>) -> Result<()> {
        let mut pos = h.pos;
        let v = if (pos - pos.round()).abs() < 1e-9 {
            pos = pos.round();
            let (node, junction) = store::shape(self.db, h.way_id)?.nodes[pos as usize];
            if !junction {
                self.cuts.entry(h.way_id).or_default().push(pos);
            }
            Vertex::Node(node)
        } else {
            self.cuts.entry(h.way_id).or_default().push(pos);
            Vertex::Split(h.way_id, pos.to_bits())
        };
        if !choices.iter().any(|c| c.v == v) {
            choices.push(Candidate {
                v,
                p: h.snapped_point,
                offset: h.offset_m,
                way: h.way_id,
            });
        }
        Ok(())
    }

    fn outgoing(
        &mut self,
        stmt: &mut rusqlite::Statement<'_>,
        v: Vertex,
        edges: &mut Vec<Edge>,
    ) -> Result<()> {
        edges.clear();
        if let Some(extra) = self.overlay.get(&v) {
            edges.extend_from_slice(extra)
        }
        if let Vertex::Node(id) = v {
            let mut rows = stmt.query([id])?;
            while let Some(row) = rows.next()? {
                let wid = row.get(0)?;
                let mode = row.get_ref(7)?.as_str()?;
                let service = row.get_ref(8)?.as_str_or_null()?;
                if self.cuts.contains_key(&wid) || !self.policy.accepts(wid, mode, service) {
                    continue;
                }
                edges.push(Edge {
                    to: Vertex::Node(row.get(3)?),
                    point: geo::degrees([row.get(5)?, row.get(6)?]),
                    section: Span {
                        way_id: wid,
                        span: [row.get(1)?, row.get(2)?],
                    },
                    meters: row.get(4)?,
                    weight: self
                        .policy
                        .weight(wid, row.get::<_, Option<bool>>(9)?.unwrap_or(false)),
                });
            }
        }
        edges.sort_by(|a, b| {
            let rank = |e: &Edge| {
                (
                    *self
                        .first_seen
                        .get(&e.section.way_id)
                        .unwrap_or(&usize::MAX),
                    e.section.way_id,
                )
            };
            rank(a)
                .cmp(&rank(b))
                .then(a.section.span[1].total_cmp(&b.section.span[1]))
        });
        for e in edges {
            let rank = self.first_seen.len();
            self.first_seen.entry(e.section.way_id).or_insert(rank);
        }
        Ok(())
    }
}

// A label stores both cost and physical distance. A cheaper but longer prefix
// cannot dominate a shorter one while the detour limit is active.
#[derive(Clone, Copy)]
struct State {
    v: Vertex,
    point: Point,
    cost: f64,
    meters: f64,
    prev: Option<usize>,
    edge: Option<Span>,
}
struct QueueItem {
    estimate: f64,
    id: usize,
}
impl PartialEq for QueueItem {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}
impl Eq for QueueItem {}
impl Ord for QueueItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .estimate
            .total_cmp(&self.estimate)
            .then(other.id.cmp(&self.id))
    }
}
impl PartialOrd for QueueItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct Segment<'a> {
    arena: &'a mut Vec<State>,
    queue: BinaryHeap<QueueItem>,
    labels: HashMap<Vertex, Vec<usize>>,
    point: Point,
    radius: f64,
    limit: f64,
    limited: bool,
}
impl Segment<'_> {
    fn offer(&mut self, s: State) {
        let labels = self.labels.entry(s.v).or_default();
        let bounded = self.limit.is_finite();
        if labels.iter().any(|&id| {
            let x = self.arena[id];
            x.cost <= s.cost && (!bounded || x.meters <= s.meters)
        }) {
            return;
        }
        let remaining = geo::distance(s.point, self.point);
        if s.meters + (remaining - self.radius).max(0.) > self.limit {
            self.limited = true;
            return;
        }
        labels.retain(|&id| {
            let x = self.arena[id];
            x.cost < s.cost || (bounded && x.meters < s.meters)
        });
        let id = self.arena.len();
        self.arena.push(s);
        labels.push(id);
        self.queue.push(QueueItem {
            id,
            estimate: s.cost + remaining,
        });
    }
    fn run(
        &mut self,
        g: &mut Graph,
        targets: &[Candidate],
        last: bool,
        visited: &mut usize,
        stage: usize,
    ) -> Result<Vec<State>> {
        let mut arrived = vec![];
        let mut best = f64::INFINITY;
        let mut edges = vec![];
        let mut outgoing=g.db.prepare_cached(
            "SELECT way_id,a,b,dst,meters,lat_e7,lon_e7,mode,service,highspeed FROM edges WHERE src=?")?;
        while let Some(q) = self.queue.pop() {
            if last && q.estimate >= best {
                break;
            }
            let s = self.arena[q.id];
            if !self.labels[&s.v].contains(&q.id) {
                continue;
            }
            *visited += 1;
            if *visited > MAX_STATES {
                return Err(problem(
                    "search_limit",
                    "too many states",
                    json!({"segment":stage}),
                ));
            }
            if s.meters > 0.
                && let Some(target) = targets.iter().find(|t| t.v == s.v)
                && !arrived.iter().any(|x: &State| x.v == s.v)
            {
                let cost = s.cost + target.offset * OFFSET_WEIGHT;
                best = best.min(cost);
                arrived.push(State {
                    cost,
                    prev: Some(q.id),
                    meters: 0.,
                    edge: None,
                    ..s
                });
                if arrived.len() == targets.len() {
                    break;
                }
            }
            g.outgoing(&mut outgoing, s.v, &mut edges)?;
            for e in &edges {
                self.offer(State {
                    v: e.to,
                    point: e.point,
                    cost: s.cost + e.weight * e.meters,
                    meters: s.meters + e.meters,
                    edge: Some(e.section),
                    prev: Some(q.id),
                });
            }
        }
        if arrived.is_empty() {
            if self.limited {
                return Err(problem(
                    "detour_limit",
                    "detour limit exceeded",
                    json!({"segment":stage,"limit_m":round(self.limit)}),
                ));
            }
            return Err(problem("no_path", "no connected path", json!({})));
        }
        Ok(arrived)
    }
}

pub struct Route {
    pub spans: Vec<Span>,
    pub stops: Vec<Value>,
    pub title: String,
    pub mode: String,
    pub diagnostics: Value,
}

pub fn route(db: &Connection, l: &Leg, lang: Option<&str>) -> Result<Route> {
    let start = Instant::now();
    ensure!(l.via.len() <= 50, "too many waypoints");
    let stops = std::iter::once(&l.from)
        .chain(&l.via)
        .chain([&l.to])
        .map(|s| store::resolve(db, s, lang))
        .collect::<Result<Vec<_>>>()?;
    let mut graph = Graph {
        db,
        policy: Policy::new(db, l)?,
        cuts: HashMap::new(),
        overlay: HashMap::new(),
        first_seen: HashMap::new(),
    };
    let choices = graph.candidates(&stops)?;
    let ready = Instant::now();
    let mut arena = Vec::new();
    let mut visited = 0;
    let mut starts: Vec<_> = choices[0]
        .iter()
        .map(|c| State {
            v: c.v,
            point: c.p,
            cost: c.offset * OFFSET_WEIGHT,
            meters: 0.,
            prev: None,
            edge: None,
        })
        .collect();
    for i in 1..stops.len() {
        if choices[i - 1][0].v == choices[i][0].v {
            return Err(problem(
                "same_point",
                "adjacent projections coincide",
                json!({}),
            ));
        }
        let point = stops[i].point;
        let d = geo::distance(stops[i - 1].point, point);
        let limit = if graph.policy.allowed.is_some() {
            f64::INFINITY
        } else {
            (d * 3.).max(d + 20000.)
        };
        let radius = choices[i].iter().map(|c| c.offset).fold(0., f64::max);
        let mut seg = Segment {
            arena: &mut arena,
            queue: BinaryHeap::new(),
            labels: HashMap::new(),
            point,
            radius,
            limit,
            limited: false,
        };
        for s in starts {
            seg.offer(s)
        }
        starts = seg.run(
            &mut graph,
            &choices[i],
            i == stops.len() - 1,
            &mut visited,
            i,
        )?;
    }
    let finished = Instant::now();
    let mut state = starts
        .into_iter()
        .min_by(|a, b| a.cost.total_cmp(&b.cost))
        .unwrap();
    let mut spans: Vec<Span> = vec![];
    let mut selected = vec![];
    let mut merge = false;
    loop {
        if let Some(e) = state.edge {
            if merge
                && let Some(last) = spans.last_mut()
                && last.way_id == e.way_id
                && last.span[0] == e.span[1]
                && (last.span[1] - last.span[0]).signum() == (e.span[1] - e.span[0]).signum()
            {
                last.span[0] = e.span[0];
            } else {
                spans.push(e)
            }
            merge = true;
        } else {
            let i = stops.len() - 1 - selected.len();
            let c = choices[i].iter().find(|c| c.v == state.v).unwrap();
            let mut record = json!(stops[i]);
            record["way_id"] = c.way.into();
            record["offset_m"] = round(c.offset).into();
            if stops[i].id.is_none() {
                record["kind"] = "coordinate".into();
                record["snapped_point"] = json!(c.p);
            }
            if c.v != choices[i][0].v {
                record["nearest_way_id"] = choices[i][0].way.into();
            }
            selected.push(record);
            merge = false;
        }
        let Some(prev) = state.prev else { break };
        state = arena[prev];
    }
    spans.reverse();
    selected.reverse();
    let title = stops
        .iter()
        .map(Station::title)
        .collect::<Vec<_>>()
        .join(" → ");
    let diagnostics = json!({"prepare_ms":(ready-start).as_secs_f64()*1000.,"search_ms":(finished-ready).as_secs_f64()*1000.,
        "expanded_states":visited,"expanded_ways":graph.first_seen.len(),
        "candidates":choices.iter().map(|set|set.iter().map(|c|json!({"way_id":c.way,"offset_m":round(c.offset)})).collect::<Vec<_>>()).collect::<Vec<_>>()});
    Ok(Route {
        spans,
        stops: selected,
        title,
        mode: graph.policy.mode.unwrap(),
        diagnostics,
    })
}
