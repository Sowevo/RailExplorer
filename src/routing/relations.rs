//! A railway can begin outside the station throat. Discover lines within
//! 3 km, but project stops only onto policy-filtered tracks.
mod scope;

use super::{Candidate, Graph, LineContext, NEAR_TRACK_M, Nearby, Station, Tracks, geo, store};
use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

const LINE_RADIUS_M: f64 = 3_000.;
const PLATFORM_RADIUS_M: f64 = 150.;

#[derive(Serialize)]
pub(super) struct SharedRailway {
    segment: usize,
    relation_id: i64,
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_candidates: Option<[bool; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preferred: Option<bool>,
}

// Edges are cached across stages. Apply this cost at traversal time, never to
// the cache, actual metres, the A* lower bound or the connectivity probe.
#[derive(Default)]
pub(super) struct Hints {
    // Component indices are local to this leg. Parallel up/down tracks may
    // each connect the same two stations. Preserve both for directed routing.
    groups: Vec<HashSet<i64>>,
    stages: Vec<Stage>,
    membership: HashMap<i64, HashMap<i64, usize>>,
}

#[derive(Default)]
struct Stage {
    all: Vec<usize>,
    best: Vec<usize>,
    winner: Option<i64>,
    priced: Option<i64>,
}

impl Hints {
    pub(super) fn corridors(&self, stage: usize) -> impl Iterator<Item = &HashSet<i64>> {
        self.stages
            .get(stage)
            .into_iter()
            .flat_map(|s| &s.best)
            .map(|&i| &self.groups[i])
    }

    pub(super) fn all_corridors(&self, stage: usize) -> impl Iterator<Item = &HashSet<i64>> {
        self.stages
            .get(stage)
            .into_iter()
            .flat_map(|s| &s.all)
            .map(|&i| &self.groups[i])
    }

    pub(super) fn change_at(&self, stop: usize) -> bool {
        let Some(before) = stop.checked_sub(1).and_then(|i| self.stages.get(i)) else {
            return false;
        };
        matches!((before.winner, self.stages.get(stop).and_then(|s| s.winner)), (Some(a), Some(b)) if a != b)
    }

    pub(super) fn penalty(&self, stage: usize, way: i64, meters: f64) -> f64 {
        // Once a connected component establishes the preference, charge
        // only for actually leaving the railway. A missing relation member
        // farther ahead must not force an early switch to the other track.
        if let Some(id) = self.stages.get(stage).and_then(|s| s.priced)
            && !self.membership[&id].contains_key(&way)
        {
            meters * super::OUTSIDE_LINE_COST
        } else {
            0.
        }
    }
}

struct Hit<'a> {
    way: i64,
    speed: Option<bool>,
    local: Option<&'a Nearby>,
}

#[derive(Default)]
struct Line<'a> {
    name: Option<String>,
    hits: Vec<Hit<'a>>,
}

struct Link<'a> {
    // Each through component gets at most one vote per stop, regardless
    // of the number of member ways or how they were split in OSM.
    groups: BTreeMap<usize, [bool; 2]>,
    speed: Option<bool>,
    ends: [Vec<&'a Nearby>; 2],
}

impl<'a> Line<'a> {
    fn connection(&self, other: &Self, by_way: &HashMap<i64, usize>) -> Option<Link<'a>> {
        let mut groups = self
            .hits
            .iter()
            .filter_map(|h| by_way.get(&h.way).map(|&g| (g, [false; 2])))
            .collect::<BTreeMap<_, _>>();
        groups.retain(|g, _| other.hits.iter().any(|h| by_way.get(&h.way) == Some(g)));
        if groups.is_empty() {
            return None;
        }
        // A disconnected station branch cannot contribute a platform or
        // even a speed-class vote to the surviving through components.
        let (mut fast, mut slow) = (false, false);
        let ends = [(0, self), (1, other)].map(|(end, line)| {
            let mut local = Vec::new();
            for hit in &line.hits {
                let Some(stops) = by_way.get(&hit.way).and_then(|g| groups.get_mut(g)) else {
                    continue;
                };
                fast |= hit.speed == Some(true);
                slow |= hit.speed == Some(false);
                if let Some(h) = hit.local {
                    stops[end] = true;
                    // Only the closer subset can add or discount a projection.
                    if h.offset_m <= PLATFORM_RADIUS_M {
                        local.push(h);
                    }
                }
            }
            local.sort_by(|a, b| {
                a.offset_m
                    .total_cmp(&b.offset_m)
                    .then(a.way_id.cmp(&b.way_id))
            });
            local
        });
        Some(Link {
            groups,
            speed: (fast != slow).then_some(fast),
            ends,
        })
    }
}

type Lines<'a> = BTreeMap<i64, Line<'a>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Evidence {
    speed: Option<bool>,
    stops: [bool; 2],
}
type Options = BTreeMap<usize, Evidence>;

// Lexicographic order. At a through stop the same component must support
// both arrival and departure. At a line boundary a missing member can be
// a normal station approach, so use that evidence only to break a class tie.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Score {
    same: usize,
    through: usize,
    class: usize,
    boundary: usize,
}

impl Score {
    fn plus(self, other: Self) -> Self {
        Self {
            same: self.same + other.same,
            through: self.through + other.through,
            class: self.class + other.class,
            boundary: self.boundary + other.boundary,
        }
    }
}

fn scores<'a>(
    stages: impl Iterator<Item = &'a Options>,
    side: usize,
) -> Vec<BTreeMap<usize, Score>> {
    let mut result: Vec<BTreeMap<usize, Score>> = vec![];
    let mut prev: Option<&Options> = None;
    for stage in stages {
        let mut scores = BTreeMap::new();
        // Compare like with like. A tagged parallel railway must not win
        // just because its competitor lacks a highspeed tag on either side.
        let compare_class = prev.is_some_and(|last| {
            last.values()
                .chain(stage.values())
                .all(|e| e.speed.is_some())
        });
        for (&id, current) in stage {
            let here = current.stops[side];
            let mut best = Score::default();
            if let Some(last) = prev.filter(|s| !s.is_empty()) {
                let costs = result.last().unwrap();
                for (&other, &prior) in costs {
                    let previous = last[&other];
                    let there = previous.stops[1 - side];
                    let through = id == other && here && there;
                    best = best.max(prior.plus(Score {
                        same: usize::from(id == other),
                        through: usize::from(through),
                        class: usize::from(compare_class && current.speed == previous.speed),
                        boundary: usize::from(!through && (here || there)),
                    }));
                }
            } else {
                best.boundary = usize::from(here);
            }
            scores.insert(id, best);
        }
        result.push(scores);
        prev = Some(stage);
    }
    result
}

// Only the longest uninterrupted run(s) compete on a segment. Score both
// directions so a later unambiguous segment can resolve an earlier tie.
// Missing evidence (including coordinates) breaks the chain. Never choose
// a winner by relation ID when equally good whole sequences remain.
fn best_components(stages: &[Options]) -> Vec<Vec<usize>> {
    let mut longest = vec![0; stages.len()];
    let mut eligible = vec![Options::new(); stages.len()];
    for (i, stage) in stages.iter().enumerate() {
        for &id in stage.keys() {
            if i > 0 && stages[i - 1].contains_key(&id) {
                continue;
            }
            let len = stages[i..]
                .iter()
                .take_while(|s| s.contains_key(&id))
                .count();
            for j in i..i + len {
                if len > longest[j] {
                    longest[j] = len;
                    eligible[j].clear();
                }
                if len == longest[j] {
                    eligible[j].insert(id, stages[j][&id]);
                }
            }
        }
    }
    // Each pass scores only the end facing the preceding stage in that
    // direction. Combining the passes counts each stop exactly once.
    let left = scores(eligible.iter(), 0);
    let right = scores(eligible.iter().rev(), 1);
    eligible
        .iter()
        .enumerate()
        .map(|(i, stage)| {
            let mut best = None;
            let mut winners = Vec::new();
            for &id in stage.keys() {
                let value = left[i][&id].plus(right[stages.len() - 1 - i][&id]);
                if Some(value) > best {
                    best = Some(value);
                    winners.clear();
                }
                if Some(value) == best {
                    winners.push(id);
                }
            }
            winners
        })
        .collect()
}

// A station throat or connector can be absent from a railway relation. When
// there is NO through component, one unambiguous railway already supported
// by an adjacent real section may still inform the neighbouring tie-break.
// Never turn this into a shared railway, a station corridor or a cost on
// the gap itself. Compute all such votes before applying any so they cannot
// propagate through successive gaps.
fn continuity_context(
    lines: &[Lines],
    cache: &HashMap<i64, HashMap<i64, usize>>,
    groups: &[HashSet<i64>],
    options: &mut [Options],
) {
    let mut additions = Vec::new();
    for (i, pair) in lines.windows(2).enumerate() {
        if !options[i].is_empty() {
            continue;
        }
        let mut context = None;
        for (&id, a) in &pair[0] {
            let Some(b) = pair[1].get(&id) else { continue };
            let by_way = &cache[&id];
            let ends = [a, b].map(|line| {
                line.hits
                    .iter()
                    .filter_map(|h| {
                        let g = *by_way.get(&h.way)?;
                        (groups[g].len() > 1).then_some(g)
                    })
                    .collect::<HashSet<_>>()
            });
            if ends.iter().any(HashSet::is_empty) {
                continue;
            }
            let mut votes = Options::new();
            let neighbours = [i.checked_sub(1).map(|j| &options[j]), options.get(i + 1)];
            for (keys, adjacent) in ends.iter().zip(neighbours) {
                if let Some(adjacent) = adjacent {
                    // A gap carries speed context, never a neighbouring
                    // station's track evidence.
                    for (&g, evidence) in adjacent {
                        if keys.contains(&g) {
                            votes.entry(g).or_default().speed = evidence.speed;
                        }
                    }
                }
            }
            if votes.is_empty() {
                continue;
            }
            if context.is_some() {
                context = None;
                break;
            }
            context = Some(votes);
        }
        if let Some(votes) = context {
            additions.push((i, votes));
        }
    }
    for (i, votes) in additions {
        options[i] = votes;
    }
}

impl Graph<'_> {
    fn station_lines<'a>(&self, station: &Station, hits: &'a [Nearby]) -> Result<Lines<'a>> {
        let mut lines = Lines::new();
        if !station.station {
            return Ok(lines);
        }
        // The R-tree and reverse membership index both contain the way ID.
        // Fetch way metadata only after filtering the ancestor relations.
        let mut stmt = self.db.prepare_cached(
            "WITH RECURSIVE nearby(way,id,inside) AS MATERIALIZED (
                SELECT b.id,m.relation_id,
                    b.min_lat>=?5 AND b.max_lat<=?6 AND b.min_lon>=?7 AND b.max_lon<=?8
                FROM way_bounds b
                CROSS JOIN members m ON m.kind='w' AND m.member_id=b.id
                WHERE b.max_lat>=?1 AND b.min_lat<=?2 AND b.max_lon>=?3 AND b.min_lon<=?4),
             parents(leaf,id) AS (
                SELECT id,id FROM nearby
                UNION SELECT p.leaf,m.relation_id FROM parents p
                CROSS JOIN members m ON m.kind='r' AND m.member_id=p.id),
             railway(leaf,id,name) AS MATERIALIZED (
                SELECT p.leaf,r.id,coalesce(r.name,r.ref)
                FROM parents p CROSS JOIN relations r ON r.id=p.id
                WHERE r.type='route' AND r.route='railway')
             SELECT DISTINCT w.id,w.service,w.highspeed,r.id,r.name,n.inside
             FROM nearby n CROSS JOIN railway r ON r.leaf=n.id
             CROSS JOIN ways w ON w.id=n.way WHERE w.mode='rail'",
        )?;
        let mut rows = stmt.query(store::nested_bounds(station.point, LINE_RADIUS_M))?;
        while let Some(row) = rows.next()? {
            let way = row.get(0)?;
            let service = row.get_ref(1)?.as_str_or_null()?;
            if self.policy.reject(way, "rail", service).is_some() {
                continue;
            }
            let local = hits.iter().find(|h| h.way_id == way);
            if local.is_none()
                && !row.get::<_, bool>(5)?
                && geo::project(&self.shapes.get(way)?.points, station.point).0 > LINE_RADIUS_M
            {
                continue;
            }
            let line = lines.entry(row.get(3)?).or_default();
            line.name = row.get(4)?;
            line.hits.push(Hit {
                way,
                speed: match row.get_ref(2)?.as_str_or_null()? {
                    Some("yes") => Some(true),
                    Some("no") => Some(false),
                    _ => None,
                },
                local,
            });
        }
        Ok(lines)
    }

    pub(super) fn prefer_shared_railways(
        &mut self,
        stops: &[Station],
        pools: &[Tracks],
        choices: &mut [Vec<Candidate>],
        context: &LineContext,
    ) -> Result<Vec<SharedRailway>> {
        let mut shared = Vec::new();
        if self.policy.mode.as_deref() != Some("rail")
            || self.policy.allowed.is_some()
            || !stops.windows(2).any(|p| p[0].station && p[1].station)
        {
            return Ok(shared);
        }
        // Context stations supply 3 km railway evidence only. They don't
        // need a usable platform, a station projection or a route to it.
        let lines = context
            .before
            .iter()
            .map(|s| self.station_lines(s, &[]))
            .chain(
                stops
                    .iter()
                    .zip(pools)
                    .map(|(s, p)| self.station_lines(s, &p.hits)),
            )
            .chain(context.after.iter().map(|s| self.station_lines(s, &[])))
            .collect::<Result<Vec<_>>>()?;
        // Cache each railway once per request. An absent component only
        // withdraws evidence. It never excludes a path via a non-member way.
        let mut cache = HashMap::new();
        let mut stages = Vec::new();
        let mut options = Vec::new();
        for pair in lines.windows(2) {
            let mut stage = BTreeMap::new();
            let mut scores = Options::new();
            for (&id, left) in &pair[0] {
                let Some(right) = pair[1].get(&id) else {
                    continue;
                };
                let by_way = match cache.entry(id) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => e.insert(scope::components(
                        self.db,
                        &self.policy,
                        id,
                        &mut self.railway_hints.groups,
                    )?),
                };
                if let Some(link) = left.connection(right, by_way) {
                    let speed = link.speed;
                    for (&g, &stops) in &link.groups {
                        scores.insert(g, Evidence { speed, stops });
                    }
                    stage.insert(id, link);
                }
            }
            stages.push(stage);
            options.push(scores);
        }
        // Rank uninterrupted runs by component, then collapse tied parallel
        // tracks into a single railway for the continuity and cost policies.
        continuity_context(&lines, &cache, &self.railway_hints.groups, &mut options);
        let best = best_components(&options);
        // Crop at the scoring boundary. Only actual ride segments may emit
        // hints, add candidates, discount offsets or incur line costs.
        let first = context.before.len();
        let ride = first..first + stops.len() - 1;
        let lines = &lines[ride.clone()];
        let stages = &stages[ride.clone()];
        let options = &options[ride.clone()];
        let best = &best[ride];
        let mut winners = Vec::new();
        for (stage, ranked) in stages.iter().zip(best) {
            let mut ids = Vec::new();
            let mut hint = Stage::default();
            for (&id, link) in stage {
                hint.all.extend(link.groups.keys());
                if link.groups.keys().any(|g| ranked.contains(g)) {
                    ids.push(id);
                    hint.best.extend(link.groups.keys());
                }
            }
            if ids.len() == 1 {
                hint.winner = Some(ids[0]);
            }
            winners.push(hint.winner);
            self.railway_hints.stages.push(hint);
        }
        let mut preferred = vec![Vec::new(); stops.len()];
        // Explicit soft preferences override automatic costs, while keeping
        // the same physical corridors for station track selection.
        let automatic = self.policy.preferred.is_empty() && !self.policy.prefer_highspeed;
        // A railway can lose its parallel competitor at a via without
        // losing the evidence for staying on it. Require a nearby stop
        // track on a winning component common to both real segments.
        // A gap, tie or disconnected member of the same relation won't do.
        let mut continuous = vec![false; stages.len()];
        for i in 1..stages.len() {
            let Some(id) = winners[i].filter(|id| winners[i - 1] == Some(*id)) else {
                continue;
            };
            let by_way = &cache[&id];
            if pools[i]
                .within(NEAR_TRACK_M)
                .take_while(|h| h.offset_m <= PLATFORM_RADIUS_M)
                .filter_map(|h| by_way.get(&h.way_id))
                .any(|g| best[i - 1].contains(g) && best[i].contains(g))
            {
                continuous[i - 1] = true;
                continuous[i] = true;
            }
        }
        for (i, stage) in stages.iter().enumerate() {
            // Also support a through segment between two known lines of
            // the same class. This avoids a shortcut via an unrelated line
            // even when there is only one shared relation at the stops.
            let winner = winners[i].filter(|id| {
                let speed = stage[id].speed;
                automatic
                    && (stage.len() > 1
                        || continuous[i]
                        || (speed.is_some()
                            && i > 0
                            && i + 1 < stages.len()
                            && [i - 1, i + 1].into_iter().all(|j| {
                                winners[j].is_some_and(|other| stages[j][&other].speed == speed)
                                    || (stages[j].is_empty()
                                        && !options[j].is_empty()
                                        && options[j].values().all(|e| e.speed == speed))
                            })))
            });
            self.railway_hints.stages[i].priced = winner;
            if let Some(id) = winner
                && let Some(map) = cache.remove(&id)
            {
                self.railway_hints.membership.insert(id, map);
            }
            for (&id, link) in stage {
                shared.push(SharedRailway {
                    segment: i + 1,
                    relation_id: id,
                    name: lines[i][&id].name.clone(),
                    stop_candidates: (stage.len() > 1)
                        .then(|| [0, 1].map(|end| link.groups.values().any(|stops| stops[end]))),
                    preferred: winner.map(|w| w == id),
                });
                // Wide matches must not create distant stops. Preserve local
                // evidence for both directions even when a line loses a tie.
                let ends = &link.ends;
                if !ends.iter().enumerate().any(|(end, hits)| {
                    hits.first().is_some_and(|h| {
                        h.offset_m - pools[i + end].hits[0].offset_m <= NEAR_TRACK_M
                    })
                }) {
                    continue;
                }
                for (end, hits) in ends.iter().enumerate() {
                    for h in hits.iter().take(2) {
                        self.anchor(h, &mut choices[i + end])?;
                    }
                    if automatic && winner.is_none_or(|w| w == id) {
                        preferred[i + end].push(hits);
                    }
                }
            }
        }
        // In a tie, compare each railway's platforms to its own nearest
        // platform. Pooling the minima makes the more distant railway pay
        // for the station marker's location and can force a last-minute
        // switch. allow_gap preserves the actual offset and never stacks.
        for ((pool, options), railways) in pools.iter().zip(choices).zip(preferred) {
            for hits in railways {
                let Some(first) = hits.first() else { continue };
                let allowance = first.offset_m - pool.hits[0].offset_m;
                for c in options
                    .iter_mut()
                    .filter(|c| hits.iter().any(|h| h.way_id == c.way))
                {
                    c.allow_gap(allowance);
                }
            }
        }
        Ok(shared)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options<const N: usize>(rows: [(usize, Option<bool>); N]) -> Options {
        let stops = [false; 2];
        rows.into_iter()
            .map(|(g, speed)| (g, Evidence { speed, stops }))
            .collect()
    }

    fn preferences(stages: &[Options]) -> Vec<Option<usize>> {
        best_components(stages)
            .into_iter()
            .map(|w| match w.as_slice() {
                [id] => Some(*id),
                _ => None,
            })
            .collect()
    }

    fn line(ids: &[i64]) -> Line<'static> {
        Line {
            name: None,
            hits: ids
                .iter()
                .map(|&way| Hit {
                    way,
                    // The isolated branch is the only one claiming high speed.
                    speed: Some(way == 50),
                    local: None,
                })
                .collect(),
        }
    }

    #[test]
    fn a_single_gap_can_break_a_neighbouring_tie_but_a_stray_member_cannot() {
        // Relation 9 has disconnected sections before and after a connector
        // omitted from its membership. A parallel service starts after it.
        let lines = [10, 11, 20, 21].map(|way| Lines::from([(9, line(&[way]))]));
        let cache = HashMap::from([(9, HashMap::from([(10, 0), (11, 0), (20, 1), (21, 1)]))]);
        let mut groups = [HashSet::from([10, 11]), HashSet::from([20, 21])];
        let mut stages = [
            options([(0, Some(false))]),
            Options::new(),
            options([(1, Some(false)), (2, Some(true))]),
        ];
        stages[0].get_mut(&0).unwrap().stops = [true; 2];
        let mut options = stages.clone();
        assert_eq!(preferences(&options)[2], None);
        continuity_context(&lines, &cache, &groups, &mut options);
        assert!(options[1].values().all(|e| e.stops == [false; 2]));
        assert_eq!(preferences(&options)[2], Some(1));
        groups[0].remove(&10);
        options = stages.clone();
        continuity_context(&lines, &cache, &groups, &mut options);
        assert_eq!(options, stages);
    }

    #[test]
    fn only_shared_components_vote_and_parallel_tracks_survive() {
        let ids = HashMap::from([(10, 0), (20, 1), (30, 0), (40, 1), (50, 2)]);
        let left = line(&[50, 10, 20]);
        let right = line(&[30, 40]);
        let link = left.connection(&right, &ids).unwrap();
        assert_eq!(
            link.groups,
            BTreeMap::from([(0, [false; 2]), (1, [false; 2])])
        );
        assert_eq!(link.speed, Some(false));
        assert!(line(&[50]).connection(&right, &ids).is_none());
    }

    #[test]
    fn a_through_railway_keeps_its_preference_when_the_other_line_ends() -> Result<()> {
        use crate::routing::{Leg, route};
        use serde_json::json;

        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        // Both relations cover A-B. Only r100 reaches C, where a slightly
        // shorter non-member w30 can provide a shortcut from B.
        db.execute_batch(
            "INSERT INTO stations(id,osm_id,name,lat,lon,station,stop) VALUES
                (1,'n1','A',0,0,1,0),(2,'n2','B',0,0.1,1,0),(3,'n3','C',0,0.2,1,0);
             INSERT INTO nodes VALUES
                (1,0,0),(2,0,1000000),(3,0,2000000),(4,200000,1500000);
             INSERT INTO ways(id,mode) VALUES (10,'rail'),(20,'rail'),(30,'rail');
             INSERT INTO way_bounds VALUES
                (10,0,0,0,0.1),(20,0,0.02,0.1,0.2),(30,0,0,0.1,0.2);
             INSERT INTO way_nodes VALUES
                (10,0,1,1),(10,1,2,1),(20,0,2,1),(20,1,4,0),(20,2,3,1),
                (30,0,2,1),(30,1,3,1);
             INSERT INTO edges VALUES
                (1,10,0,1,2,11120,0,1000000,'rail',NULL,0),
                (2,20,0,2,3,11976,0,2000000,'rail',NULL,0),
                (2,30,0,1,3,11120,0,2000000,'rail',NULL,0),
                (2,10,1,0,1,11120,0,0,'rail',NULL,0),
                (3,20,2,0,2,11976,0,1000000,'rail',NULL,0),
                (3,30,1,0,2,11120,0,1000000,'rail',NULL,0);
             INSERT INTO relations(id,type,route) VALUES
                (100,'route','railway'),(200,'route','railway');
             INSERT INTO members VALUES
                (100,0,'w',10,''),(100,1,'w',20,''),(200,0,'w',10,'');",
        )?;
        for (from, to, i) in [("n1", "n3", 1), ("n3", "n1", 0)] {
            let mut leg: Leg = serde_json::from_value(json!({
                "mode":"rail", "from":from, "via":["n2"], "to":to
            }))?;
            let trip = route(&db, &leg, None)?;
            assert_eq!(trip.spans[i].way_id, 20);
            let shared = trip.diagnostics["shared_railways"].as_array().unwrap();
            assert!(shared.iter().any(|r| r["segment"] == i + 1
                && r["relation_id"] == 100
                && r["preferred"] == true));

            // Coordinates supply no railway evidence. An explicit soft
            // preference must likewise supersede the automatic discount.
            leg.prefer_highspeed = true;
            assert_eq!(route(&db, &leg, None)?.spans[i].way_id, 30);
            leg.prefer_highspeed = false;
            leg.via = vec![store::Input::Coordinate([0., 0.1])];
            assert_eq!(route(&db, &leg, None)?.spans[i].way_id, 30);
        }
        Ok(())
    }

    #[test]
    fn nested_railway_requires_shared_nodes_but_a_non_member_link_still_routes() -> Result<()> {
        use crate::routing::{Leg, route};
        use serde_json::json;

        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        // A and B touch two separate members of a cyclic subrelation.
        // Way 20 connects their interior nodes but initially is not a member.
        db.execute_batch(
            "INSERT INTO stations(id,osm_id,name,lat,lon,station,stop) VALUES
                (1,'n1','A',0,0,1,0),(6,'n6','B',0,0.2,1,0);
             INSERT INTO nodes VALUES
                (1,0,0),(2,0,500000),(3,10000,500000),
                (4,0,1500000),(5,10000,1500000),(6,0,2000000);
             INSERT INTO ways(id,mode) VALUES (10,'rail'),(20,'rail'),(30,'rail');
             INSERT INTO way_bounds VALUES
                (10,0,0.001,0,0.05),(20,0,0,0.05,0.15),(30,0,0.001,0.15,0.2);
             INSERT INTO way_nodes VALUES
                (10,0,1,1),(10,1,2,1),(10,2,3,1),
                (20,0,2,1),(20,1,4,1),
                (30,0,5,1),(30,1,4,1),(30,2,6,1);
             INSERT INTO edges VALUES
                (1,10,0,1,2,5560,0,500000,'rail',NULL,0),
                (2,20,0,1,4,11120,0,1500000,'rail',NULL,0),
                (4,30,1,2,6,5560,0,2000000,'rail',NULL,0);
             INSERT INTO relations(id,type,route) VALUES
                (100,'route','railway'),(101,'collection',NULL);
             INSERT INTO members VALUES
                (100,0,'r',101,''),(101,0,'r',100,''),
                (101,1,'w',10,''),(101,2,'w',30,'');",
        )?;
        let mut leg: Leg = serde_json::from_value(json!({"from":"n1","to":"n6","mode":"rail"}))?;
        let first = route(&db, &leg, None)?;
        assert_eq!(first.spans[1].way_id, 20);
        assert_eq!(first.diagnostics["shared_railways"], json!([]));
        db.execute_batch("INSERT INTO members VALUES (101,3,'w',20,'');")?;
        leg.prefer_highspeed = true;
        let second = route(&db, &leg, None)?;
        let shared = &second.diagnostics["shared_railways"];
        assert_eq!(shared.as_array().unwrap().len(), 1);
        assert_eq!(shared[0]["relation_id"], 100);
        assert!(shared[0].get("preferred").is_none());
        Ok(())
    }

    #[test]
    fn missing_speed_tags_do_not_break_a_tie_or_mask_a_through_stop() {
        // Both components reach the entire corridor within 3 km. Only
        // component 2 has an eligible track at the first intermediate stop.
        let stage = |stops| {
            Options::from([
                (
                    1,
                    Evidence {
                        speed: Some(true),
                        stops,
                    },
                ),
                (
                    2,
                    Evidence {
                        speed: None,
                        stops: [true; 2],
                    },
                ),
            ])
        };
        let mut stages = [
            stage([true, false]),
            stage([false, true]),
            stage([true, true]),
        ];
        assert_eq!(preferences(&stages), [Some(2); 3]);
        stages.reverse();
        for s in &mut stages {
            for e in s.values_mut() {
                e.stops.reverse();
            }
        }
        assert_eq!(preferences(&stages), [Some(2); 3]);
        assert_eq!(preferences(&[stage([true, true])]), [None]);
        assert_eq!(preferences(&[stage([true, false])]), [Some(2)]);
        assert_eq!(
            preferences(&[stage([true, true]), stage([true, true])]),
            [None; 2]
        );
    }

    #[test]
    fn connector_at_a_boundary_does_not_cancel_class_continuity() {
        // The fast railway starts and ends outside the station footprint,
        // but both lines have a candidate at the intermediate stop.
        let stage = |stops| {
            Options::from([
                (
                    2,
                    Evidence {
                        speed: Some(true),
                        stops,
                    },
                ),
                (
                    3,
                    Evidence {
                        speed: Some(false),
                        stops: [true; 2],
                    },
                ),
            ])
        };
        let stages = [
            options([(1, Some(true))]),
            stage([false, true]),
            stage([true, false]),
        ];
        assert_eq!(preferences(&stages), [Some(1), Some(2), Some(2)]);
    }

    #[test]
    fn parallel_tie_uses_both_directions_and_respects_breaks() {
        let fast = options([(1, Some(true))]);
        let slow = options([(2, Some(false))]);
        let either = options([(3, Some(true)), (4, Some(false))]);
        let mut stages = [fast.clone(), either.clone(), either.clone(), either.clone()];
        assert_eq!(preferences(&stages), [Some(1), Some(3), Some(3), Some(3)]);
        stages.reverse();
        assert_eq!(preferences(&stages), [Some(3), Some(3), Some(3), Some(1)]);
        assert_eq!(
            preferences(&[slow.clone(), either.clone(), fast.clone()]),
            [Some(2), None, Some(1)]
        );
        assert_eq!(
            preferences(&[slow, either.clone(), Options::new(), either.clone()]),
            [Some(2), Some(4), None, None]
        );
        assert_eq!(
            preferences(&[options([(5, None)]), either]),
            [Some(5), None]
        );
    }

    #[test]
    fn longer_uninterrupted_service_beats_a_class_match() {
        let stages = [
            options([(1, Some(true))]),
            options([(2, Some(true)), (3, Some(false))]),
            options([(2, Some(true)), (3, Some(false))]),
            options([(3, Some(false))]),
        ];
        assert_eq!(preferences(&stages), [Some(1), Some(3), Some(3), Some(3)]);
    }
}
