mod relations;
mod search;
mod station;
mod turns;

use crate::{
    geo::{self, Point},
    problem,
    store::{self, Input, Nearby, Station},
};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use search::Outcome;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

// One contiguous run may span several ways, switches and via projections.
// Its base distance is already present in the edge cost.
const SERVICE_ENTRY_M: f64 = 500.;
const SERVICE_FACTOR: f64 = 3.;

fn service_extra(meters: f64, entries: usize) -> f64 {
    SERVICE_ENTRY_M * entries as f64 + (SERVICE_FACTOR - 1.) * meters
}

const MAX_STATES: usize = 500_000;
const MAX_PROBE_STATES: usize = 10_000;
// Fixed score per actual reversal, independent of service entry and distance.
const TURN_COST_M: f64 = 10_000.;
const BACKTRACK_LIMIT_M: f64 = 5_000.;
const INITIAL_CANDIDATES: usize = 8;
const NEAR_TRACK_M: f64 = 25.;
const ENDPOINT_RADIUS_M: f64 = 100.;
const RETRY_CANDIDATES: usize = 16;
const OFFSET_WEIGHT: f64 = 10.0;
const OUTSIDE_LINE_COST: f64 = 0.25;
const SHARED_LINE_ALLOWANCE_M: f64 = 50.0;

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
    #[serde(default, deserialize_with = "selectors")]
    pub context_before: Vec<String>,
    #[serde(default, deserialize_with = "selectors")]
    pub context_after: Vec<String>,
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

// Keep stops outside the passenger's ride out of mode inference, track
// projections, search, segment numbering and the exported geometry.
#[derive(Serialize)]
struct LineContext {
    before: Vec<Station>,
    after: Vec<Station>,
}

impl LineContext {
    fn resolve(db: &Connection, leg: &Leg, lang: Option<&str>) -> Result<Self> {
        let resolve = |field: &str, names: &[String]| -> Result<Vec<Station>> {
            names
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let station = store::resolve(db, &Input::Text(name.clone()), lang).map_err(
                        |mut err| {
                            if let Some(e) = err.downcast_mut::<crate::QueryError>() {
                                e.0["context_field"] = json!(field);
                                e.0["context_index"] = json!(i + 1);
                            }
                            err
                        },
                    )?;
                    if !station.station {
                        return Err(problem(
                            "invalid_context",
                            "expected a station name or station ID",
                            json!({"context_field":field, "context_index":i+1, "input":name}),
                        ));
                    }
                    Ok(station)
                })
                .collect()
        };
        Ok(Self {
            before: resolve("context_before", &leg.context_before)?,
            after: resolve("context_after", &leg.context_after)?,
        })
    }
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
    fn reject(&self, id: i64, mode: &str, service: Option<&str>) -> Option<&'static str> {
        if self.mode.as_deref().is_some_and(|m| m != mode) {
            Some("mode")
        } else if self.excluded.contains(&id) {
            Some("avoid_line")
        } else if self.avoid_service && service.is_some() {
            Some("service")
        } else if self.allowed.as_ref().is_some_and(|s| !s.contains(&id)) {
            Some("line")
        } else {
            None
        }
    }
    fn weight(&self, id: i64, highspeed: bool) -> f64 {
        let mut w = 1.;
        if !self.preferred.is_empty() && !self.preferred.contains(&id) {
            w += OUTSIDE_LINE_COST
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
    penalty: f64,
    way: i64,
}

impl Candidate {
    // An offset allowance changes only the score. Keep the distance lower
    // bound required by A* and never stack evidence from multiple sources.
    fn allow_gap(&mut self, gap: f64) {
        let adjusted = ((self.offset - gap) * OFFSET_WEIGHT).max(self.offset);
        self.penalty = self.penalty.min(adjusted);
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Span {
    pub way_id: i64,
    pub span: [f64; 2],
}
impl Span {
    // Every segment uses the same cuts, even at fractional projections.
    fn reverses(self, other: Self) -> bool {
        self.way_id == other.way_id && self.span == [other.span[1], other.span[0]]
    }
}

#[derive(Clone, Copy)]
struct Edge {
    to: Vertex,
    point: Point,
    section: Span,
    service: bool,
    meters: f64,
    cost: f64,
}

impl Edge {
    fn service_penalty(self, already_on_service: bool) -> f64 {
        if self.service {
            service_extra(self.meters, usize::from(!already_on_service))
        } else {
            0.
        }
    }
}

struct Graph<'a> {
    db: &'a Connection,
    shapes: store::Shapes<'a>,
    policy: Policy,
    railway_hints: relations::Hints,
    // Only the few ways with projections need a request-specific replacement.
    cuts: HashMap<i64, Vec<f64>>,
    overlay: HashMap<Vertex, Vec<Edge>>,
    // The reference engine attaches all edges of a way on its first expansion.
    // Preserve that order for equal-cost parallel edges without loading entire ways.
    first_seen: HashMap<i64, usize>,
}

fn line_key(h: &Nearby) -> Option<&str> {
    h.name.as_deref().or(h.reference.as_deref())
}

// Keep explicit stop positions and exact coordinates pinned. A station
// marker on a service track must not hide the other station tracks.
struct Tracks {
    hits: Vec<Nearby>,
    rejected: Vec<Value>,
    radius: f64,
}

impl Tracks {
    fn nearby(
        db: &Connection,
        shapes: &store::Shapes<'_>,
        s: &Station,
        policy: &mut Policy,
        diagnostics: bool,
    ) -> Result<Self> {
        let radius = if s.id.is_none() { 100. } else { 500. };
        let mut hits = store::nearby_where(
            db,
            s.point,
            radius,
            |way, mode, service| {
                use store::TrackFilter::*;
                match policy.reject(way, mode, service) {
                    Some(_) if !diagnostics => Skip,
                    // Until the mode is inferred, the rejection reason can
                    // change when tracks are sorted by their true distance.
                    Some(reason) if policy.mode.is_some() => Example(reason),
                    _ => Keep,
                }
            },
            |way| shapes.get(way),
        )?;
        let mut rejected = vec![];
        let mut examples = HashSet::new();
        let mut pinned = false;
        hits.retain(|h| {
            let reason = policy
                .reject(h.way_id, &h.mode, h.service.as_deref())
                .or_else(|| pinned.then_some("pinned"));
            if let Some(reason) = reason {
                if diagnostics
                    && rejected.len() < 8
                    && examples.insert((reason, line_key(h).map(str::to_owned)))
                {
                    rejected.push(json!({
                        "way_id": h.way_id, "name": line_key(h), "offset_m": round(h.offset_m),
                        "mode": h.mode, "service": h.service, "reason": reason,
                    }));
                }
                return false;
            }
            policy.mode.get_or_insert_with(|| h.mode.clone());
            pinned = s.stop || (h.offset_m <= 0.01 && (!s.station || h.service.is_none()));
            true
        });
        Ok(Self {
            hits,
            rejected,
            radius,
        })
    }

    fn within(&self, extra_m: f64) -> impl Iterator<Item = &Nearby> {
        let limit = self.hits.first().map_or(0., |h| h.offset_m + extra_m);
        self.hits.iter().take_while(move |h| h.offset_m <= limit)
    }

    fn selection(&self, station: &Station, choices: &[Candidate]) -> Value {
        let skipped = self
            .hits
            .iter()
            .filter(|h| !choices.iter().any(|c| c.way == h.way_id))
            .take(8)
            .map(|h| {
                json!({
                    "way_id": h.way_id, "name": line_key(h),
                    "offset_m": round(h.offset_m), "reason": "shortlist",
                })
            });
        json!({
            "name": station.name, "radius_m": self.radius, "eligible": self.hits.len(),
            "rejected": self.rejected.iter().cloned().chain(skipped).collect::<Vec<_>>(),
        })
    }
}

impl Graph<'_> {
    fn candidates(&mut self, stops: &[Station], pools: &[Tracks]) -> Result<Vec<Vec<Candidate>>> {
        // Compare neighbours before truncating either end. Otherwise a shared
        // main line can disappear from both stations' shortlists.
        let names: Vec<HashSet<_>> = pools
            .iter()
            .map(|pool| pool.within(100.).filter_map(line_key).collect())
            .collect();
        let mut choices = Vec::with_capacity(pools.len());
        for (i, pool) in pools.iter().enumerate() {
            let mut options = vec![];
            for h in pool.within(NEAR_TRACK_M) {
                self.anchor(h, &mut options)?;
                if options.len() == 4 {
                    break;
                }
            }
            let shared = |h: &Nearby| {
                line_key(h).is_some_and(|n| {
                    (i > 0 && names[i - 1].contains(n))
                        || (i + 1 < names.len() && names[i + 1].contains(n))
                })
            };
            // Near explicit members first, then lines in common with
            // neighbours, before broad high speed preferences or far matches.
            let preferred = |h: &Nearby| self.policy.preferred.contains(&h.way_id);
            let ordered = pool
                .within(100.)
                .filter(|h| preferred(h))
                .chain(pool.within(100.).filter(|h| shared(h)))
                .chain(pool.hits.iter().filter(|h| preferred(h)))
                .chain(pool.within(100.).filter(|h| {
                    self.policy.prefer_highspeed && h.highspeed.as_deref() == Some("yes")
                }));
            let ordered: Vec<_> = if stops[i].station {
                ordered.collect()
            } else {
                // Coordinates retain the narrower, distance-first shortlist.
                let mut explicit = pool.hits.iter().filter(|h| preferred(h)).peekable();
                let limit = explicit.peek().map_or(0., |h| h.offset_m + 100.);
                explicit
                    .take_while(|h| h.offset_m <= limit)
                    .chain(pool.within(100.).filter(|h| {
                        shared(h)
                            || (self.policy.prefer_highspeed
                                && h.highspeed.as_deref() == Some("yes"))
                    }))
                    .collect()
            };
            for h in ordered {
                if options.len() >= INITIAL_CANDIDATES {
                    break;
                }
                self.anchor(h, &mut options)?;
            }
            // A parallel track with the same line label may be the only
            // through track in the requested direction. Retain a second
            // projection per shortlisted line even if neighbours use other lines.
            if stops[i].station && options.len() < INITIAL_CANDIDATES {
                let mut counts = HashMap::<_, usize>::new();
                for h in pool.within(100.) {
                    if options.iter().any(|c| c.way == h.way_id)
                        && let Some(key) = line_key(h)
                    {
                        *counts.entry(key).or_default() += 1;
                    }
                }
                for h in pool.within(100.) {
                    if options.len() >= INITIAL_CANDIDATES {
                        break;
                    }
                    if let Some(count) = line_key(h).and_then(|key| counts.get_mut(key))
                        && *count == 1
                    {
                        let prev = options.len();
                        self.anchor(h, &mut options)?;
                        *count += options.len() - prev;
                    }
                }
            }
            // Add all eligible station tracks up to 100 m, with no
            // extra snapping freedom for coordinate inputs.
            if stops[i].station && (i == 0 || i + 1 == pools.len()) {
                for h in pool
                    .hits
                    .iter()
                    .take_while(|h| h.offset_m <= ENDPOINT_RADIUS_M)
                {
                    self.anchor(h, &mut options)?;
                }
            }
            // Station markers can sit nearer an unrelated platform. Allow
            // up to 50 m of that extra gap on a shared line, keeping relative
            // offsets between parallel tracks and the actual distance intact.
            if stops[i].station
                && self.policy.preferred.is_empty()
                && let Some(first) = pool.within(100.).find(|h| shared(h))
            {
                let gap = (first.offset_m - pool.hits[0].offset_m).min(SHARED_LINE_ALLOWANCE_M);
                for h in pool.within(100.).filter(|h| shared(h)) {
                    if let Some(c) = options.iter_mut().find(|c| c.way == h.way_id) {
                        c.allow_gap(gap);
                    }
                }
            }
            choices.push(options);
        }
        Ok(choices)
    }

    fn expand(&mut self, pools: &[Tracks], choices: &mut [Vec<Candidate>]) -> Result<bool> {
        let mut changed = false;
        for (pool, set) in pools.iter().zip(choices) {
            let initial = set.len();
            // A busy station can already have more than 16 nearby tracks.
            let limit = RETRY_CANDIDATES.max(initial + RETRY_CANDIDATES - INITIAL_CANDIDATES);
            // Give each line a representative before taking parallel tracks.
            let mut lines: HashSet<_> = pool
                .hits
                .iter()
                .filter(|h| set.iter().any(|c| c.way == h.way_id))
                .filter_map(line_key)
                .collect();
            for h in pool
                .hits
                .iter()
                .filter(|h| line_key(h).is_some_and(|n| lines.insert(n)))
                .chain(&pool.hits)
            {
                if set.len() >= limit {
                    break;
                }
                self.anchor(h, set)?;
            }
            changed |= set.len() != initial;
        }
        Ok(changed)
    }

    fn connect(&mut self, pools: &[Tracks]) -> Result<()> {
        // An added projection may split a previous edge. Rebuild the overlay
        // so an old shortcut cannot bypass the new via point.
        self.overlay.clear();
        self.first_seen.clear();
        for (&wid, cuts) in &self.cuts {
            let h = pools
                .iter()
                .flat_map(|p| &p.hits)
                .find(|h| h.way_id == wid)
                .unwrap();
            let shape = self.shapes.get(wid)?;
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
                    service: h.service.is_some(),
                    section: Span {
                        way_id: wid,
                        span: [a, b],
                    },
                    meters,
                    cost: meters
                        * self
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
        Ok(())
    }
    // An existing junction needs no cut. A projection inside an edge
    // must still split it, even when a different way uses the same node.
    fn projection(&self, h: &Nearby) -> Result<(Vertex, Option<f64>)> {
        let rounded = h.pos.round();
        if (h.pos - rounded).abs() < 1e-9 {
            let (node, junction) = self.shapes.get(h.way_id)?.nodes[rounded as usize];
            Ok((Vertex::Node(node), (!junction).then_some(rounded)))
        } else {
            Ok((Vertex::Split(h.way_id, h.pos.to_bits()), Some(h.pos)))
        }
    }

    fn anchor(&mut self, h: &Nearby, choices: &mut Vec<Candidate>) -> Result<()> {
        if choices.iter().any(|c| c.way == h.way_id) {
            return Ok(());
        }
        let (v, cut) = self.projection(h)?;
        if let Some(pos) = cut {
            self.cuts.entry(h.way_id).or_default().push(pos);
        }
        if !choices.iter().any(|c| c.v == v) {
            choices.push(Candidate {
                v,
                p: h.snapped_point,
                offset: h.offset_m,
                penalty: h.offset_m * OFFSET_WEIGHT,
                way: h.way_id,
            });
        }
        Ok(())
    }

    fn outgoing(
        &self,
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
                if self.cuts.contains_key(&wid) || self.policy.reject(wid, mode, service).is_some()
                {
                    continue;
                }
                let meters: f64 = row.get(4)?;
                let highspeed = row.get::<_, Option<bool>>(9)?.unwrap_or(false);
                edges.push(Edge {
                    cost: meters * self.policy.weight(wid, highspeed),
                    service: service.is_some(),
                    to: Vertex::Node(row.get(3)?),
                    point: geo::degrees([row.get(5)?, row.get(6)?]),
                    section: Span {
                        way_id: wid,
                        span: [row.get(1)?, row.get(2)?],
                    },
                    meters,
                });
            }
        }
        Ok(())
    }

    // Only the scored search determines tie order. A reachability check
    // may read an edge before the scored search ever visits its junction.
    fn rank_edges(&mut self, edges: &mut [Edge]) {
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
    // A stop resets the turn constraint, not the service-track run.
    on_service: bool,
}

#[derive(Serialize)]
struct ReversalRetry {
    reason: &'static str,
    first_turns: Option<usize>,
    first_attempts: usize,
    first_expanded_states: usize,
}

#[derive(Default)]
struct SearchStats {
    reversal_retry: Option<ReversalRetry>,
    attempts: usize,
    visited: usize,
    by_segment: Vec<usize>,
    deferred: usize,
    reachability_states: usize,
    unreachable_targets: Vec<Value>,
    junctions: usize,
    recommended: usize,
    pruned: usize,
    backtrack_pruned: usize,
    backtrack_probe_states: usize,
    retry_segment: Option<usize>,
    previous_ways: usize,
    prior_backtrack_m: Option<f64>,
    local_recovery: Option<Value>,
}

impl SearchStats {
    fn pass_number(&self) -> usize {
        1 + usize::from(self.reversal_retry.is_some())
    }

    fn turn_cost(&self) -> f64 {
        if self.reversal_retry.is_some() {
            TURN_COST_M
        } else {
            0.
        }
    }

    // Reset only the candidate retry for the new pass. All expansion
    // counters (including the probe budgets) belong to the entire leg.
    fn restart(&mut self, first_turns: Option<usize>) {
        self.reversal_retry = Some(ReversalRetry {
            reason: if first_turns.is_some() {
                "turn"
            } else {
                "failure"
            },
            first_turns,
            first_attempts: self.attempts,
            first_expanded_states: self.visited,
        });
        self.attempts = 0;
        self.retry_segment = None;
        self.prior_backtrack_m = None;
        self.local_recovery = None;
    }

    // Both a disconnected shortlist and an excessive reversal get at most
    // one candidate expansion per pass.
    fn retry(
        &mut self,
        graph: &mut Graph,
        pools: &[Tracks],
        choices: &mut [Vec<Candidate>],
        segment: usize,
        backtrack_m: Option<f64>,
    ) -> Result<bool> {
        if self.attempts != 1 || !graph.expand(pools, choices)? {
            return Ok(false);
        }
        self.retry_segment = Some(segment);
        self.previous_ways += graph.first_seen.len();
        self.prior_backtrack_m = backtrack_m.map(round);
        Ok(true)
    }
}

// Trace only the winning path, before coalescing spans. Each turn splits two
// runs of directed edges. A through stop does not interrupt a run, but the
// next turn must end it, even on a repeated shuttle over the same track.
fn check_backtrack(
    arena: &[State],
    mut state: State,
    stop_count: usize,
) -> Result<usize, (usize, f64)> {
    if stop_count < 3 {
        return Ok(0);
    }
    let mut path = Vec::new();
    let mut turns = Vec::new();
    let mut stop = stop_count;
    while let Some(prev) = state.prev {
        let parent = arena[prev];
        if let Some(edge) = state.edge {
            path.push((edge, state.meters - parent.meters));
        } else {
            stop -= 1;
            if let (Some((departure, _)), Some(arrival)) = (path.last(), parent.edge)
                && arrival.reverses(*departure)
            {
                turns.push((stop, path.len()));
            }
        }
        state = parent;
    }

    // In this reversed path, departures are before the pivot, arrivals after.
    // Count the shared distance once, starting right at the turnaround.
    let mut start = 0;
    let mut longest = None;
    for (i, &(via, pivot)) in turns.iter().enumerate() {
        let end = turns.get(i + 1).map_or(path.len(), |t| t.1);
        let meters: f64 = path[start..pivot]
            .iter()
            .rev()
            .zip(&path[pivot..end])
            .take_while(|((out, _), (into, _))| out.reverses(*into))
            .map(|((_, meters), _)| meters)
            .sum();
        if meters > BACKTRACK_LIMIT_M && longest.is_none_or(|(_, m)| meters > m) {
            longest = Some((via, meters));
        }
        start = pivot;
    }
    longest.map_or(Ok(turns.len()), Err)
}

fn search_pass(
    graph: &mut Graph,
    stops: &[Station],
    pools: &[Tracks],
    choices: &mut [Vec<Candidate>],
    stats: &mut SearchStats,
) -> Result<Outcome> {
    loop {
        stats.attempts += 1;
        // The projection overlay is complete. Release the local geometry
        // before allocating the A* arena, including on a full retry.
        graph.shapes.clear();
        let outcome = search::attempt(graph, stops, choices, stats)?;
        let (segment, backtrack) = match &outcome {
            Outcome::Found(..) => return Ok(outcome),
            Outcome::Excessive(via, meters) => (via + 1, Some(*meters)),
            Outcome::Blocked(failure) => {
                if stats.attempts == 1
                    && let Some(route) = failure.rejoin(graph, stops, pools, choices, stats)?
                {
                    return Ok(route);
                }
                (failure.segment, None)
            }
        };
        if !stats.retry(graph, pools, choices, segment, backtrack)? {
            return Ok(outcome);
        }
        graph.connect(pools)?;
    }
}

fn search(
    graph: &mut Graph,
    stops: &[Station],
    pools: &[Tracks],
    choices: &mut [Vec<Candidate>],
    stats: &mut SearchStats,
) -> Result<(Vec<State>, State, usize)> {
    if let Some(i) = choices.iter().position(Vec::is_empty) {
        return Err(problem(
            "no_track",
            &stops[i].name,
            json!({"stop_index":i+1, "point":stops[i].point,"radius_m":pools[i].radius}),
        ));
    }
    graph.connect(pools)?;
    // A free turn can only make a route with a reversal cheaper. Accept a
    // through route immediately. Otherwise start over with the original
    // projections, including after a local repair or a wider shortlist.
    let initial_choices = choices.to_vec();
    let initial_cuts = graph.cuts.clone();
    let first_turns = match search_pass(graph, stops, pools, choices, stats)? {
        Outcome::Found(arena, state, 0) => return Ok((arena, state, 0)),
        Outcome::Found(_, _, turns) => Some(turns),
        Outcome::Excessive(..) | Outcome::Blocked(_) => None,
    };
    stats.restart(first_turns);
    stats.previous_ways += graph.first_seen.len();
    choices.clone_from_slice(&initial_choices);
    if graph.cuts == initial_cuts {
        graph.first_seen.clear();
    } else {
        graph.cuts = initial_cuts;
        graph.connect(pools)?;
    }
    // Only the last failure needs a detour witness. Invalid inputs, I/O
    // errors and an exhausted search budget propagate directly via `?`.
    match search_pass(graph, stops, pools, choices, stats)? {
        Outcome::Found(arena, state, turns) => Ok((arena, state, turns)),
        Outcome::Blocked(failure) => Err(failure.explain(graph, stats)?),
        Outcome::Excessive(via, meters) => Err(problem(
            "backtrack_limit",
            "continuous backtrack at a via exceeds the distance limit",
            json!({"at":stops[via].name,"stop_index":via+1,"segment":via+1,
                "backtrack_m":round(meters),"limit_m":BACKTRACK_LIMIT_M}),
        )),
    }
}

pub struct Route {
    pub spans: Vec<Span>,
    /// Exclusive span boundary at each arrival, in travel order.
    pub segment_ends: Vec<usize>,
    pub stops: Vec<Value>,
    pub title: String,
    pub mode: String,
    pub diagnostics: Value,
}

pub fn route(db: &Connection, l: &Leg, lang: Option<&str>) -> Result<Route> {
    route_with_diagnostics(db, l, lang, true)
}

pub(crate) fn route_with_diagnostics(
    db: &Connection,
    l: &Leg,
    lang: Option<&str>,
    diagnostics: bool,
) -> Result<Route> {
    let start = Instant::now();
    ensure!(l.via.len() <= 50, "too many waypoints");
    let stops = std::iter::once(&l.from)
        .chain(&l.via)
        .chain([&l.to])
        .map(|s| store::resolve(db, s, lang))
        .collect::<Result<Vec<_>>>()?;
    let context = LineContext::resolve(db, l, lang)?;
    let mut graph = Graph {
        db,
        shapes: store::Shapes::new(db),
        policy: Policy::new(db, l)?,
        railway_hints: relations::Hints::default(),
        cuts: HashMap::new(),
        overlay: HashMap::new(),
        first_seen: HashMap::new(),
    };
    let pools = stops
        .iter()
        .map(|s| Tracks::nearby(db, &graph.shapes, s, &mut graph.policy, diagnostics))
        .collect::<Result<Vec<_>>>()?;
    let mut choices = graph.candidates(&stops, &pools)?;
    let shared_railways = graph.prefer_shared_railways(&stops, &pools, &mut choices, &context)?;
    let mut preparation = station::Preparation::default();
    let station_links =
        graph.station_links(&stops, &pools, &mut choices, diagnostics, &mut preparation)?;
    (preparation.shape_reads, preparation.shape_hits) = graph.shapes.stats();
    let ready = Instant::now();
    let mut stats = SearchStats {
        by_segment: vec![0; stops.len() - 1],
        ..SearchStats::default()
    };
    let result = search(&mut graph, &stops, &pools, &mut choices, &mut stats);
    let mut diagnostics = if diagnostics {
        let search_ms = ready.elapsed().as_secs_f64() * 1000.;
        let candidates: Vec<Vec<_>> = pools
            .iter()
            .zip(&choices)
            .map(|(p, set)| {
                set.iter()
                    .map(|c| {
                        let h = p.hits.iter().find(|h| h.way_id == c.way).unwrap();
                        json!({"way_id":c.way,"offset_m":round(c.offset),"name":line_key(h),"service":h.service})
                    })
                    .collect()
            })
            .collect();
        let selection: Vec<_> = pools
            .iter()
            .zip(&stops)
            .zip(&choices)
            .map(|((pool, stop), set)| pool.selection(stop, set))
            .collect();
        json!({
            "mode": graph.policy.mode, "shared_railways": shared_railways,
            "preparation": preparation, "prepare_ms": (ready - start).as_secs_f64() * 1000., "search_ms": search_ms,
            "expanded_states": stats.visited, "expanded_by_segment": stats.by_segment,
            "reachability_states": stats.reachability_states,
            "unreachable_targets": stats.unreachable_targets,
            "deferred_states": stats.deferred, "junctions":stats.junctions,
            "recommended":stats.recommended, "station_links":station_links,
            "expanded_ways": stats.previous_ways + graph.first_seen.len(),
            "reversal_retry": stats.reversal_retry,
            "attempts": stats.attempts, "retry_segment": stats.retry_segment,
            "local_recovery":stats.local_recovery,
            "prior_backtrack_m": stats.prior_backtrack_m,
            "backtrack_pruned":stats.backtrack_pruned,
            "backtrack_probe_states":stats.backtrack_probe_states,
            "distance_pruned": stats.pruned, "candidates": candidates, "selection": selection,
        })
    } else {
        Value::Null
    };
    if !diagnostics.is_null() && (!context.before.is_empty() || !context.after.is_empty()) {
        diagnostics["context"] = json!(context);
    }
    let (arena, mut state, turns) = match result {
        Ok(path) => path,
        Err(mut err) => {
            if !diagnostics.is_null()
                && let Some(e) = err.downcast_mut::<crate::QueryError>()
            {
                e.0["diagnostics"] = diagnostics;
            }
            return Err(err);
        }
    };
    let mut spans: Vec<Span> = vec![];
    let mut selected = vec![];
    let mut segment_ends = Vec::with_capacity(stops.len() - 1);
    let mut merge = false;
    let (mut service_meters, mut entries) = (0., 0);
    loop {
        if let Some(e) = state.edge {
            if state.on_service {
                let prev = arena[state.prev.expect("traversed edge has a predecessor")];
                service_meters += state.meters - prev.meters;
                entries += usize::from(!prev.on_service);
            }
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
            if let Some(service) = pools[i]
                .hits
                .iter()
                .find(|h| h.way_id == c.way)
                .and_then(|h| h.service.as_deref())
            {
                record["service"] = service.into();
            }
            if stops[i].id.is_none() {
                record["kind"] = "coordinate".into();
                record["snapped_point"] = json!(c.p);
            }
            if c.v != choices[i][0].v {
                record["nearest_way_id"] = choices[i][0].way.into();
            }
            if i > 0 {
                segment_ends.push(spans.len());
            }
            selected.push(record);
            merge = false;
        }
        let Some(prev) = state.prev else { break };
        state = arena[prev];
    }
    if !diagnostics.is_null() {
        diagnostics["reversal_cost"] = json!({
            "turns":turns, "extra_cost_m":turns as f64 * stats.turn_cost(),
        });
        diagnostics["service_cost"] = json!({
            "entries":entries, "distance_m":round(service_meters),
            "extra_cost_m":round(service_extra(service_meters, entries)),
        });
    }
    spans.reverse();
    selected.reverse();
    segment_ends.reverse();
    for end in &mut segment_ends {
        *end = spans.len() - *end;
    }
    let title = stops
        .iter()
        .map(Station::title)
        .collect::<Vec<_>>()
        .join(" → ");
    Ok(Route {
        spans,
        segment_ends,
        stops: selected,
        title,
        mode: graph.policy.mode.unwrap(),
        diagnostics,
    })
}
