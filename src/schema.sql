PRAGMA application_id = 0x5241494c;
PRAGMA user_version = 3;

CREATE TABLE metadata (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE nodes (id INTEGER PRIMARY KEY, lat_e7 INTEGER NOT NULL, lon_e7 INTEGER NOT NULL);
CREATE TABLE ways (
    id INTEGER PRIMARY KEY, name TEXT, ref TEXT, mode TEXT NOT NULL, service TEXT,
    oneway TEXT, highspeed TEXT, usage TEXT, maxspeed TEXT, operator TEXT, labels INTEGER,
    colour TEXT
);
CREATE TABLE way_nodes (
    way_id INTEGER, seq INTEGER, node_id INTEGER NOT NULL, junction INTEGER NOT NULL,
    PRIMARY KEY (way_id,seq)
) WITHOUT ROWID;
-- The A* inner loop reads a single index range per expanded vertex.
-- Duplicate only the destination and filtering fields, never the geometry.
CREATE TABLE edges (
    src INTEGER, way_id INTEGER, a INTEGER, b INTEGER, dst INTEGER NOT NULL,
    meters REAL NOT NULL, lat_e7 INTEGER, lon_e7 INTEGER,
    mode TEXT, service TEXT, highspeed INTEGER,
    PRIMARY KEY (src,way_id,a,b)
) WITHOUT ROWID;
CREATE VIRTUAL TABLE way_bounds USING rtree(id,min_lat,max_lat,min_lon,max_lon);

CREATE TABLE stations (
    id INTEGER PRIMARY KEY, osm_id TEXT UNIQUE NOT NULL, name TEXT NOT NULL,
    lat REAL NOT NULL, lon REAL NOT NULL, area INTEGER, station INTEGER, stop INTEGER, labels INTEGER
);
CREATE VIRTUAL TABLE station_bounds USING rtree(id,min_lat,max_lat,min_lon,max_lon);
CREATE TABLE relations (
    id INTEGER PRIMARY KEY, name TEXT, ref TEXT, type TEXT, route TEXT, labels INTEGER,
    colour TEXT, origin TEXT, destination TEXT
);
CREATE TABLE members (
    relation_id INTEGER, seq INTEGER, kind TEXT, member_id INTEGER, role TEXT,
    PRIMARY KEY(relation_id,seq)
) WITHOUT ROWID;

-- Many platforms and ways share a name set. Store the translated strings once per set.
CREATE TABLE labels (group_id INTEGER, seq INTEGER, tag TEXT, value TEXT, folded TEXT,
    PRIMARY KEY(group_id,seq)) WITHOUT ROWID;
