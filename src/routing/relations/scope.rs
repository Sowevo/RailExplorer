//! Physical components of one railway, independent of traversal direction.
//! The directed search is still responsible for checking each actual move.
use super::super::Policy;
use anyhow::Result;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// Load only railways encountered at both ends of a stage. The index marks
/// every shared node as a junction, including the interior of long ways.
/// UNION handles repeated child relations and cycles without a depth limit.
pub(super) fn components(
    db: &Connection,
    policy: &Policy,
    relation: i64,
    groups: &mut Vec<HashSet<i64>>,
) -> Result<HashMap<i64, usize>> {
    // An uncorrelated IN deduplicates repeated ways across child relations
    // and reads shape ranges in primary-key order.
    let mut stmt = db.prepare_cached(
        "WITH RECURSIVE tree(id) AS (
             SELECT ?1 UNION SELECT m.member_id FROM tree t
             JOIN members m ON m.relation_id=t.id WHERE m.kind='r')
         SELECT w.id,w.service,n.node_id FROM ways w
         CROSS JOIN way_nodes n ON n.way_id=w.id
         WHERE w.id IN (SELECT m.member_id FROM tree t
              CROSS JOIN members m ON m.relation_id=t.id WHERE m.kind='w')
         AND w.mode='rail' AND n.junction=1",
    )?;
    let mut rows = stmt.query([relation])?;
    // Union members as they stream from SQLite. Dense indices avoid an
    // adjacency allocation per way, and repeated members are idempotent.
    let mut parent = Vec::new();
    let mut by_way = HashMap::new();
    let mut nodes = HashMap::new();
    while let Some(row) = rows.next()? {
        let way = row.get(0)?;
        let service = row.get_ref(1)?.as_str_or_null()?;
        if policy.reject(way, "rail", service).is_some() {
            continue;
        }
        let i = *by_way.entry(way).or_insert_with(|| {
            let index = parent.len();
            parent.push(index);
            index
        });
        if let Some(other) = nodes.insert(row.get::<_, i64>(2)?, i) {
            let a = root(&mut parent, i);
            let b = root(&mut parent, other);
            parent[a] = b;
        }
    }
    // Resolve component ids in insertion order, not hash iteration order.
    let mut ids = vec![usize::MAX; parent.len()];
    for i in 0..parent.len() {
        let r = root(&mut parent, i);
        if ids[r] == usize::MAX {
            ids[r] = groups.len();
            groups.push(HashSet::new());
        }
        ids[i] = ids[r];
    }
    for (&way, i) in &mut by_way {
        *i = ids[*i];
        groups[*i].insert(way);
    }
    Ok(by_way)
}
