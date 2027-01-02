//! Local switch geometry. A junction's exit options depend on which side
//! the train arrived from. The endpoints of a long edge need not be close
//! to its tangent, so use the adjacent shape points at the switch.
use super::{Edge, Point, Span, State, Vertex, geo};
use anyhow::Result;
use rusqlite::Connection;
use std::{
    collections::{HashMap, hash_map::Entry},
    f64::consts::{FRAC_PI_2, PI},
};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct Side {
    way: i64,
    seq: i64,
}

impl Side {
    // Projection cuts may be fractional indices. Even when two cuts fall
    // between the same two nodes, the original segment has the same bearing.
    fn at(way: i64, at: f64, toward: f64) -> Self {
        let seq = if toward > at {
            at.floor() + 1.
        } else {
            at.ceil() - 1.
        };
        Self {
            way,
            seq: seq as i64,
        }
    }

    fn point(self, db: &Connection) -> Result<Point> {
        let xy = db
            .prepare_cached(
                "SELECT lat_e7,lon_e7 FROM way_nodes JOIN nodes ON nodes.id=node_id
             WHERE way_id=? AND seq=?",
            )?
            .query_row((self.way, self.seq), |r| Ok([r.get(0)?, r.get(1)?]))?;
        Ok(geo::degrees(xy))
    }
}

impl State {
    pub(super) fn approach(&self) -> (Vertex, Option<Side>, bool) {
        (
            self.v,
            self.edge.map(|e| Side::at(e.way_id, e.span[1], e.span[0])),
            self.on_service,
        )
    }
}

fn lon(d: f64) -> f64 {
    if d.abs() > 180. {
        d - 360. * d.signum()
    } else {
        d
    }
}

pub(super) fn reverses_course(a: Point, b: Point, c: Point) -> bool {
    let cos = b[0].to_radians().cos();
    (b[0] - a[0]) * (c[0] - b[0]) + lon(b[1] - a[1]) * lon(c[1] - b[1]) * cos * cos < 0.
}

#[derive(Default)]
pub(super) struct Turns {
    adjacent: HashMap<Side, Point>,
    branches: HashMap<(Vertex, Side), Branch>,
}

impl Turns {
    fn adjacent(&mut self, db: &Connection, side: Side) -> Result<Point> {
        Ok(*match self.adjacent.entry(side) {
            Entry::Occupied(p) => p.into_mut(),
            Entry::Vacant(p) => p.insert(side.point(db)?),
        })
    }

    pub(super) fn blocked(&mut self, db: &Connection, state: State, next: Span) -> Result<bool> {
        // Only an explicit stop resets the incoming direction. The existing
        // via reversal check still enforces its independent distance limit.
        let Some(prev) = state.edge else {
            return Ok(false);
        };
        if prev.way_id == next.way_id && prev.span[1] == next.span[0] {
            return Ok((prev.span[1] - prev.span[0]) * (next.span[1] - next.span[0]) < 0.);
        }
        let a = Side::at(prev.way_id, prev.span[1], prev.span[0]);
        let b = Side::at(next.way_id, next.span[0], next.span[1]);
        Ok(reverses_course(
            self.adjacent(db, a)?,
            state.point,
            self.adjacent(db, b)?,
        ))
    }
}

// Like the map's branch recommendations, compare up to 30 m of each
// track on either side of the junction. Stop at the edge's actual cut:
// looking past the next switch would assume a route we haven't taken.
#[derive(Clone)]
struct Branch {
    bearing: Option<f64>,
    service: bool,
    name: String,
}

impl Branch {
    fn read(db: &Connection, origin: Point, way: i64, from: f64, to: f64) -> Result<Self> {
        let mut stmt = db.prepare_cached(if to > from {
            "SELECT lat_e7, lon_e7, name, service, seq
             FROM way_nodes JOIN nodes ON nodes.id=node_id JOIN ways ON ways.id=way_id
             WHERE way_id=?1 AND seq>?2 AND seq<=?3 ORDER BY seq"
        } else {
            "SELECT lat_e7, lon_e7, name, service, seq
             FROM way_nodes JOIN nodes ON nodes.id=node_id JOIN ways ON ways.id=way_id
             WHERE way_id=?1 AND seq<?2 AND seq>=?3 ORDER BY seq DESC"
        })?;
        let end = if to > from { to.ceil() } else { to.floor() };
        let mut rows = stmt.query((way, from, end))?;
        let mut branch = Self {
            bearing: None,
            service: false,
            name: String::new(),
        };
        let mut remaining = 30.;
        let lon_scale = origin[0].to_radians().cos();
        let mut last = [0., 0.];
        let mut pos = from;
        while let Some(row) = rows.next()? {
            if pos == from {
                branch.name = row.get::<_, Option<String>>(2)?.unwrap_or_default();
                branch.service = row.get_ref(3)?.as_str_or_null()?.is_some();
            }
            let p = geo::degrees([row.get(0)?, row.get(1)?]);
            let seq = row.get::<_, f64>(4)?;
            let dx = lon(p[1] - origin[1]) * lon_scale * 111_195. - last[0];
            let dy = (p[0] - origin[0]) * 111_195. - last[1];
            let length = dx.hypot(dy);
            let fraction = ((to - pos) / (seq - pos)).min(1.).min(remaining / length);
            last[0] += dx * fraction;
            last[1] += dy * fraction;
            remaining -= length;
            if remaining <= 0. || seq == end {
                break;
            }
            pos = seq;
        }
        if last != [0., 0.] {
            branch.bearing = Some(last[1].atan2(last[0]));
        }
        Ok(branch)
    }

    fn rank(&self, next: &Self) -> Option<(bool, bool, f64)> {
        // Both bearings point out from the switch. Opposite vectors are straight ahead.
        let angle = (PI - (self.bearing? - next.bearing?).abs()).abs();
        (angle < FRAC_PI_2).then_some((
            !self.service && next.service,
            self.name.is_empty() || self.name != next.name,
            angle,
        ))
    }
}

impl Turns {
    fn branch(
        &mut self,
        db: &Connection,
        s: State,
        way: i64,
        [from, to]: [f64; 2],
    ) -> Result<&Branch> {
        let key = (s.v, Side::at(way, from, to));
        Ok(match self.branches.entry(key) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => e.insert(Branch::read(db, s.point, way, from, to)?),
        })
    }

    pub(super) fn recommend(
        &mut self,
        db: &Connection,
        s: State,
        exits: &[Edge],
    ) -> Result<Option<usize>> {
        let Some(prev) = s.edge else { return Ok(None) };
        let [a, b] = prev.span;
        let approach = self.branch(db, s, prev.way_id, [b, a])?.clone();
        let mut best = None;
        let mut second = None;
        for (index, edge) in exits.iter().enumerate() {
            let next = edge.section;
            let Some(rank) = approach.rank(self.branch(db, s, next.way_id, next.span)?) else {
                continue;
            };
            if best.is_none_or(|(r, _)| rank < r) {
                second = best.map(|(r, _)| r);
                best = Some((rank, index));
            } else if second.is_none_or(|r| rank < r) {
                second = Some(rank);
            }
        }
        Ok(best.and_then(|((service, name, angle), index)| {
            let tied = second
                .is_some_and(|(s, n, a)| (s, n) == (service, name) && (a - angle).abs() < 1e-6);
            (!tied).then_some(index)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_samples_both_directions_without_looking_past_a_cut() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../schema.sql")).unwrap();
        // One metre of noisy geometry at the switch points up and to the
        // right. The track straightens out, then turns sharply after 30 m.
        db.execute_batch(
            "INSERT INTO nodes VALUES (1,0,-10000),(2,0,0),(3,100,100),(4,0,3500),(5,7000,3500),
                                      (6,1000,8000);
             INSERT INTO ways(id,name,mode) VALUES (1,'A','rail'),(2,'A','rail'),(3,'A','rail');
             INSERT INTO way_nodes VALUES (1,0,1,1),(1,1,2,1),
                                          (2,3,2,1),(2,2,3,0),(2,1,4,0),(2,0,5,1),
                                          (3,0,2,1),(3,1,6,1);",
        )
        .unwrap();
        let approach = State {
            v: Vertex::Node(2),
            point: [0., 0.],
            meters: 111.,
            cost: 111.,
            prev: None,
            on_service: false,
            edge: Some(Span {
                way_id: 1,
                span: [0., 1.],
            }),
        };
        let exit = |way_id, span| Edge {
            to: Vertex::Node(5),
            point: [0., 0.0007],
            meters: 78.,
            cost: 78.,
            service: false,
            section: Span { way_id, span },
        };
        let a = exit(2, [3., 0.]);
        let b = exit(3, [0., 1.]);
        let mut t = Turns::default();
        assert!(!t.blocked(&db, approach, a.section).unwrap());
        assert!(!t.blocked(&db, approach, b.section).unwrap());
        assert_eq!(t.recommend(&db, approach, &[b, a]).unwrap(), Some(1));
        assert_eq!(t.recommend(&db, approach, &[a, a]).unwrap(), None);
        // A new projection inside the first metre clips the noisy edge.
        let clipped = exit(2, [3., 2.5]);
        assert_eq!(
            Turns::default()
                .recommend(&db, approach, &[b, clipped])
                .unwrap(),
            Some(0)
        );
    }

    #[test]
    fn switch_ranking_prefers_main_track_then_same_name_then_angle() {
        let branch = |name: &str, service, angle| Branch {
            bearing: Some(angle),
            service,
            name: name.to_owned(),
        };
        let prev = branch("A", false, PI);
        let rank = |name, service, angle| prev.rank(&branch(name, service, angle)).unwrap();
        assert!(rank("B", false, 0.4) < rank("A", true, 0.));
        assert!(rank("A", false, 0.4) < rank("B", false, 0.));
        assert!(rank("A", false, 0.1) < rank("A", false, 0.4));
        assert!(prev.rank(&branch("A", false, FRAC_PI_2)).is_none());
    }
}
