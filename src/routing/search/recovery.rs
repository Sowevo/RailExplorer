//! Keep a proven approach when the destination shortlist of one stage fails.
//! Never move the requested stop, synthesize an edge or relax a track policy.
use super::{
    Candidate, Failure, Graph, Outcome, Retrace, Search, SearchStats, Stage, State, Station,
    Vertex, geo,
};
use crate::routing::{MAX_STATES, Tracks};
use anyhow::Result;
use serde_json::json;
use std::collections::HashSet;

const MAX_WAYS: usize = 10;
const LOCAL_METERS: f64 = 50_000.;
const LOCAL_STATES: usize = 10_000;

pub(super) struct Window {
    pub stage: usize,
    pub kept: HashSet<Vertex>,
    pub until: usize,
}

// A disconnected platform tends to leave a label on the neighbouring track.
// Copy just one chain, never the entire search arena. Restore indices relative
// to the prefix, including the explicit stop boundaries on previous stages.
pub(super) fn approach(stage: &Stage, arena: &[State]) -> Vec<State> {
    let mut next = stage
        .labels
        .values()
        .flatten()
        .copied()
        .filter(|&i| arena[i].edge.is_some())
        .map(|i| (geo::distance(arena[i].point, stage.point), i))
        .min_by(|(a, i), (b, j)| {
            a.total_cmp(b)
                .then(arena[*i].cost.total_cmp(&arena[*j].cost))
                .then(i.cmp(j))
        })
        .filter(|(d, _)| *d <= LOCAL_METERS)
        .map(|(_, i)| i);
    let mut path = vec![];
    while let Some(id) = next {
        path.push(arena[id]);
        next = arena[id].prev;
    }
    path.reverse();
    for (i, s) in path.iter_mut().enumerate() {
        s.prev = i.checked_sub(1);
    }
    path
}

// Retry at most once at each preceding way boundary. Do not cross a stop or
// discard a previous stage. Starting the entire trip over belongs to the
// ordinary global retry. A newly cut edge cannot be retained intact.
fn anchors(path: &[State], graph: &Graph) -> Vec<(usize, usize)> {
    let invalid = path
        .iter()
        .position(|state| {
            state.edge.is_some_and(|edge| {
                let [a, b] = edge.span;
                graph
                    .cuts
                    .get(&edge.way_id)
                    .is_some_and(|ps| ps.iter().any(|&p| p > a.min(b) && p < a.max(b)))
            })
        })
        .unwrap_or(path.len());
    let mut result = vec![];
    let mut last = None;
    let mut rollback = 0;
    for (i, s) in path.iter().enumerate().skip(1).rev() {
        let way = s.edge.map(|e| e.way_id);
        if way != last {
            rollback += usize::from(last.is_some());
            if rollback > MAX_WAYS {
                break;
            }
            if i < invalid {
                result.push((i, rollback));
            }
        }
        if way.is_none() {
            break;
        }
        last = way;
    }
    result
}

impl Failure {
    pub(in crate::routing) fn rejoin(
        &self,
        g: &mut Graph,
        stops: &[Station],
        pools: &[Tracks],
        choices: &mut [Vec<Candidate>],
        stats: &mut SearchStats,
    ) -> Result<Option<Outcome>> {
        let t = self.segment;
        if self.approach.is_empty()
            || !stops[t].station
            || stops[t].stop
            || pools[t].hits.len() <= choices[t].len()
        {
            return Ok(None);
        }
        let old_cuts = g.cuts.clone();
        let original = choices[t].len();
        for h in &pools[t].hits {
            g.anchor(h, &mut choices[t])?;
        }
        if original < choices[t].len() {
            let starts = anchors(&self.approach, g);
            if !starts.is_empty() {
                let before = stats.visited;
                let until = stats.by_segment[t - 1] + LOCAL_STATES.min((MAX_STATES - before) / 4);
                stats.previous_ways += g.first_seen.len();
                g.connect(pools)?;
                for (index, rollback) in starts {
                    if stats.by_segment[t - 1] >= until {
                        break;
                    }
                    let anchor = self.approach[index];
                    let stage = t - 1;
                    let mut stages = Stage::route(stops, choices, g.policy.allowed.is_some());
                    stages[stage].limit = stages[stage].limit.min(anchor.meters + LOCAL_METERS);
                    let mut search = Search::new(stages, &[]);
                    search.arena.extend_from_slice(&self.approach[..index]);
                    // Protect this stage's prefix only. A short reversal
                    // at an earlier explicit stop remains legitimate.
                    let first = self.approach[..=index]
                        .iter()
                        .rposition(|s| s.edge.is_none())
                        .unwrap_or(0);
                    search.repair = Some(Window {
                        stage,
                        until,
                        kept: self.approach[first..=index].iter().map(|s| s.v).collect(),
                    });
                    let retrace = Retrace::replay(&self.approach[..=index]);
                    search.offer_path(stage, anchor, retrace);
                    if let Some(state) = search.route(g, stats)?
                        && let route @ Outcome::Found(..) =
                            Outcome::found(search.arena, state, stops.len())
                    {
                        stats.local_recovery = Some(json!({"segment":t,"rollback_ways":rollback,
                            "expanded_states":stats.visited-before,"rejoined":true}));
                        stats.attempts += 1;
                        stats.retry_segment = Some(t);
                        return Ok(Some(route));
                    }
                }
                stats.local_recovery = Some(
                    json!({"segment":t,"expanded_states":stats.visited-before,"rejoined":false}),
                );
            }
        }
        // Discard the temporary splits before widening all stations. Rebuild
        // even if the global retry has no additional eligible projections.
        choices[t].truncate(original);
        g.cuts = old_cuts;
        stats.previous_ways += g.first_seen.len();
        g.connect(pools)?;
        Ok(None)
    }
}
