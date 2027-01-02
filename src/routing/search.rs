//! A* over (next stop, position, incoming track). Stages share a queue so a
//! viable arrival can continue without proving that every other platform is
//! reachable. Costs include preferences, while detour limits use only metres.
mod recovery;
mod reversal;

use reversal::Retrace;

use super::{
    Candidate, Edge, Graph, MAX_PROBE_STATES, MAX_STATES, Point, SERVICE_ENTRY_M, SearchStats,
    State, Station, Vertex, geo, problem, round,
    turns::{Side, Turns},
};
use anyhow::Result;
use serde_json::json;
use std::{
    cmp::Ordering,
    collections::{BinaryHeap, HashMap, HashSet, hash_map::Entry},
};

// A single metre of score favours the map's unambiguous recommendation
// between otherwise nearly equal routes. Never add it to distance or probes.
const BRANCH_COST_M: f64 = 1.;
// Only pay for a reachability check when a stage is actually replaying
// shorter, more expensive prefixes, not just deferring them in the queue.
const REPLAY_THRESHOLD: usize = 128;

#[derive(Clone, Copy)]
struct QueueItem {
    estimate: f64,
    stage: usize,
    id: usize,
    retrace: Option<Retrace>,
}
impl PartialEq for QueueItem {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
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

struct Stage<'a> {
    targets: &'a [Candidate],
    required: usize,
    starts: &'a [Candidate],
    replays: usize,
    point: Point,
    radius: f64,
    limit: f64,
    tail: f64,
    labels: HashMap<(Vertex, Option<Side>, bool), Vec<usize>>,
    arrived: HashSet<Vertex>,
    arrival_until: f64,
    parked: Vec<QueueItem>,
    pruned: usize,
}

impl<'a> Stage<'a> {
    fn new(targets: &'a [Candidate], point: Point, limit: f64, tail: f64) -> Self {
        Self {
            targets,
            required: targets.len(),
            starts: &[],
            replays: 0,
            point,
            limit,
            tail,
            radius: targets.iter().map(|t| t.offset).fold(0., f64::max),
            labels: HashMap::new(),
            arrived: HashSet::new(),
            arrival_until: f64::NEG_INFINITY,
            parked: vec![],
            pruned: 0,
        }
    }

    fn route(stops: &[Station], choices: &'a [Vec<Candidate>], locked: bool) -> Vec<Self> {
        let mut stages = Vec::with_capacity(stops.len() - 1);
        let mut tail = 0.;
        for i in (1..stops.len()).rev() {
            let point = stops[i].point;
            let direct = geo::distance(stops[i - 1].point, point);
            let limit = if locked {
                f64::INFINITY
            } else {
                (direct * 3.).max(direct + 20_000.)
            };
            // h(p) = distance(p, station centre) + tail. At every candidate,
            // h must fit within the stop penalty plus the next stage's h.
            // Subtract the offset already counted by the centre distance.
            tail = choices[i]
                .iter()
                .map(|c| {
                    let onward = stops
                        .get(i + 1)
                        .map_or(0., |next| geo::distance(c.p, next.point) + tail);
                    c.penalty - geo::distance(c.p, point) + onward
                })
                .fold(f64::INFINITY, f64::min);
            let mut stage = Self::new(&choices[i], point, limit, tail);
            stage.starts = &choices[i - 1];
            stages.push(stage);
        }
        stages.reverse();
        stages
    }

    fn complete(&self, estimate: f64) -> bool {
        self.arrived.len() == self.required && estimate >= self.arrival_until
    }

    fn park_if_complete(&mut self, item: QueueItem, last: bool) -> bool {
        if !self.complete(item.estimate) {
            return false;
        }
        if !last {
            self.parked.push(item);
        }
        true
    }

    // Reaching the same via from another side can save the reversal
    // fee and, at a junction, a service entry. Don't discard these arrivals
    // when the first one reaches the last remaining projection.
    fn arrive(&mut self, s: State, estimate: f64, last: bool, turn_cost: f64) -> bool {
        let first = self.arrived.insert(s.v);
        if first && !last {
            let entry = if !s.on_service && matches!(s.v, Vertex::Node(_)) {
                SERVICE_ENTRY_M
            } else {
                0.
            };
            self.arrival_until = self.arrival_until.max(estimate + turn_cost + entry);
        }
        first || !last
    }

    fn deferred_bound(&self, s: State, labels: &[usize], arena: &[State]) -> f64 {
        // Same position and approach => identical continuations. A more
        // expensive but shorter prefix can win only if EVERY cheaper one
        // would exceed this segment's limit. Delay it until that much onward
        // travel could matter. Never drop it just because its cost is higher.
        let shortest = labels
            .iter()
            .map(|&id| arena[id])
            .filter(|x| x.cost < s.cost && x.meters > s.meters)
            .map(|x| x.meters)
            .fold(f64::INFINITY, f64::min);
        s.cost + (self.limit - shortest) + self.tail
    }

    // Use every possible start, including vias the scored search has not
    // reached yet. With cost = metres, only the shortest prefix per approach
    // matters for reachability. This never supplies paths or arrival costs.
    fn check_reachability(
        &mut self,
        i: usize,
        stats: &mut SearchStats,
        mut exits: impl FnMut(State, &mut Vec<Edge>) -> Result<()>,
    ) -> Result<()> {
        let budget =
            (MAX_PROBE_STATES - stats.reachability_states).min((MAX_STATES - stats.visited) / 8);
        if self.labels.len() > budget {
            return Ok(());
        }
        let stage = Self::new(self.targets, self.point, self.limit, 0.);
        let mut starts = self.starts.to_vec();
        for c in &mut starts {
            c.penalty = 0.;
        }
        let mut probe = Search::new(vec![stage], &starts);
        let mut reached = self.arrived.clone();
        let mut edges = Vec::new();
        let until = stats.visited + budget;
        while let Some(q) = probe.queue.pop() {
            let s = probe.arena[q.id];
            if !probe.stages[0].labels[&s.approach()].contains(&q.id) {
                continue;
            }
            if stats.visited >= until {
                return Ok(()); // Incomplete proof. Keep all pending targets.
            }
            stats.visited += 1;
            stats.by_segment[i] += 1;
            stats.reachability_states += 1;
            // Count zero-length connections too. The shortest prefix may
            // be zero even when a positive-length arrival is also possible.
            if self.targets.iter().any(|t| t.v == s.v) {
                reached.insert(s.v);
                if reached.len() == self.targets.len() {
                    return Ok(());
                }
            }
            exits(s, &mut edges)?;
            for e in &edges {
                let meters = s.meters + e.meters;
                probe.offer(
                    0,
                    State {
                        v: e.to,
                        point: e.point,
                        meters,
                        cost: meters,
                        edge: Some(e.section),
                        on_service: e.service,
                        prev: None,
                    },
                );
            }
        }
        self.required = reached.len();
        for t in self.targets.iter().filter(|t| !reached.contains(&t.v)) {
            stats.unreachable_targets.push(json!({
                "pass":stats.pass_number(), "attempt":stats.attempts, "segment":i + 1, "way_id":t.way,
                "offset_m":round(t.offset), "limit_m":round(self.limit)
            }));
        }
        Ok(())
    }
}

// A probe and the main search use exactly the same cuts, policy and turns.
// Delay tie-breaking order until the first normal visit to each junction.
#[derive(Default)]
struct Adjacency {
    connections: HashMap<Vertex, (Vec<Edge>, bool)>,
    turns: Turns,
}

impl Adjacency {
    fn exits(
        &mut self,
        g: &mut Graph,
        stmt: &mut rusqlite::Statement<'_>,
        s: State,
        rank: bool,
        repair: Option<&recovery::Window>,
        exits: &mut Vec<Edge>,
    ) -> Result<()> {
        let (edges, ranked) = match self.connections.entry(s.v) {
            Entry::Occupied(o) => o.into_mut(),
            Entry::Vacant(v) => {
                let mut edges = vec![];
                g.outgoing(stmt, s.v, &mut edges)?;
                v.insert((edges, false))
            }
        };
        if rank && !*ranked {
            g.rank_edges(edges);
            *ranked = true;
        }
        exits.clear();
        for e in edges.iter() {
            if repair.is_some_and(|w| w.kept.contains(&e.to)) {
                continue;
            }
            if !self.turns.blocked(g.db, s, e.section)? {
                exits.push(*e);
            }
        }
        Ok(())
    }
}

enum Purpose {
    Route,
    Detour(usize),
    BacktrackWitness,
}

// At a via or during a reversal the same approach can have different legal
// exits. Resume ordinary dominance as soon as the tracks diverge.
fn use_labels(state: State, retrace: Option<Retrace>) -> bool {
    retrace.is_none() && (state.edge.is_some() || state.prev.is_none())
}

struct Search<'a> {
    stages: Vec<Stage<'a>>,
    arena: Vec<State>,
    queue: BinaryHeap<QueueItem>,
    repair: Option<recovery::Window>,
    rejected: Vec<(usize, State)>,
}

impl<'a> Search<'a> {
    fn new(stages: Vec<Stage<'a>>, starts: &[Candidate]) -> Self {
        let mut search = Self {
            stages,
            arena: vec![],
            queue: BinaryHeap::new(),
            repair: None,
            rejected: vec![],
        };
        for c in starts {
            search.offer(
                0,
                State {
                    v: c.v,
                    point: c.p,
                    cost: c.penalty,
                    meters: 0.,
                    edge: None,
                    on_service: false,
                    prev: None,
                },
            );
        }
        search
    }

    fn offer(&mut self, stage: usize, s: State) {
        self.offer_path(stage, s, None)
    }

    fn offer_path(&mut self, stage: usize, s: State, retrace: Option<Retrace>) {
        let seg = &mut self.stages[stage];
        let labels = use_labels(s, retrace).then(|| seg.labels.entry(s.approach()).or_default());
        let bounded = seg.limit.is_finite();
        if labels.as_ref().is_some_and(|ids| {
            ids.iter().any(|&id| {
                let x = self.arena[id];
                x.cost <= s.cost && (!bounded || x.meters <= s.meters)
            })
        }) {
            return;
        }
        let remaining = geo::distance(s.point, seg.point);
        if s.meters + (remaining - seg.radius).max(0.) > seg.limit {
            seg.pruned += 1;
            return;
        }
        let id = self.arena.len();
        if let Some(labels) = labels {
            labels.retain(|&id| {
                let x = self.arena[id];
                x.cost < s.cost || (bounded && x.meters < s.meters)
            });
            labels.push(id);
        }
        self.arena.push(s);
        self.queue.push(QueueItem {
            estimate: s.cost + remaining + seg.tail,
            stage,
            id,
            retrace,
        });
    }

    // A rejected branch alone proves neither connectivity nor the
    // length of a complete reversal. On failure only, continue from those
    // edges within the diagnostic budget. Never offer a witness as a route.
    fn backtrack_witness(
        &mut self,
        g: &mut Graph,
        stats: &mut SearchStats,
        stops: &[Station],
        choices: &[Vec<Candidate>],
        failed: usize,
    ) -> Result<Option<(usize, f64)>> {
        if !self.rejected.iter().any(|&(i, _)| i == failed) {
            return Ok(None);
        }
        let stages = Stage::route(stops, choices, g.policy.allowed.is_some());
        let mut probe = Search::new(stages, &[]);
        let len = self.arena.len();
        probe.arena = std::mem::take(&mut self.arena);
        for (i, state) in self.rejected.drain(..) {
            if i == failed {
                probe.offer(i, state);
            }
        }
        let before = stats.visited;
        let witness = probe.run(g, stats, Purpose::BacktrackWitness)?;
        stats.backtrack_probe_states += stats.visited - before;
        let turn = witness.and_then(|s| super::check_backtrack(&probe.arena, s, stops.len()).err());
        probe.arena.truncate(len);
        self.arena = probe.arena;
        Ok(turn)
    }

    // The fixed charge bounds the saving on an ordinary turn, but not
    // on a forbidden one. Only reopen inbound stages when the rejected
    // movement actually connects. A disconnected exit cannot benefit.
    fn resume_approaches(&mut self, via: usize, failed: usize) -> bool {
        if via > failed {
            return false;
        }
        for inbound in &mut self.stages[via - 1..failed] {
            inbound.arrival_until = f64::INFINITY;
            self.queue.extend(inbound.parked.drain(..));
        }
        !self.queue.is_empty()
    }

    fn route(&mut self, g: &mut Graph, stats: &mut SearchStats) -> Result<Option<State>> {
        // Keep per-stage counters for detour diagnostics. A resumed
        // search only adds the new exclusions to the leg total.
        let pruned = |stages: &[Stage]| stages.iter().map(|s| s.pruned).sum::<usize>();
        let before = pruned(&self.stages);
        let result = self.run(g, stats, Purpose::Route);
        stats.pruned += pruned(&self.stages) - before;
        result
    }

    fn run(
        &mut self,
        g: &mut Graph,
        stats: &mut SearchStats,
        purpose: Purpose,
    ) -> Result<Option<State>> {
        let probe = match purpose {
            Purpose::Detour(i) => Some(i),
            _ => None,
        };
        let witness = matches!(purpose, Purpose::BacktrackWitness);
        // The saving that justifies exploring other approaches to a via
        // must match the price actually paid when departing that via.
        let turn_cost = stats.turn_cost();
        let probe_end = (stats.visited + MAX_PROBE_STATES).min(MAX_STATES);
        let mut best = f64::INFINITY;
        let mut winner = None;
        // All caches belong to one attempt. A retry can split previously
        // cached edges at newly introduced station projections.
        let mut adjacency = Adjacency::default();
        let mut exits = Vec::new();
        let mut stmt = g.db.prepare_cached(
            "SELECT way_id,a,b,dst,meters,lat_e7,lon_e7,mode,service,highspeed
             FROM edges WHERE src=?",
        )?;
        while !self.queue.is_empty() {
            if (witness || probe.is_some()) && stats.visited >= probe_end {
                break;
            }
            let q = self.queue.pop().unwrap();
            if q.estimate > best + 1e-5 {
                break;
            }
            // The local cap applies to the affected stage only. A
            // successfully rejoined suffix may still be a long journey.
            if let Some(w) = &self.repair
                && q.stage == w.stage
                && stats.by_segment[w.stage] >= w.until
            {
                continue;
            }
            let i = q.stage;
            let s = self.arena[q.id];
            let last = i + 1 == self.stages.len();
            let seg = &mut self.stages[i];
            if seg.park_if_complete(q, last) {
                continue;
            }
            if use_labels(s, q.retrace) {
                let labels = &seg.labels[&s.approach()];
                if !labels.contains(&q.id) {
                    continue;
                }
                if seg.limit.is_finite() && labels.len() > 1 {
                    let bound = seg.deferred_bound(s, labels, &self.arena);
                    if bound > q.estimate + 1e-5 {
                        stats.deferred += 1;
                        self.queue.push(QueueItem {
                            estimate: bound,
                            ..q
                        });
                        continue;
                    }
                    if bound.is_finite()
                        && !last
                        && !witness
                        && self.repair.is_none()
                        && !seg.arrived.is_empty()
                        && seg.arrived.len() < seg.required
                    {
                        seg.replays += 1;
                        if seg.replays == REPLAY_THRESHOLD {
                            seg.check_reachability(i, stats, |state, edges| {
                                adjacency.exits(g, &mut stmt, state, false, None, edges)
                            })?;
                            if seg.park_if_complete(q, last) {
                                continue;
                            }
                        }
                    }
                }
            }
            let segment = probe.unwrap_or(i + 1);
            if stats.visited >= MAX_STATES {
                return Err(problem(
                    "search_limit",
                    "too many states",
                    json!({"segment":segment}),
                ));
            }
            stats.visited += 1;
            stats.by_segment[segment - 1] += 1;
            if s.meters > 0.
                && let Some(t) = seg.targets.iter().find(|t| t.v == s.v)
                && seg.arrive(s, q.estimate, last, turn_cost)
            {
                if probe.is_some() {
                    return Ok(Some(s));
                }
                let complete = seg.complete(q.estimate);
                // Keep the exact same vertex. A via starts a new distance
                // budget. Through stops preserve a running overlap.
                let next = State {
                    cost: s.cost + t.penalty,
                    prev: Some(q.id),
                    meters: 0.,
                    edge: None,
                    ..s
                };
                if last {
                    if next.cost < best {
                        best = next.cost;
                        winner = Some(next);
                    }
                } else {
                    self.offer_path(i + 1, next, q.retrace);
                }
                if complete {
                    continue;
                }
            }
            let repair = self.repair.as_ref().filter(|w| w.stage == i);
            adjacency.exits(g, &mut stmt, s, true, repair, &mut exits)?;
            let recommended = if probe.is_none() && s.edge.is_some() && exits.len() > 1 {
                stats.junctions += 1;
                let choice = adjacency.turns.recommend(g.db, s, &exits)?;
                stats.recommended += usize::from(choice.is_some());
                choice
            } else {
                None
            };
            for (index, e) in exits.iter().enumerate() {
                let branch_cost = if recommended.is_some_and(|r| r != index) {
                    BRANCH_COST_M
                } else {
                    0.
                };
                let (retrace, starts_turn) =
                    Retrace::advance(q.retrace, &self.arena, s, e.section, e.meters);
                let next = State {
                    v: e.to,
                    point: e.point,
                    cost: s.cost
                        + if probe.is_some() {
                            e.meters
                        } else {
                            e.cost
                                + e.service_penalty(s.on_service)
                                + if starts_turn { turn_cost } else { 0. }
                                + branch_cost
                                + g.railway_hints.penalty(i, e.section.way_id, e.meters)
                        },
                    meters: s.meters + e.meters,
                    edge: Some(e.section),
                    on_service: e.service,
                    prev: Some(q.id),
                };
                if witness {
                    self.offer(i, next);
                } else if retrace.is_some_and(Retrace::exceeds) {
                    stats.backtrack_pruned += 1;
                    if self.repair.is_none() {
                        self.rejected.push((i, next));
                    }
                } else {
                    self.offer_path(i, next, retrace);
                }
            }
        }
        Ok(winner)
    }
}

pub(super) enum Outcome {
    Found(Vec<State>, State, usize),
    Excessive(usize, f64),
    Blocked(Failure),
}

impl Outcome {
    fn found(arena: Vec<State>, state: State, stop_count: usize) -> Self {
        match super::check_backtrack(&arena, state, stop_count) {
            Ok(turns) => Self::Found(arena, state, turns),
            Err((via, meters)) => Self::Excessive(via, meters),
        }
    }
}

pub(super) struct Failure {
    pub segment: usize,
    approach: Vec<State>,
    point: Point,
    pruned_limit: Option<f64>,
    starts: Vec<Candidate>,
    targets: Vec<Candidate>,
}

pub(super) fn attempt(
    g: &mut Graph,
    stops: &[Station],
    choices: &[Vec<Candidate>],
    stats: &mut SearchStats,
) -> Result<Outcome> {
    if let Some(i) = choices.windows(2).position(|w| w[0][0].v == w[1][0].v) {
        return Err(problem(
            "same_point",
            "adjacent projections coincide",
            json!({"segment":i+1}),
        ));
    }
    let stages = Stage::route(stops, choices, g.policy.allowed.is_some());
    let mut search = Search::new(stages, &choices[0]);
    if let Some(state) = search.route(g, stats)? {
        return Ok(Outcome::found(search.arena, state, stops.len()));
    }
    let i = search
        .stages
        .iter()
        .position(|s| s.arrived.is_empty())
        .unwrap();
    if let Some((via, meters)) = search.backtrack_witness(g, stats, stops, choices, i)? {
        if search.resume_approaches(via, i)
            && let Some(state) = search.route(g, stats)?
        {
            return Ok(Outcome::found(search.arena, state, stops.len()));
        }
        return Ok(Outcome::Excessive(via, meters));
    }
    let seg = &search.stages[i];
    // A connectivity probe may only start from projections the prefix
    // actually reached. Otherwise a broken via could look like a detour.
    let starts = choices[i]
        .iter()
        .filter(|c| i == 0 || search.stages[i - 1].arrived.contains(&c.v))
        .copied()
        .collect();
    Ok(Outcome::Blocked(Failure {
        approach: recovery::approach(seg, &search.arena),
        segment: i + 1,
        point: seg.point,
        pruned_limit: (seg.pruned > 0).then_some(seg.limit),
        starts,
        targets: seg.targets.to_vec(),
    }))
}

impl Failure {
    pub(super) fn explain(
        mut self,
        g: &mut Graph,
        stats: &mut SearchStats,
    ) -> Result<anyhow::Error> {
        let segment = self.segment;
        if let Some(limit) = self.pruned_limit {
            for c in &mut self.starts {
                c.penalty = 0.;
            }
            let stage = Stage::new(&self.targets, self.point, f64::INFINITY, 0.);
            let mut probe = Search::new(vec![stage], &self.starts);
            let found = probe.run(g, stats, Purpose::Detour(segment))?;
            if let Some(s) = found
                && s.meters > limit
            {
                return Ok(problem(
                    "detour_limit",
                    "connected path exceeds detour limit",
                    json!({"segment":segment,"limit_m":round(limit),"witness_m":round(s.meters)}),
                ));
            }
            if found.is_some() || !probe.queue.is_empty() {
                return Ok(problem(
                    "no_path",
                    "no path found within detour limit",
                    json!({"segment":segment,"limit_m":round(limit),"reason":"distance_pruned"}),
                ));
            }
        }
        Ok(problem(
            "no_path",
            "no connected path between selected tracks",
            json!({"segment":segment,"reason":"disconnected_candidates"}),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::Span;

    fn candidate(id: i64) -> Candidate {
        Candidate {
            v: Vertex::Node(id),
            p: [0., 0.],
            way: id,
            offset: 0.,
            penalty: 1000.,
        }
    }

    #[test]
    fn only_an_exhausted_probe_can_rule_out_a_via_target() {
        let starts = [candidate(1), candidate(2)];
        let targets = [candidate(3), candidate(4), candidate(5), candidate(6)];
        let mut stage = Stage::new(&targets, [0., 0.], 100., 0.);
        stage.starts = &starts;
        stage.arrived.insert(Vertex::Node(3));
        stage.arrival_until = SERVICE_ENTRY_M;
        // Even a start the scored search hasn't reached yet can lead to
        // usable targets. Only physical metres affect the distance budget.
        let exits = |s: State, out: &mut Vec<Edge>| {
            out.clear();
            if s.v == Vertex::Node(2) {
                for (id, meters) in [(4, 100.), (5, 101.), (6, 0.)] {
                    out.push(Edge {
                        to: Vertex::Node(id),
                        point: [0., 0.],
                        section: Span {
                            way_id: id,
                            span: [0., 1.],
                        },
                        meters,
                        cost: 1000.,
                        service: true,
                    });
                }
            }
            Ok(())
        };
        let mut stats = SearchStats {
            visited: MAX_STATES - 8,
            by_segment: vec![0],
            ..Default::default()
        };
        stage.check_reachability(0, &mut stats, exits).unwrap();
        assert_eq!(stats.reachability_states, 1);
        assert!(stats.unreachable_targets.is_empty());
        assert_eq!(stage.required, 4);

        let mut stats = SearchStats {
            by_segment: vec![0],
            ..Default::default()
        };
        stage.check_reachability(0, &mut stats, exits).unwrap();
        assert_eq!(stats.visited, 4);
        assert_eq!(stats.by_segment, [stats.visited]);
        assert_eq!(stats.unreachable_targets.len(), 1);
        assert_eq!(stats.unreachable_targets[0]["way_id"], 5);
        assert_eq!(stage.arrived.len(), 1);
        assert!(!stage.complete(f64::INFINITY));
        stage.arrived.extend([Vertex::Node(4), Vertex::Node(6)]);
        assert!(!stage.complete(SERVICE_ENTRY_M - 1.));
        assert!(stage.complete(SERVICE_ENTRY_M));
    }
}
