//! Find platform tracks between the two approaches *before* A* is limited
//! to a short list. The inbound and reverse outbound walks must meet on the
//! same directed piece of rail. Sharing a node, a name or an XY is not enough.
use super::{
    Candidate, ENDPOINT_RADIUS_M, Graph, Nearby, Point, Station, Tracks, geo, store, turns,
};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const RADIUS: f64 = 3_000.;
// A connecting flyover may join the outbound main line well beyond
// the station throat. Only follow already identified lines this far.
const REJOIN_RADIUS: f64 = 10_000.;
const MAX_ARCS: usize = 24_000;

#[derive(Default, serde::Serialize)]
pub(super) struct Preparation {
    pub(super) shape_reads: usize,
    pub(super) shape_hits: usize,
    // Counts of directed candidate/approach pairs, not whole stations.
    station_walks: usize,
    station_skipped: usize,
    extended_walks: usize,
    station_arcs: usize,
    examined_arcs: usize,
}

// One directed segment between consecutive OSM shape points. In particular,
// two parallel tracks never acquire an artificial connection at a projection.
struct Arc {
    way: i64,
    seq: usize,
    reverse: bool,
    from: i64,
    to: i64,
    a: Point,
    b: Point,
}

impl Arc {
    fn continues(&self, next: &Arc) -> bool {
        if self.way == next.way {
            return self.reverse == next.reverse
                && if self.reverse {
                    self.seq == next.seq + 1
                } else {
                    self.seq + 1 == next.seq
                };
        }
        !turns::reverses_course(self.a, self.b, next.b)
    }
}

#[derive(Default)]
struct Network {
    arcs: Vec<Arc>,
    ranges: HashMap<i64, std::ops::Range<usize>>,
    incoming: HashMap<i64, Vec<usize>>,
    outgoing: HashMap<i64, Vec<usize>>,
}

impl Network {
    fn add(&mut self, arc: Arc) {
        let id = self.arcs.len();
        self.outgoing.entry(arc.from).or_default().push(id);
        self.incoming.entry(arc.to).or_default().push(id);
        self.arcs.push(arc);
    }

    fn tracks(
        &self,
        projections: &[(usize, &Nearby)],
        center: Point,
        sides: &[(Approach<'_>, bool)],
        curved: bool,
        stats: &mut Preparation,
    ) -> Vec<usize> {
        // Only arcs at an actual projection can witness a through track.
        // At an integer position, either adjacent segment can qualify.
        let mut targets = Vec::new();
        for &(index, h) in projections {
            let Some(range) = self.ranges.get(&h.way_id) else {
                continue;
            };
            let seq = h.pos.floor() as usize;
            for id in range.clone() {
                let arc = &self.arcs[id];
                if arc.seq == seq || (h.pos.fract() == 0. && arc.seq + 1 == seq) {
                    targets.push((index, id));
                }
            }
        }
        let initial = targets.len();
        for (side, reverse) in sides {
            // If the first approach cannot reach a directed projection,
            // checking the opposite approach for it is unnecessary.
            stats.station_skipped += initial - targets.len();
            stats.station_walks += targets.len();
            stats.station_arcs += self.arcs.len();
            if targets.is_empty() {
                break;
            }
            let direct = geo::distance(center, side.adjacent);
            let reached = self.walk(&targets, *reverse, |arc| {
                stats.examined_arcs += 1;
                side.seed(arc, center, direct, *reverse, curved)
            });
            targets.retain(|&(_, id)| reached[id]);
        }
        targets.dedup_by_key(|t| t.0);
        targets.into_iter().map(|(index, _)| index).collect()
    }

    // Visit only branches that lead to the requested projections. Stop a
    // branch at its first witness. Propagate that evidence back through the
    // visited subgraph, so even cycles and shared approaches cost two passes
    // at most. Both passes preserve the legal direction of each arc.
    fn walk(
        &self,
        targets: &[(usize, usize)],
        reverse: bool,
        mut seed: impl FnMut(&Arc) -> bool,
    ) -> Vec<bool> {
        let mut seen = vec![false; self.arcs.len()];
        let mut reached = vec![false; self.arcs.len()];
        let mut pending = Vec::new();
        let mut witnesses = Vec::new();
        for &(_, id) in targets {
            if !seen[id] {
                seen[id] = true;
                pending.push(id);
            }
        }
        while let Some(id) = pending.pop() {
            if seed(&self.arcs[id]) {
                reached[id] = true;
                witnesses.push(id);
                continue;
            }
            self.adjacent(id, !reverse, |j| {
                if !seen[j] {
                    seen[j] = true;
                    pending.push(j);
                }
            });
        }
        while let Some(id) = witnesses.pop() {
            self.adjacent(id, reverse, |j| {
                if seen[j] && !reached[j] {
                    reached[j] = true;
                    witnesses.push(j);
                }
            });
        }
        reached
    }

    fn adjacent(&self, id: usize, reverse: bool, mut visit: impl FnMut(usize)) {
        let edge = &self.arcs[id];
        let adjacent = if reverse {
            self.incoming.get(&edge.from)
        } else {
            self.outgoing.get(&edge.to)
        };
        for &j in adjacent.into_iter().flatten() {
            let (from, to) = if reverse {
                (&self.arcs[j], edge)
            } else {
                (edge, &self.arcs[j])
            };
            if from.continues(to) {
                visit(j);
            }
        }
    }
}

// A relation can be missing on one side. Only use the neighbouring station's
// bearing as weak evidence for including extra tracks at a busy via. No route
// is excluded and the bearing has no effect on the main search's costs.
struct Approach<'a> {
    components: Vec<&'a HashSet<i64>>,
    adjacent: Point,
}

impl Approach<'_> {
    fn seed(&self, arc: &Arc, center: Point, direct: f64, reverse: bool, curved: bool) -> bool {
        if !self.components.is_empty() && !self.components.iter().any(|c| c.contains(&arc.way)) {
            return false;
        }
        let (outer, inner) = if reverse {
            (arc.b, arc.a)
        } else {
            (arc.a, arc.b)
        };
        let d = geo::distance(center, outer);
        if d < 500. || d <= geo::distance(center, inner) {
            return false;
        }
        // Exclude the opposite throat even on a two-way through line.
        (curved && !self.components.is_empty())
            || direct - geo::distance(outer, self.adjacent)
                > if self.components.is_empty() {
                    d * 0.5
                } else {
                    0.
                }
    }
}

impl Graph<'_> {
    fn station_network(&self, point: Point, radius: f64) -> Result<Option<Network>> {
        let mut net = Network::default();
        let mut stmt = self.db.prepare_cached(
            "SELECT w.id,w.oneway,w.service,
                b.min_lat>=?5 AND b.max_lat<=?6 AND b.min_lon>=?7 AND b.max_lon<=?8
             FROM way_bounds b CROSS JOIN ways w ON w.id=b.id
             WHERE b.max_lat>=?1 AND b.min_lat<=?2 AND b.max_lon>=?3 AND b.min_lon<=?4
             AND w.mode='rail'",
        )?;
        let mut rows = stmt.query(store::nested_bounds(point, radius))?;
        while let Some(row) = rows.next()? {
            let way = row.get(0)?;
            let oneway = row.get_ref(1)?.as_str_or_null()?;
            let service = row.get_ref(2)?.as_str_or_null()?;
            if self.policy.reject(way, "rail", service).is_some() {
                continue;
            }
            let start = net.arcs.len();
            let shape = self.shapes.get(way)?;
            let contained = row.get::<_, bool>(3)?;
            let mut inside = contained || geo::distance(point, shape.points[0]) <= radius;
            for (seq, pair) in shape.points.windows(2).enumerate() {
                let last = inside;
                inside = contained || geo::distance(point, pair[1]) <= radius;
                if !last && !inside {
                    continue;
                }
                for reverse in [false, true] {
                    if (reverse && matches!(oneway, Some("yes" | "1" | "true")))
                        || (!reverse && oneway == Some("-1"))
                    {
                        continue;
                    }
                    let (s, t) = if reverse { (1, 0) } else { (0, 1) };
                    net.add(Arc {
                        way,
                        seq,
                        reverse,
                        from: shape.nodes[seq + s].0,
                        to: shape.nodes[seq + t].0,
                        a: pair[s],
                        b: pair[t],
                    });
                }
                // Bound the work of a hint independently from the A* budget.
                // An incomplete walk must supply no evidence.
                if net.arcs.len() > MAX_ARCS {
                    return Ok(None);
                }
            }
            net.ranges.insert(way, start..net.arcs.len());
        }
        Ok(Some(net))
    }

    pub(super) fn station_links(
        &mut self,
        stops: &[Station],
        pools: &[Tracks],
        choices: &mut [Vec<Candidate>],
        diagnostics: bool,
        stats: &mut Preparation,
    ) -> Result<Vec<Value>> {
        let mut reports = vec![];
        if self.policy.mode.as_deref() != Some("rail") || self.policy.allowed.is_some() {
            return Ok(reports);
        }
        for (i, ((stop, pool), options)) in stops.iter().zip(pools).zip(choices).enumerate() {
            let change = self.railway_hints.change_at(i);
            if !stop.station || stop.stop || pool.hits.len() <= options.len() {
                continue;
            }
            let mut sides = vec![];
            if i > 0 {
                sides.push((i - 1, false, stops[i - 1].point));
            }
            if i + 1 < stops.len() {
                sides.push((i, true, stops[i + 1].point));
            }
            let approaches = |all: bool| {
                sides
                    .iter()
                    .map(|&(stage, reverse, adjacent)| {
                        let components = if all {
                            self.railway_hints.all_corridors(stage).collect()
                        } else {
                            self.railway_hints.corridors(stage).collect()
                        };
                        (
                            Approach {
                                components,
                                adjacent,
                            },
                            reverse,
                        )
                    })
                    .collect::<Vec<_>>()
            };
            let primary = approaches(false);
            let hinted = primary
                .iter()
                .filter(|(s, _)| !s.components.is_empty())
                .count();
            if hinted < sides.len()
                && (sides.len() == 1
                    || pool.hits.len() < 5
                    || !stops[i - 1].station
                    || !stops[i + 1].station)
            {
                continue;
            }
            // A line change can alter the penalty of an existing candidate.
            // Diagnostics also need the complete connected_ways list. In all
            // other cases, only look for projections that could change A*.
            let mut projections = Vec::new();
            for (index, h) in pool.hits.iter().enumerate() {
                if !change && !diagnostics {
                    if options.iter().any(|c| c.way == h.way_id) {
                        continue;
                    }
                    let (v, cut) = self.projection(h)?;
                    if cut.is_none() && options.iter().any(|c| c.v == v) {
                        continue;
                    }
                }
                projections.push((index, h));
            }
            if projections.is_empty() {
                continue;
            }
            let mut method = "direct";
            let mut ways = vec![];
            if let Some(net) = self.station_network(stop.point, RADIUS)? {
                ways = net.tracks(&projections, stop.point, &primary, false, stats);
                if ways.is_empty() && change {
                    // Parallel lines can tie or the highest-ranked pair may
                    // never actually connect. Try the other connected members.
                    let all = approaches(true);
                    if all
                        .iter()
                        .zip(&primary)
                        .any(|(a, b)| a.0.components.len() != b.0.components.len())
                    {
                        ways = net.tracks(&projections, stop.point, &all, false, stats);
                        method = "alternate_corridor";
                    }
                }
            }
            if change
                && ways.is_empty()
                && let Some(net) = self.station_network(stop.point, REJOIN_RADIUS)?
            {
                stats.extended_walks += 1;
                ways = net.tracks(&projections, stop.point, &primary, true, stats);
                method = "extended";
            }
            let initial = options.len();
            if ways.is_empty() && change {
                method = "distance_fallback";
                for h in pool.within(ENDPOINT_RADIUS_M) {
                    self.anchor(h, options)?;
                }
            } else if !ways.is_empty() {
                for &index in &ways {
                    self.anchor(&pool.hits[index], options)?;
                }
                // Favour a verified change of lines over a nearer dead end.
                // Never hide the offset, change a hard constraint or compound
                // this with a user preference.
                if change
                    && method == "direct"
                    && self.policy.preferred.is_empty()
                    && !self.policy.prefer_highspeed
                {
                    let closest = ways
                        .iter()
                        .map(|&j| pool.hits[j].offset_m)
                        .fold(f64::INFINITY, f64::min);
                    let gap =
                        (closest - pool.hits[0].offset_m).clamp(0., super::SHARED_LINE_ALLOWANCE_M);
                    for c in options
                        .iter_mut()
                        .filter(|c| ways.iter().any(|&j| pool.hits[j].way_id == c.way))
                    {
                        c.allow_gap(gap);
                    }
                }
            }
            if diagnostics {
                reports.push(json!({"stop_index":i+1,"name":stop.name,
                    "sides":sides.len(),"relation_sides":hinted,"method":method,
                    "connected_ways":ways.iter().map(|&k|pool.hits[k].way_id).collect::<Vec<_>>(),
                    "added_ways":options[initial..].iter().map(|c|c.way).collect::<Vec<_>>() }));
            }
        }
        Ok(reports)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arc(way: i64, from: i64, to: i64, a: f64, b: f64) -> Arc {
        Arc {
            way,
            seq: 0,
            reverse: false,
            from,
            to,
            a: [0., a],
            b: [0., b],
        }
    }

    #[test]
    fn a_shared_platform_needs_the_same_directed_track_on_both_walks() {
        let mut net = Network::default();
        net.add(arc(1, 1, 2, -0.02, -0.001));
        net.add(arc(2, 2, 3, -0.001, 0.001));
        net.add(arc(3, 3, 4, 0.001, 0.02));
        // Opposing one-way, same geometry on a separate level, and a branch
        // that would require an immediate reversal at 2.
        net.add(arc(4, 3, 2, 0.001, -0.001));
        net.add(arc(5, 20, 30, -0.001, 0.001));
        net.add(arc(6, 2, 5, -0.001, -0.003));
        let all = (0..net.arcs.len()).map(|i| (i, i)).collect::<Vec<_>>();
        let arrived = net.walk(&all, false, |a| a.way == 1);
        let departing = net.walk(&all, true, |a| a.way == 3);
        assert_eq!(arrived, [true, true, true, false, false, false]);
        assert_eq!(departing, [true, true, true, false, false, false]);
        // Entering the same point from an unrelated branch does not prove
        // that the two directions can be concatenated.
        assert!(!net.walk(&[(0, 1)], false, |a| a.way == 4)[1]);
    }

    #[test]
    fn station_walk_stops_at_the_first_witness_and_ignores_other_tracks() {
        let mut net = Network::default();
        for i in 0..5 {
            net.add(arc(i, i, i + 1, i as f64, (i + 1) as f64));
        }
        net.add(arc(10, 10, 11, 2., 3.));
        // A local check only needs to look one segment to each side.
        for (reverse, seed) in [(false, 1), (true, 3)] {
            let mut seen = vec![];
            let reached = net.walk(&[(0, 2)], reverse, |a| {
                seen.push(a.way);
                a.way == seed
            });
            assert_eq!(seen, [2, seed]);
            assert!(reached[2]);
            assert!(!reached[5]);
        }
    }
}
