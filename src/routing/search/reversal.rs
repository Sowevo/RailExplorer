//! Match a departure against the actual incoming edges. A turn is only
//! possible at a stop. No other state needs a copy of the approach path.
use super::State;
use crate::routing::{BACKTRACK_LIMIT_M, Span};

#[derive(Clone, Copy, Debug)]
pub(super) struct Retrace {
    meters: f64,
    // Next incoming edge to compare, walking back in the immutable arena.
    cursor: usize,
}

impl Retrace {
    // Track the physical overlap even when turns are free. Only the first
    // reversed edge starts a new turn, regardless of the number of ways.
    pub fn advance(
        active: Option<Self>,
        arena: &[State],
        state: State,
        edge: Span,
        meters: f64,
    ) -> (Option<Self>, bool) {
        if state.edge.is_none()
            && let Some(id) = state.prev
            && arena[id].edge.is_some_and(|e| e.reverses(edge))
        {
            return (Some(Self { meters, cursor: id }), true);
        }
        let Some(mut run) = active else {
            return (None, false);
        };
        let arrival = arena[run.cursor];
        let Some(mut prev) = arrival.prev else {
            return (None, false);
        };
        if arena[prev].edge.is_none() {
            // Stop markers are zero-length. Never look through the start
            // of the leg or through an earlier change of direction.
            let Some(id) = arena[prev].prev else {
                return (None, false);
            };
            if arena[id].edge.unwrap().reverses(arrival.edge.unwrap()) {
                return (None, false);
            }
            prev = id;
        }
        if !arena[prev].edge.is_some_and(|e| e.reverses(edge)) {
            return (None, false);
        }
        run.cursor = prev;
        run.meters += meters;
        (Some(run), false)
    }

    // A local repair can start in the middle of an overlap. Its copied
    // prefix is ordered and has indices relative to the new arena.
    pub fn replay(prefix: &[State]) -> Option<Self> {
        let mut run = None;
        for (a, b) in prefix.iter().zip(prefix.iter().skip(1)) {
            if let Some(edge) = b.edge {
                run = Self::advance(run, prefix, *a, edge, b.meters - a.meters).0;
            }
        }
        run
    }

    pub fn exceeds(self) -> bool {
        self.meters > BACKTRACK_LIMIT_M
    }
}
