-- Read-only review list, never a source of automatic edits. Look for a
-- short chain pointing the opposite way to the tracks on BOTH sides.
-- Count ALL edges (including station and service tracks) to exclude
-- switches, bidirectional sections and genuine branching junctions.
WITH RECURSIVE
degree AS MATERIALIZED (
    SELECT node, sum(outgoing) AS outs, count(*) - sum(outgoing) AS ins
    FROM (
        SELECT src AS node, 1 AS outgoing FROM edges
        UNION ALL SELECT dst, 0 FROM edges
    ) GROUP BY node
),
chain(start, node, mode, name, ref, first_way, last_way, ways, meters, hops) AS (
    SELECT e.src, e.dst, w.mode, w.name, w.ref, w.id, w.id, cast(w.id AS TEXT), e.meters, 1
    FROM degree d JOIN edges e ON e.src=d.node JOIN ways w ON w.id=e.way_id
    WHERE d.outs=2 AND d.ins=0 AND e.meters<=100 AND w.service IS NULL
      AND coalesce(w.name,w.ref) IS NOT NULL
    UNION ALL
    SELECT c.start, e.dst, c.mode, c.name, c.ref, c.first_way, w.id,
           CASE WHEN c.last_way=w.id THEN c.ways ELSE c.ways||','||w.id END,
           c.meters+e.meters, c.hops+1
    FROM chain c JOIN degree d ON d.node=c.node
    JOIN edges e ON e.src=c.node JOIN ways w ON w.id=e.way_id
    WHERE d.outs=1 AND d.ins=1 AND c.hops<8 AND c.meters+e.meters<=100
      AND w.service IS NULL AND w.mode=c.mode AND w.name IS c.name AND w.ref IS c.ref
),
gaps AS MATERIALIZED (
    SELECT c.* FROM chain c JOIN degree d ON d.node=c.node
    WHERE d.outs=0 AND d.ins=2
)
SELECT g.mode, g.name, g.ref, round(g.meters,2) AS meters, g.ways AS suspect_ways,
       i.way_id AS incoming_way, o.way_id AS outgoing_way,
       n.lat_e7/1e7 AS lat, n.lon_e7/1e7 AS lon
FROM gaps g JOIN nodes n ON n.id=g.node
JOIN edges i ON i.dst=g.node AND i.way_id<>g.last_way
JOIN edges o ON o.src=g.start AND o.way_id<>g.first_way
JOIN ways a ON a.id=i.way_id JOIN ways b ON b.id=o.way_id
WHERE a.mode=g.mode AND b.mode=g.mode AND a.service IS NULL AND b.service IS NULL
  AND a.name IS g.name AND b.name IS g.name AND a.ref IS g.ref AND b.ref IS g.ref
ORDER BY g.name, g.start, g.node;
