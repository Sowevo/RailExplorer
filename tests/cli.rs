//! The fixture is a synthetic network, never downloaded at test time.
//! Its human readable source is fixtures/network.osm.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

struct Fixture {
    root: tempfile::TempDir,
    db: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let db = root.path().join("rail.db");
        let f = Self { root, db };
        let info = f.ok(&["index", "tests/fixtures/network.osm.pbf"]);
        assert_eq!(info["index_format"], 3);
        assert_eq!(info["counts"]["ways"], 7);
        assert_eq!(info["counts"]["edges"], 15);
        f
    }
    fn call(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rail"));
        c.args(args).arg("--offline").arg("--db").arg(&self.db);
        c
    }
    fn run(&self, args: &[&str], expected: i32) -> Value {
        let output = self.call(args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected),
            "args={args:?} {output:?}"
        );
        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(v["ok"], expected == 0);
        v
    }
    fn ok(&self, args: &[&str]) -> Value {
        self.run(args, 0)
    }
    fn fail(&self, args: &[&str], code: &str) {
        assert_eq!(self.run(args, 1)["code"], code)
    }
}

#[test]
fn single_file_is_portable_and_must_not_be_overwritten() {
    let mut f = Fixture::new();
    assert_eq!(fs::read_dir(f.root.path()).unwrap().count(), 1);
    let copy = tempfile::tempdir().unwrap();
    let new = copy.path().join("test.db");
    fs::copy(&f.db, &new).unwrap();
    f.db = new;
    let bytes = fs::read(&f.db).unwrap();
    f.ok(&["validate"]);
    f.fail(&["index", "tests/fixtures/network.osm.pbf"], "error");
    assert_eq!(fs::read(&f.db).unwrap(), bytes);
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute("UPDATE edges SET dst=-9", []).unwrap();
    f.fail(&["validate"], "error");
    db.execute_batch("PRAGMA user_version=2").unwrap();
    f.fail(&["info"], "error");
}

#[test]
fn invalid_source_does_not_publish_a_database() {
    let dir = tempfile::tempdir().unwrap();
    let f = Fixture {
        db: dir.path().join("broken.db"),
        root: dir,
    };
    f.fail(&["index", "tests/fixtures/network.osm"], "error");
    assert!(!f.db.exists());
    f.fail(&["info"], "missing_index");
}

#[test]
fn names_areas_and_line_constraints() {
    let f = Fixture::new();
    let s = f.ok(&["station", "Start", "--lang", "en-GB"]);
    assert_eq!(s["results"][0]["display_name"], "Start");
    assert_eq!(s["results"][0]["id"], "n1");
    let x = f.ok(&["line", "れーる"]);
    assert_eq!(x["results"][0]["matched_tag"], "name:ja");
    f.fail(
        &["route", "--from", "Twin", "--to", "End"],
        "ambiguous_station",
    );
    for q in [
        "007",
        "ref:007",
        "Express",
        "name:Express",
        "r200",
        "r201",
        "レール",
    ] {
        let r = f.ok(&[
            "route",
            "--from",
            "Start",
            "--to",
            "n4",
            "--line",
            q,
            "--details",
        ]);
        assert_eq!(r["legs"][0]["way_count"], 2);
        assert_eq!(r["distance_m"], 2245.9);
    }
    f.fail(
        &["route", "--from", "Start", "--to", "End", "--line", "7"],
        "line_not_found",
    );
    f.fail(
        &["route", "--from", "Start", "--to", "End", "--line", "r1234"],
        "line_not_found",
    );
    let near = f.ok(&["nearby", "--point", "Hub", "--radius", "5"]);
    assert_eq!(near["total"], 1);
    assert_eq!(near["results"][0]["way_id"], 103);
}

#[test]
fn projections_do_not_jump_between_parallel_or_crossing_rails() {
    let f = Fixture::new();
    let r = f.ok(&[
        "route",
        "--from",
        "Start",
        "--via",
        "Hub",
        "--to",
        "End",
        "--details",
    ]);
    let l = &r["legs"][0];
    assert_eq!(l["stations"][1]["nearest_way_id"], 103);
    assert_eq!(l["stations"][1]["way_id"], 100);
    assert_eq!(l["path"][0]["span"][1], l["path"][1]["span"][0]);
    assert_eq!(l["distance_m"], 2245.9);
    f.fail(
        &["route", "--from", "Start", "--to", "0.01,0.005"],
        "no_path",
    );
    f.fail(&["route", "--from", "End", "--to", "Middle"], "no_path");
    f.fail(&["route", "--from", "Start", "--to", "Start"], "same_point");
    f.fail(
        &["route", "--from", "-100,0", "--to", "End"],
        "invalid_coordinate",
    );
    f.fail(&["route", "--from", "0,1", "--to", "End"], "no_track");
}

#[test]
fn reverse_oneway_and_multiple_cuts_on_the_same_edge() {
    let f = Fixture::new();
    let r = f.ok(&[
        "route",
        "--from=-0.005,0.005",
        "--via",
        "0,0.005",
        "--to",
        "0.005,0.005",
        "--line",
        "w102",
        "--details",
    ]);
    let path = &r["legs"][0]["path"];
    for (i, expected) in [[0.75, 0.5], [0.5, 0.25]].iter().enumerate() {
        for (j, p) in expected.iter().enumerate() {
            assert!((path[i]["span"][j].as_f64().unwrap() - p).abs() < 1e-12);
        }
    }
    assert_eq!(path[0]["span"][1], path[1]["span"][0]);
    assert_eq!(r["distance_m"], 1111.9);
    f.fail(
        &[
            "route",
            "--from",
            "0.005,0.005",
            "--to=-0.005,0.005",
            "--line",
            "w102",
        ],
        "no_path",
    );
}
#[test]
fn a_preference_does_not_change_reported_length() {
    let f = Fixture::new();
    for args in [
        &["--prefer-line", "w104"][..],
        &["--avoid-line", "w101"],
        &["--prefer-highspeed"],
    ] {
        let mut a = vec!["route", "--from", "Middle", "--to", "End", "--details"];
        a.extend(args);
        let r = f.ok(&a);
        assert_eq!(r["legs"][0]["path"][0]["way_id"], 104);
        assert_eq!(r["distance_m"], 1134.);
    }
}
#[test]
fn build_keeps_transfers_separate_and_uses_original_colours() {
    let f = Fixture::new();
    let spec = f.root.path().join("journey.json");
    fs::write(
        &spec,
        json!({"title":"A & B","legs":[
        {"from":"起点","to":"End","line":"r201"},
        {"from":[0.0002,0.01],"to":[0.0002,0.02],"line":"w103"}]})
        .to_string(),
    )
    .unwrap();
    for ext in ["kml", "gpx", "geojson"] {
        let path = f.root.path().join(format!("tracks.{ext}"));
        let args = [
            "build",
            spec.to_str().unwrap(),
            "-o",
            path.to_str().unwrap(),
        ];
        let result = f.ok(&args);
        for leg in result["legs"].as_array().unwrap() {
            assert_eq!(leg["segments"].as_array().unwrap().len(), 1);
            assert_eq!(leg["segments"][0]["distance_m"], leg["distance_m"]);
            assert_eq!(leg["segments"][0]["time_scope"], "unknown");
        }
        let data = fs::read_to_string(&path).unwrap();
        match ext {
            "kml" => {
                assert_eq!(data.matches("<LineString>").count(), 3);
                for s in [
                    "A &amp; B",
                    "ff563412",
                    "ffccbbaa",
                    "ffad448e",
                    "0.005,0.001,0",
                ] {
                    assert!(data.contains(s), "{data}")
                }
            }
            "gpx" => {
                assert_eq!(data.matches("<trkseg>").count(), 2);
                assert!(!data.contains("<time>"))
            }
            _ => {
                let geo: Value = serde_json::from_str(&data).unwrap();
                assert_eq!(geo["features"].as_array().unwrap().len(), 2);
                assert_eq!(
                    geo["features"][0]["geometry"]["coordinates"][1],
                    json!([0.005, 0.001])
                );
            }
        }
        f.fail(&args, "error");
        assert_eq!(fs::read_to_string(&path).unwrap(), data);
    }
}
#[test]
fn batch_preserves_row_numbers_and_continues_on_failure() {
    let f = Fixture::new();
    let mut child = f
        .call(&["batch", "--summary"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"\ninvalid\n{\"from\":\"Start\",\"to\":\"End\"}\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let rows: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["row"], 2);
    assert_eq!(rows[0]["ok"], false);
    assert_eq!(rows[1]["row"], 3);
    assert_eq!(rows[1]["ok"], true);
    assert!(rows[1]["legs"][0].get("stations").is_none());
    assert_eq!(rows[1]["legs"][0]["segments"][0]["time_scope"], "unknown");
}

#[test]
fn identical_geometry_keeps_the_first_expanded_way() {
    let f = Fixture::new();
    let out = f.ok(&["route", "--from", "1,0", "--to", "1,0.03", "--details"]);
    assert_eq!(
        out["legs"][0]["path"],
        json!([{"way_id":2000,"span":[0.0,3.0]}])
    );
}

#[test]
fn stop_area_alias_wins_over_same_text_in_another_language() {
    let f = Fixture::new();
    let out = f.ok(&["route", "--from", "Start", "--to", "End"]);
    let origin = &out["legs"][0]["stations"][0];
    assert_eq!(origin["matched_tag"], "name:en");
    assert_eq!(origin["stop_area"], 202);
}

#[test]
fn standalone_index_is_readable_by_rail() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("snapshot.db");
    let result = Command::new(env!("CARGO_BIN_EXE_rail-index"))
        .args(["tests/fixtures/network.osm.pbf", "--region", "test", "--db"])
        .arg(&db)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let f = Fixture { root, db };
    assert_eq!(f.ok(&["info"])["region"], "test");
    f.fail(&["info", "--region", "china"], "error");
}

#[test]
fn diagnostics_include_process_peak_only_when_requested() {
    let f = Fixture::new();
    let mut args = vec!["route", "--from", "Start", "--to", "End"];
    assert!(f.ok(&args).get("diagnostics").is_none());
    args.push("--diagnostics");
    let out = f.ok(&args);
    let report = &out["diagnostics"];
    assert!(report["elapsed_ms"].is_number());
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    assert!(report["process_peak_mib"].as_f64().unwrap() > 0.0);
    assert!(out["legs"][0]["diagnostics"]["search_ms"].is_number());
}

// At Hub the nearest track is a disconnected parallel line. The usable
// through track has no name to match against either neighbour and is 82 m away.
fn isolated_platform() -> Fixture {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute_batch(
        "UPDATE stations SET lat=0.00074, lon=0.012 WHERE osm_id='n9';
         UPDATE nodes SET lat_e7=7500 WHERE id IN (7,8);
         UPDATE way_bounds SET min_lat=0.00075, max_lat=0.00075 WHERE id=103;
         UPDATE edges SET lat_e7=7500 WHERE way_id=103;
         UPDATE ways SET name=NULL WHERE id=101;",
    )
    .unwrap();
    f
}

#[test]
fn retry_rebuilds_the_continuous_leg_and_respects_exclusions() {
    let f = isolated_platform();
    let mut args = vec![
        "route",
        "--from",
        "Start",
        "--via",
        "Hub",
        "--to",
        "End",
        "--avoid-line",
        "w104",
        "--details",
        "--diagnostics",
    ];
    let r = f.ok(&args);
    let l = &r["legs"][0];
    assert_eq!(l["diagnostics"]["attempts"], 2);
    assert_eq!(l["diagnostics"]["retry_segment"], 1);
    assert!(l["diagnostics"]["reversal_retry"].is_null());
    assert_eq!(l["stations"][1]["nearest_way_id"], 103);
    assert_eq!(l["stations"][1]["way_id"], 101);
    assert_eq!(l["path"][1]["span"][1], l["path"][2]["span"][0]);
    assert_eq!(l["distance_m"], 2245.9);

    args.extend(["--avoid-line", "w101"]);
    let r = f.run(&args, 1);
    assert_eq!(r["code"], "no_path");
    // On retry Hub can be reached via w100, but the remaining track at
    // End (w103) is disconnected from that projection.
    assert_eq!(r["diagnostics"]["retry_segment"], 1);
    assert_eq!(r["segment"], 2);
    assert_eq!(r["reason"], "disconnected_candidates");
    // Both passes must start with the same shortlist and may expand it
    // once. Neither may inherit an exclusion-bypassing projection.
    let diag = &r["diagnostics"];
    let retry = &diag["reversal_retry"];
    assert_eq!(retry["reason"], "failure");
    assert!(retry["first_turns"].is_null());
    assert_eq!(retry["first_attempts"], 2);
    assert_eq!(diag["attempts"], 2);
    let first = retry["first_expanded_states"].as_u64().unwrap();
    let total = diag["expanded_states"].as_u64().unwrap();
    assert!(first > 0 && first < total);
    assert_eq!(
        diag["expanded_by_segment"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_u64().unwrap())
            .sum::<u64>(),
        total,
    );
}

#[test]
fn preferred_members_join_the_first_search_without_locking_the_route() {
    let f = isolated_platform();
    for selector in ["r200", "007", "Express", "w101"] {
        let r = f.ok(&[
            "route",
            "--from",
            "Start",
            "--via",
            "Hub",
            "--to",
            "End",
            "--prefer-line",
            selector,
            "--diagnostics",
        ]);
        let l = &r["legs"][0];
        assert_eq!(l["diagnostics"]["attempts"], 1);
        assert_eq!(l["stations"][1]["way_id"], 101);
        assert_eq!(l["stations"][0]["way_id"], 100);
    }
    // Exact coordinates remain pinned even with a preference and a retry.
    f.fail(
        &[
            "route",
            "--from",
            "0.00075,0.012",
            "--to",
            "End",
            "--prefer-line",
            "w101",
        ],
        "no_path",
    );
}

#[test]
fn strict_line_rejection_explains_the_missing_station() {
    let f = Fixture::new();
    let mut args = vec!["route", "--from", "Hub", "--to", "Start", "--line", "w103"];
    let out = f.run(&args, 1);
    assert!(out.get("diagnostics").is_none());
    args.push("--diagnostics");
    let out = f.run(&args, 1);
    assert_eq!(out["code"], "no_track");
    assert_eq!(out["stop_index"], 2);
    assert_eq!(out["radius_m"], 500.);
    assert_eq!(out["diagnostics"]["expanded_states"], 0);
    assert!(out["diagnostics"]["reversal_retry"].is_null());
    assert_eq!(out["diagnostics"]["candidates"][1], json!([]));
    let rejected = &out["diagnostics"]["selection"][1]["rejected"][0];
    assert_eq!(rejected["reason"], "line");
    assert_eq!(rejected["way_id"], 100);
}

#[test]
fn a_pruned_branch_alone_does_not_prove_a_detour() {
    let f = Fixture::new();
    // Stretch the only branch out of Start beyond the segment budget.
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute("UPDATE edges SET meters=30000 WHERE way_id=100", [])
        .unwrap();
    let r = f.run(
        &[
            "route",
            "--from",
            "Start",
            "--to",
            "Middle",
            "--diagnostics",
        ],
        1,
    );
    assert_eq!(r["code"], "detour_limit");
    assert_eq!(r["witness_m"], 30000.);
    assert!(r["limit_m"].as_f64().unwrap() < 30000.);
    let r = f.run(
        &[
            "route",
            "--from",
            "Start",
            "--to",
            "0.01,0.005",
            "--diagnostics",
        ],
        1,
    );
    assert_eq!(r["code"], "no_path");
    assert_eq!(r["reason"], "disconnected_candidates");
    assert!(r["diagnostics"]["distance_pruned"].as_u64().unwrap() > 0);
    assert!(r.get("witness_m").is_none());
}

#[test]
fn adjacent_stations_share_a_line_outside_both_nearest_shortlists() {
    let f = isolated_platform();
    // Both markers sit next to different dead ends. Connect their outlying
    // main tracks by name, with no preference or hard lock from the caller.
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute_batch(
        "UPDATE ways SET name='Main' WHERE id=101;
         UPDATE stations SET lat=0.00145, lon=0.00502 WHERE osm_id='n1';",
    )
    .unwrap();
    let r = f.ok(&[
        "route",
        "--from",
        "Start",
        "--to",
        "Hub",
        "--avoid-line",
        "w104",
        "--diagnostics",
    ]);
    let leg = &r["legs"][0];
    assert_eq!(leg["diagnostics"]["attempts"], 1);
    assert_eq!(leg["stations"][0]["nearest_way_id"], 102);
    assert_eq!(leg["stations"][0]["way_id"], 100);
    assert_eq!(leg["stations"][1]["nearest_way_id"], 103);
    assert_eq!(leg["stations"][1]["way_id"], 101);
    assert_eq!(leg["lines"][0]["percentage"], 100.);
}

#[test]
fn way_only_railway_can_prefer_a_more_distant_station_track() {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    // The station is 22 m from w104 and 133 m from the more direct w101.
    // Both are reachable. The train service r200 must not bias the choice.
    db.execute_batch(
        "UPDATE stations SET lat=0.0012,lon=0.015 WHERE osm_id='n4';
         UPDATE ways SET name=NULL WHERE id IN (100,101);",
    )
    .unwrap();
    let args = ["route", "--from", "Start", "--to", "End", "--diagnostics"];
    let original = f.ok(&args);
    assert_eq!(original["legs"][0]["stations"][1]["way_id"], 104);
    assert_eq!(
        original["legs"][0]["diagnostics"]["shared_railways"],
        json!([])
    );
    db.execute_batch(
        "INSERT INTO relations(id,name,type,route) VALUES (300,'Through','route','railway');
         INSERT INTO members VALUES (300,0,'w',100,''),(300,1,'w',101,'');",
    )
    .unwrap();
    let matched = f.ok(&args);
    let leg = &matched["legs"][0];
    assert_eq!(leg["stations"][1]["way_id"], 101);
    assert_eq!(leg["stations"][1]["offset_m"], 133.4);
    assert_eq!(
        leg["diagnostics"]["shared_railways"],
        json!([
            {"segment":1,"relation_id":300,"name":"Through"}
        ])
    );
    assert_eq!(f.ok(&args[..5])["distance_m"], matched["distance_m"]);
    // Explicit instructions win, and a coordinate is never snapped beyond
    // its original radius to satisfy an inferred relation.
    for flags in [["--prefer-line", "w104"], ["--avoid-line", "w101"]] {
        let mut request = args.to_vec();
        request.extend(flags);
        assert_eq!(f.ok(&request)["legs"][0]["stations"][1]["way_id"], 104);
    }
    let mut coord = args;
    coord[4] = "0.0012,0.015";
    assert_eq!(f.ok(&coord)["legs"][0]["stations"][1]["way_id"], 104);

    // No lock: if w101 can only be travelled in reverse the other track
    // must remain available in the very same search.
    db.execute_batch(
        "UPDATE ways SET oneway='-1' WHERE id=101;
        UPDATE edges SET src=4,dst=3,a=1,b=0,lon_e7=100000 WHERE way_id=101;",
    )
    .unwrap();
    let alternate = f.ok(&args);
    assert_eq!(alternate["legs"][0]["stations"][1]["way_id"], 104);
    assert_eq!(alternate["legs"][0]["diagnostics"]["attempts"], 1);
}

#[test]
fn railway_discovery_keeps_a_distant_line_but_scores_the_stop_track() {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    // w100 lies between 150 m and 500 m from Hub. The high-speed w104
    // lies inside 3 km but cannot provide a stop there.
    db.execute_batch(
        "UPDATE stations SET lat=0.003,lon=0.003 WHERE osm_id='n9';
         INSERT INTO relations(id,type,route) VALUES
            (300,'route','railway'),(301,'route','railway');
         INSERT INTO members VALUES
            (300,0,'w',100,''),(300,1,'w',101,''),(301,0,'w',104,'');",
    )
    .unwrap();
    let mut args = vec![
        "route",
        "--from",
        "Start",
        "--via",
        "Hub",
        "--to",
        "End",
        "--mode",
        "rail",
        "--avoid-line",
        "w102",
        "--diagnostics",
    ];
    let result = f.ok(&args);
    let leg = &result["legs"][0];
    assert!((150.0..500.0).contains(&leg["stations"][1]["offset_m"].as_f64().unwrap()));
    let lines = leg["diagnostics"]["shared_railways"].as_array().unwrap();
    assert_eq!(lines.len(), 4);
    for line in lines {
        let at_hub = if line["segment"] == 1 { 1 } else { 0 };
        let direct = line["relation_id"] == 300;
        assert_eq!(line["stop_candidates"][at_hub], direct);
        assert_eq!(line["preferred"], direct);
    }
    args.push("--prefer-highspeed");
    let explicit = f.ok(&args);
    let lines = explicit["legs"][0]["diagnostics"]["shared_railways"]
        .as_array()
        .unwrap();
    assert_eq!(lines.len(), 4);
    assert!(lines.iter().all(|line| line.get("preferred").is_none()));
}

#[test]
fn station_endpoints_include_nearby_tracks_without_broadening_coordinate_inputs() {
    let f = isolated_platform();
    // w101 lies 82 m away, has no matching name and is the only through track.
    for (from, to, slot) in [("Start", "Hub", 1), ("Hub", "End", 0)] {
        let out = f.ok(&[
            "route",
            "--from",
            from,
            "--to",
            to,
            "--avoid-line",
            "w104",
            "--diagnostics",
        ]);
        let leg = &out["legs"][0];
        assert_eq!(leg["diagnostics"]["attempts"], 1);
        assert_eq!(leg["stations"][slot]["way_id"], 101);
        assert_eq!(leg["stations"][slot]["nearest_way_id"], 103);
    }
    let out = f.ok(&[
        "route",
        "--from",
        "Start",
        "--to",
        "0.00074,0.012",
        "--avoid-line",
        "w104",
        "--diagnostics",
    ]);
    assert_eq!(out["legs"][0]["diagnostics"]["attempts"], 2);
}

#[test]
fn via_keeps_a_second_track_of_the_same_line() {
    let f = isolated_platform();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    // Model a bidirectional branch so the round trip can use either track.
    // Both ends are on Main. Neither shares the via station's line name.
    db.execute_batch(
        "UPDATE ways SET name='Parallel',oneway=NULL WHERE id=101;
         INSERT INTO edges SELECT e.dst,e.way_id,e.b,e.a,e.src,e.meters,
           n.lat_e7,n.lon_e7,e.mode,e.service,e.highspeed
           FROM edges e JOIN nodes n ON n.id=e.src WHERE e.way_id=101;",
    )
    .unwrap();
    let out = f.ok(&[
        "route",
        "--from",
        "Start",
        "--via",
        "Hub",
        "--to",
        "Start",
        "--avoid-line",
        "w104",
        "--diagnostics",
    ]);
    let leg = &out["legs"][0];
    assert_eq!(leg["diagnostics"]["attempts"], 1);
    assert_eq!(leg["stations"][1]["way_id"], 101);
    assert_eq!(leg["segments"].as_array().unwrap().len(), 2);
}

#[test]
fn segment_times_use_clipped_distances_and_distinguish_partial_and_missing_limits() {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute("UPDATE ways SET maxspeed='36 km/h' WHERE id=100", [])
        .unwrap();
    let args = [
        "route",
        "--from",
        "Start",
        "--via",
        "0.001,0.005",
        "--to",
        "End",
        "--line",
        "r200",
        "--summary",
    ];
    let out = f.ok(&args);
    let leg = &out["legs"][0];
    let parts = &leg["segments"];
    assert_eq!(parts.as_array().unwrap().len(), 2);
    assert_eq!(parts[0]["to"], parts[1]["from"]);
    assert_eq!(parts[0]["speed_coverage_pct"], 100.);
    assert_eq!(parts[0]["time_scope"], "complete");
    assert_eq!(parts[0]["distance_m"], 567.);
    assert_eq!(parts[0]["theoretical_time_s"], 56.7);
    assert_eq!(parts[1]["time_scope"], "covered_only");
    assert_eq!(parts[1]["speed_covered_m"], parts[0]["distance_m"]);
    assert_eq!(parts[1]["speed_coverage_pct"], 33.77);
    assert_eq!(parts[1]["theoretical_time_s"], 56.7);
    db.execute("UPDATE ways SET maxspeed='72' WHERE id=101", [])
        .unwrap();
    let faster = f.ok(&args);
    let second = &faster["legs"][0]["segments"][1];
    assert_eq!(second["time_scope"], "complete");
    assert_eq!(second["theoretical_time_s"], 112.3);
    assert_eq!(out["distance_m"], faster["distance_m"]);
    db.execute("UPDATE ways SET maxspeed='signals' WHERE id=100", [])
        .unwrap();
    let missing = f.ok(&args);
    let first = &missing["legs"][0]["segments"][0];
    assert_eq!(first["speed_coverage_pct"], 0.);
    assert_eq!(first["time_scope"], "unknown");
    assert!(first["theoretical_time_s"].is_null());
}

// Stretch the middle of w2000 to 6.7 km, and turn w1500 into a dead-end
// branch from node 14. Hub is 1 m from the branch and 77 m from w2000.
// The first shortlist reaches Hub, but can only leave by backtracking.
fn long_branch() -> Fixture {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute_batch(
        "UPDATE nodes SET lon_e7=lon_e7+500000 WHERE id IN (15,16);
         INSERT INTO nodes VALUES (17,10007000,700000);
         UPDATE way_nodes SET node_id=17 WHERE way_id=1500 AND seq=1;
         UPDATE way_bounds SET max_lon=0.08 WHERE id=2000;
         UPDATE way_bounds SET max_lat=1.0007,max_lon=0.07 WHERE id=1500;
         UPDATE edges SET src=17 WHERE way_id=1500 AND src=15;
         UPDATE edges SET dst=17 WHERE way_id=1500 AND dst=15;
         UPDATE edges SET lat_e7=n.lat_e7,lon_e7=n.lon_e7 FROM nodes n
             WHERE edges.dst=n.id AND way_id IN (1500,2000);
         UPDATE edges SET meters=6670.7 WHERE way_id=2000 AND a+b=3;
         UPDATE edges SET meters=6671.1 WHERE way_id=1500;
         UPDATE stations SET lat=1.00069, lon=0.07 WHERE osm_id='n9';",
    )
    .unwrap();
    f
}

fn extended_main() -> Fixture {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    // Extend Main past End so that w101 is only needed for transit.
    db.execute_batch(
        "INSERT INTO nodes VALUES (20,0,300000);
         INSERT INTO ways(id,mode,name) VALUES (105,'rail','Main');
         INSERT INTO way_nodes VALUES (105,0,4,1),(105,1,20,1);
         INSERT INTO way_bounds VALUES (105,0,0,0.02,0.03);
         INSERT INTO edges VALUES (4,105,0,1,20,1111.95,0,300000,'rail',NULL,0),
                                  (20,105,1,0,4,1111.95,0,200000,'rail',NULL,0);",
    )
    .unwrap();
    f
}

fn mark_crossover(f: &Fixture) {
    rusqlite::Connection::open(&f.db)
        .unwrap()
        .execute_batch(
            "UPDATE ways SET service='crossover' WHERE id=101;
         UPDATE edges SET service='crossover' WHERE way_id=101;",
        )
        .unwrap();
}

#[test]
fn crossover_is_penalized_and_allows_partial_projections() {
    let f = extended_main();
    let mut args = vec!["route", "--from", "Start", "--to", "0,0.03", "--details"];
    let direct = f.ok(&args);
    assert_eq!(direct["legs"][0]["path"][1]["way_id"], 101);
    mark_crossover(&f);
    let ordinary = f.ok(&args);
    assert_eq!(ordinary["legs"][0]["path"][1]["way_id"], 104);
    // w101 is still traversable if the alternative is excluded. Its cost
    // changes the winner but must never inflate the actual route length.
    args.extend(["--avoid-line", "w104"]);
    let crossing = f.ok(&args);
    assert_eq!(direct["legs"][0]["path"], crossing["legs"][0]["path"]);
    assert_eq!(direct["distance_m"], crossing["distance_m"]);
    args.push("--avoid-service");
    f.fail(&args, "no_path");
    args.pop();
    args.extend(["--avoid-line", "w101"]);
    f.fail(&args, "no_path");
    let args = [
        "route",
        "--from",
        "0,0.012",
        "--via",
        "0,0.015",
        "--to",
        "0,0.018",
        "--line",
        "Main",
        "--diagnostics",
    ];
    let result = f.ok(&args);
    let leg = &result["legs"][0];
    assert!(
        leg["stations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["service"] == "crossover")
    );
    assert_eq!(leg["diagnostics"]["service_cost"]["entries"], 1);
    let crossings = leg["diagnostics"]["crossovers"].as_array().unwrap();
    assert_eq!(crossings.len(), 2);
    assert!(
        crossings
            .iter()
            .all(|c| c["edges"] == 1 && c["distance_m"] == 333.6)
    );
    f.fail(&[&args[..], &["--avoid-service"]].concat(), "no_track");
}

#[test]
fn mixed_service_run_is_priced_once_even_with_a_siding_stop() {
    let f = extended_main();
    mark_crossover(&f);
    let db = rusqlite::Connection::open(&f.db).unwrap();
    // Split the straight path into w101 (crossover) and w106 (siding).
    // Move the parallel w104 just below, then just above 500 + 3 * 1111.95 m.
    db.execute_batch(
        "INSERT INTO nodes VALUES (21,0,150000);
         UPDATE way_nodes SET node_id=21 WHERE way_id=101 AND seq=1;
         UPDATE way_bounds SET max_lon=0.015 WHERE id=101;
         UPDATE edges SET dst=21,lon_e7=150000,meters=555.975 WHERE way_id=101;
         INSERT INTO ways(id,mode,service,oneway) VALUES (106,'rail','siding','yes');
         INSERT INTO way_nodes VALUES (106,0,21,1),(106,1,4,1);
         INSERT INTO way_bounds VALUES (106,0,0,0.015,0.02);
         INSERT INTO edges VALUES (21,106,0,1,4,555.975,0,200000,'rail','siding',0);
         UPDATE nodes SET lat_e7=165000 WHERE id=10;
         UPDATE way_bounds SET max_lat=0.0165 WHERE id=104;
         UPDATE edges SET meters=3834.21 WHERE way_id=104;",
    )
    .unwrap();
    let mut args = vec!["route", "--from", "Start", "--to", "0,0.03", "--details"];
    assert_eq!(f.ok(&args)["legs"][0]["path"][1]["way_id"], 104);
    db.execute_batch(
        "UPDATE nodes SET lat_e7=165200 WHERE id=10;
         UPDATE way_bounds SET max_lat=0.01652 WHERE id=104;
         UPDATE edges SET meters=3838.47 WHERE way_id=104;",
    )
    .unwrap();
    let direct = f.ok(&args);
    assert_eq!(direct["legs"][0]["path"][1]["way_id"], 101);
    assert_eq!(direct["legs"][0]["path"][2]["way_id"], 106);
    assert_eq!(direct["distance_m"], 3357.9);
    // Isolate the siding restriction from the existing crossover restriction.
    db.execute_batch(
        "UPDATE ways SET service=NULL WHERE id=101;
         UPDATE edges SET service=NULL WHERE way_id=101;",
    )
    .unwrap();
    args.push("--avoid-service");
    assert_eq!(f.ok(&args)["legs"][0]["path"][1]["way_id"], 104);
    args.pop();
    args.extend(["--line", "Main"]);
    f.fail(&args, "no_path"); // w106 is outside the locked line.
    db.execute("UPDATE ways SET name='Main' WHERE id=106", [])
        .unwrap();
    assert_eq!(f.ok(&args)["distance_m"], direct["distance_m"]);
    args.extend(["--via", "0,0.0175"]);
    let via = f.ok(&args);
    assert_eq!(via["distance_m"], direct["distance_m"]);
    assert_eq!(via["legs"][0]["stations"][1]["service"], "siding");
    args.push("--avoid-service");
    f.fail(&args, "no_track");
}

#[test]
fn station_marker_on_an_isolated_siding_does_not_pin_the_whole_station() {
    let f = Fixture::new();
    rusqlite::Connection::open(&f.db)
        .unwrap()
        .execute_batch(
            "UPDATE stations SET lat=0.0002 WHERE osm_id='n9';
             UPDATE ways SET service='siding' WHERE id=103;
             UPDATE edges SET service='siding' WHERE way_id=103;",
        )
        .unwrap();
    let mut args = ["route", "--from", "Start", "--via", "Hub", "--to", "End"];
    let result = f.ok(&args);
    let stop = &result["legs"][0]["stations"][1];
    assert_eq!(stop["nearest_way_id"], 103);
    assert_ne!(stop["way_id"], 103);
    assert!(stop.get("service").is_none());
    args[4] = "0.0002,0.01";
    f.fail(&args, "no_path");
}

#[test]
fn any_service_tag_can_connect_a_station_without_platform_evidence() {
    let f = extended_main();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute("UPDATE stations SET lat=0,lon=0.015 WHERE osm_id='n9'", [])
        .unwrap();
    let args = [
        "route",
        "--from",
        "Start",
        "--via",
        "Hub",
        "--to",
        "0,0.03",
        "--line",
        "Main",
        "--diagnostics",
    ];
    let main = f.ok(&args);
    for kind in ["yard", "spur", "siding", "crossover", "industrial"] {
        db.execute("UPDATE ways SET service=? WHERE id=101", [kind])
            .unwrap();
        db.execute("UPDATE edges SET service=? WHERE way_id=101", [kind])
            .unwrap();
        let result = f.ok(&args);
        let leg = &result["legs"][0];
        assert_eq!(result["distance_m"], main["distance_m"]);
        assert_eq!(leg["stations"][1]["service"], kind);
        assert!(
            leg["checks"]["alerts"]
                .as_array()
                .unwrap()
                .contains(&json!("service_stop"))
        );
        let diag = &leg["diagnostics"];
        assert_eq!(diag["service_cost"]["entries"], 1);
        let spans = diag["service_tracks"].as_array().unwrap();
        assert_eq!(spans.len(), 2);
        assert!(
            spans
                .iter()
                .all(|s| s["service"] == kind && s["way_id"] == 101)
        );
        f.fail(&[&args[..], &["--avoid-service"]].concat(), "no_track");
    }
}

#[test]
fn a_via_resets_direction_but_not_the_service_entry_charge() {
    let f = extended_main();
    mark_crossover(&f);
    let db = rusqlite::Connection::open(&f.db).unwrap();
    // First arrival at End is on main w104. The slightly more expensive
    // arrival on crossover w101 can continue onto siding w105 without
    // paying another 500 m. Both paths touch the very same via vertex.
    db.execute_batch(
        "UPDATE nodes SET lat_e7=155000 WHERE id=10;
         UPDATE way_bounds SET max_lat=0.0155 WHERE id=104;
         UPDATE edges SET meters=3621.65 WHERE way_id=104;
         UPDATE ways SET service='siding' WHERE id=105;
         UPDATE edges SET service='siding' WHERE way_id=105;
         INSERT INTO nodes VALUES (21,0,400000);
         INSERT INTO ways(id,mode) VALUES (106,'rail');
         INSERT INTO way_nodes VALUES (106,0,20,1),(106,1,21,1);
         INSERT INTO way_bounds VALUES (106,0,0,0.03,0.04);
         INSERT INTO edges VALUES (20,106,0,1,21,1111.95,0,400000,'rail',NULL,0);",
    )
    .unwrap();
    let args = [
        "route",
        "--from",
        "Start",
        "--via",
        "End",
        "--to",
        "0,0.04",
        "--details",
        "--diagnostics",
    ];
    let r = f.ok(&args);
    let leg = &r["legs"][0];
    assert_eq!(leg["path"][1]["way_id"], 101);
    assert_eq!(leg["path"][2]["way_id"], 105);
    assert_eq!(leg["diagnostics"]["service_cost"]["entries"], 1);
    assert_eq!(leg["diagnostics"]["service_cost"]["extra_cost_m"], 4947.8);
    // Without the onward siding, the cheaper main-line arrival wins.
    db.execute_batch(
        "UPDATE ways SET service=NULL WHERE id=105;
         UPDATE edges SET service=NULL WHERE way_id=105;",
    )
    .unwrap();
    let r = f.ok(&args);
    assert_eq!(r["legs"][0]["path"][1]["way_id"], 104);
    assert_eq!(r["legs"][0]["diagnostics"]["service_cost"]["entries"], 0);
}

#[test]
fn shorter_deferred_prefix_can_still_win_at_the_distance_limit() {
    let f = extended_main();
    mark_crossover(&f);
    // w101 is 22 m shorter than w104 but has the crossover penalty.
    // Both prefixes arrive on w105 at node 20. After a long final curve
    // only the deferred w101 prefix fits the 24,448 m distance budget.
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute_batch(
        "INSERT INTO nodes VALUES (21,946570,350000),(22,0,400000);
         INSERT INTO ways(id,mode,oneway) VALUES (106,'rail','yes');
         INSERT INTO way_nodes VALUES (106,0,20,1),(106,1,21,0),(106,2,22,1);
         INSERT INTO way_bounds VALUES (106,0,0.094657,0.03,0.04);
         INSERT INTO edges VALUES (20,106,0,2,22,21080.1,0,400000,'rail',NULL,0);",
    )
    .unwrap();
    let mut args = vec![
        "route",
        "--from",
        "Start",
        "--to",
        "0,0.04",
        "--diagnostics",
    ];
    let out = f.ok(&args);
    let diag = &out["legs"][0]["diagnostics"];
    assert!(diag["deferred_states"].as_u64().unwrap() > 0);
    assert_eq!(diag["expanded_by_segment"][0], diag["expanded_states"]);
    assert_eq!(
        diag["crossovers"],
        json!([{"segment":1,"way_id":101,"edges":1,"distance_m":1111.9}])
    );
    args.push("--avoid-service");
    f.fail(&args, "detour_limit");
}

#[test]
fn a_more_expensive_approach_can_be_the_only_legal_switch_entry() {
    let f = extended_main();
    mark_crossover(&f);
    // Turn the exit almost due north. The cheaper track w104 approaches
    // from the northwest, so only the eastbound w101 can take this exit.
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute_batch(
        "UPDATE nodes SET lat_e7=100000, lon_e7=210000 WHERE id=20;
         UPDATE edges SET lat_e7=100000,lon_e7=210000 WHERE dst=20;
         UPDATE edges SET meters=1117.5 WHERE way_id=105;
         UPDATE way_bounds SET max_lat=0.01,max_lon=0.021 WHERE id=105;",
    )
    .unwrap();
    let mut args = vec![
        "route",
        "--from",
        "Start",
        "--to",
        "0.01,0.021",
        "--details",
    ];
    let out = f.ok(&args);
    assert_eq!(out["legs"][0]["path"][1]["way_id"], 101);
    args.push("--avoid-service");
    f.fail(&args, "no_path");
}

#[test]
fn a_switch_cannot_reverse_the_train_between_requested_stops() {
    let f = long_branch();
    // From node 17 the only way to node 16 requires doubling back at 14.
    let mut args = vec!["route", "--from", "1.0007,0.07", "--to", "1,0.08"];
    f.fail(&args, "no_path");
    args.extend(["--via", "1,0.01"]);
    f.ok(&args);
}

fn branch_with_return_curve() -> Fixture {
    let f = long_branch();
    // A train returning west to node 14 can follow the curve to node 16.
    rusqlite::Connection::open(&f.db)
        .unwrap()
        .execute_batch(
            "INSERT INTO nodes VALUES (18,10040000,90000),(19,10100000,790000);
         INSERT INTO ways(id,mode,oneway) VALUES (1501,'rail','yes');
         INSERT INTO way_nodes VALUES (1501,0,14,1),(1501,1,18,0),(1501,2,19,0),(1501,3,16,1);
         INSERT INTO way_bounds VALUES (1501,1,1.01,0.009,0.08);
         INSERT INTO edges VALUES (14,1501,0,3,16,9387,10000000,800000,'rail',NULL,0);",
        )
        .unwrap();
    f
}

fn via_node_15(f: &Fixture, direct_m: i64) -> Value {
    // Keep both competing ways in scope without a detour cap on the
    // synthetic 15 -> 16 distance. Only the reversal rules should decide.
    let db = rusqlite::Connection::open(&f.db).unwrap();
    db.execute("UPDATE ways SET name='Loop' WHERE id IN (1501,2000)", [])
        .unwrap();
    db.execute(
        "UPDATE edges SET meters=? WHERE src=15 AND dst=16",
        [direct_m],
    )
    .unwrap();
    f.ok(&[
        "route",
        "--line",
        "Loop",
        "--from",
        "1,0",
        "--via",
        "1,0.07",
        "--to",
        "1,0.08",
        "--details",
        "--diagnostics",
    ])
}

#[test]
fn long_reversal_is_pruned_without_losing_the_through_route() {
    let f = branch_with_return_curve();
    // 15 -> 14 -> 16 costs less than continuing directly, even with the
    // reversal charge, but retraces 6.7 km of the inbound track.
    let leg = &via_node_15(&f, 27_000)["legs"][0];
    assert_eq!(leg["diagnostics"]["attempts"], 1);
    assert!(leg["diagnostics"]["backtrack_pruned"].as_u64().unwrap() > 0);
    assert_eq!(leg["diagnostics"]["backtrack_probe_states"], 0);
    // Rejecting a branch is not a turn on the winning route.
    assert!(leg["diagnostics"]["reversal_retry"].is_null());
    assert_eq!(leg["checks"]["backtrack_m"], 0.);
    assert_eq!(leg["path"][1], json!({"way_id":2000,"span":[2.,3.]}));
}

#[test]
fn a_later_arrival_from_the_opposite_side_can_avoid_a_long_reversal() {
    let f = long_branch();
    // The cheapest arrival at 15 via 14 cannot return west. The one-way
    // approach from the east costs 14 km more, outside the 10 km scoring
    // window, but allows a through run.
    rusqlite::Connection::open(&f.db)
        .unwrap()
        .execute_batch(
            "INSERT INTO nodes VALUES (18,10760000,830000);
             INSERT INTO ways(id,mode,oneway) VALUES (1501,'rail','yes');
             INSERT INTO way_nodes VALUES (1501,0,13,1),(1501,1,18,0),(1501,2,16,1);
             INSERT INTO way_bounds VALUES (1501,1,1.076,0,0.083);
             INSERT INTO edges VALUES (13,1501,0,2,16,21000,10000000,800000,'rail',NULL,0);",
        )
        .unwrap();
    let args = [
        "route",
        "--from",
        "1,0",
        "--via",
        "1,0.07",
        "--to",
        "1,0",
        "--details",
        "--diagnostics",
    ];
    // In the second case the overlap only exceeds the limit after
    // passing another requested stop. Reconsider the original approach.
    for extra in [&[][..], &["--via", "1,0.03"]] {
        let result = f.ok(&[&args[..], extra].concat());
        let leg = &result["legs"][0];
        assert_eq!(leg["diagnostics"]["attempts"], 1);
        assert!(
            leg["diagnostics"]["backtrack_probe_states"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert_eq!(leg["checks"]["backtrack_m"], 0.);
        assert_eq!(leg["path"][0]["way_id"], 1501);
    }
}

#[test]
fn an_unrelated_blocked_turn_does_not_explain_a_disconnected_target() {
    let f = long_branch();
    // The branch to 17 would double back through the switch at 14.
    // Ignoring the via limit alone cannot legalize that movement.
    let err = f.run(
        &[
            "route",
            "--from",
            "1,0",
            "--via",
            "1,0.07",
            "--to",
            "1.0007,0.07",
            "--diagnostics",
        ],
        1,
    );
    assert_eq!(err["code"], "no_path");
    assert!(err["diagnostics"]["backtrack_pruned"].as_u64().unwrap() > 0);
}

#[test]
fn a_short_reversal_must_save_the_single_turn_charge() {
    let f = branch_with_return_curve();
    rusqlite::Connection::open(&f.db)
        .unwrap()
        .execute(
            "UPDATE edges SET meters=4000 WHERE way_id=2000 AND a+b=3",
            [],
        )
        .unwrap();
    // Allow for the 1 m switch recommendation at node 14.
    let via_curve = 4_000 + 9_387;
    // Even a 100 m saving must trigger a free first-pass turn. A 500 m
    // initial charge would hide it. The priced pass chooses the through way.
    let close = &via_node_15(&f, via_curve + 100)["legs"][0];
    let diag = &close["diagnostics"];
    assert_eq!(diag["reversal_retry"]["reason"], "turn");
    assert_eq!(diag["reversal_retry"]["first_turns"], 1);
    assert_eq!(diag["reversal_cost"]["turns"], 0);
    assert_eq!(diag["reversal_cost"]["extra_cost_m"], 0.);
    assert_eq!(close["path"][1]["span"], json!([2., 3.]));
    let through = &via_node_15(&f, via_curve + 9_998)["legs"][0];
    assert_eq!(through["path"][1]["span"], json!([2., 3.]));
    assert_eq!(through["diagnostics"]["reversal_cost"]["turns"], 0);
    let returning = &via_node_15(&f, via_curve + 10_002)["legs"][0];
    assert_eq!(returning["diagnostics"]["reversal_retry"]["reason"], "turn");
    assert_eq!(returning["path"][1]["span"], json!([2., 1.]));
    assert_eq!(returning["path"][2]["way_id"], 1501);
    let cost = &returning["diagnostics"]["reversal_cost"];
    assert_eq!(cost["turns"], 1);
    assert_eq!(cost["extra_cost_m"], 10_000.);
}

#[test]
fn a_connected_but_long_reversal_retries_the_whole_leg_once() {
    let f = branch_with_return_curve();
    let args = ["route", "--from", "1,0", "--via", "Hub", "--to", "1,0.08"];
    let out = f.ok(&args);
    let leg = &out["legs"][0];
    assert_eq!(leg["stations"][1]["way_id"], 2000);
    assert_eq!(leg["checks"]["backtrack_m"], 0.);
    assert!(leg.get("diagnostics").is_none());

    let mut verbose = args.to_vec();
    verbose.push("--diagnostics");
    let out = f.ok(&verbose);
    let diag = &out["legs"][0]["diagnostics"];
    assert_eq!(diag["attempts"], 2);
    assert_eq!(diag["retry_segment"], 2);
    assert!(diag["prior_backtrack_m"].as_f64().unwrap() > 6600.);
    assert_eq!(out["distance_m"], leg["distance_m"]);

    // Returning to the origin forces a long reversal on both alternatives.
    let export = f.root.path().join("bad.kml");
    verbose[6] = "1,0";
    verbose.extend(["-o", export.to_str().unwrap()]);
    let err = f.run(&verbose, 1);
    assert_eq!(err["code"], "backtrack_limit");
    assert_eq!(err["at"], "Hub");
    assert_eq!(err["leg"], 1);
    assert_eq!(err["stop_index"], 2);
    assert_eq!(err["segment"], 2);
    assert_eq!(err["limit_m"], 5000.);
    assert!(err["backtrack_m"].as_f64().unwrap() > 7700.);
    assert_eq!(err["diagnostics"]["attempts"], 2);
    assert_eq!(err["diagnostics"]["reversal_retry"]["reason"], "failure");
    assert_eq!(err["diagnostics"]["reversal_retry"]["first_attempts"], 2);
    assert!(!export.exists());
}

#[test]
fn reversal_limit_is_per_turn_and_continues_across_through_stops() {
    let f = long_branch();
    let mut args = vec![
        "route",
        "--from",
        "1,0",
        "--line",
        "w2000",
        "--diagnostics",
        "--via",
        "1,0.028",
        "--via",
        "1,0.001",
        "--via",
        "1,0.028",
        "--to",
        "1,0",
    ];
    let out = f.ok(&args);
    let leg = &out["legs"][0];
    assert!(leg["checks"]["backtrack_m"].as_f64().unwrap() > 5000.);
    assert_eq!(leg["diagnostics"]["attempts"], 1);
    assert_eq!(leg["diagnostics"]["reversal_retry"]["first_turns"], 3);
    let cost = &leg["diagnostics"]["reversal_cost"];
    assert_eq!(cost["turns"], 3);
    assert_eq!(cost["extra_cost_m"], 30_000.);
    assert!(
        leg["checks"]["alerts"]
            .as_array()
            .unwrap()
            .contains(&json!("backtrack"))
    );

    // One reversal through two short intervals, with all projections pinned.
    args[7] = "1,0.03";
    args[9] = "1,0.07";
    args[11] = "1,0.03";
    let err = f.run(&args, 1);
    assert_eq!(err["code"], "backtrack_limit");
    assert_eq!(err["stop_index"], 3);
    assert!(err["backtrack_m"].as_f64().unwrap() > 7700.);
    assert_eq!(err["diagnostics"]["attempts"], 1);
}

#[test]
fn exactly_five_kilometers_is_allowed() {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    let args = [
        "route", "--line", "w2000", "--from", "1,0.01", "--via", "1,0.02", "--to", "1,0.01",
    ];
    // Set the graph's exact edge metric to exercise the boundary without
    // introducing coordinate rounding into the threshold comparison.
    db.execute(
        "UPDATE edges SET meters=5000 WHERE way_id=2000 AND a+b=3",
        [],
    )
    .unwrap();
    f.ok(&args);
    db.execute(
        "UPDATE edges SET meters=5000.1 WHERE way_id=2000 AND a+b=3",
        [],
    )
    .unwrap();
    let err = f.run(&args, 1);
    assert_eq!(err["code"], "backtrack_limit");
    assert_eq!(err["backtrack_m"], 5000.1);
    assert!(err.get("diagnostics").is_none());
}

#[test]
fn local_rejoin_reuses_only_the_intact_directed_prefix() {
    let f = isolated_platform();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    // The old search arrives at 4 without noticing the viable stop on 3->4.
    // Its new projection splits precisely this edge. Retain the approach to
    // 3 but drop w101, then walk w101 in its legal direction through Hub.
    db.execute("UPDATE stations SET lon=0.0165 WHERE osm_id='n9'", [])
        .unwrap();
    let args = [
        "route",
        "--from",
        "Start",
        "--via",
        "Hub",
        "--to",
        "End",
        "--avoid-line",
        "w104",
        "--details",
        "--diagnostics",
    ];
    let out = f.ok(&args);
    let leg = &out["legs"][0];
    let local = &leg["diagnostics"]["local_recovery"];
    assert_eq!(local["rejoined"], true);
    assert_eq!(local["segment"], 1);
    assert_eq!(local["rollback_ways"], 1);
    assert_eq!(leg["stations"][1]["way_id"], 101);
    assert_eq!(leg["path"][0]["way_id"], 100);
    assert_eq!(leg["path"][1]["span"][1], leg["path"][2]["span"][0]);
    assert_eq!(leg["checks"]["backtrack_m"], 0.);
    let mut excluded = args.to_vec();
    excluded.extend(["--avoid-line", "w101"]);
    f.fail(&excluded, "no_path");
}

#[test]
fn outside_stops_can_resolve_parallel_lines_without_extending_the_ride() {
    let f = Fixture::new();
    let db = rusqlite::Connection::open(&f.db).unwrap();
    // Both context stations are 1.1 km from the railway. They have no
    // eligible stop track, and the outer ways have no routable edges.
    db.execute_batch(
        "UPDATE stations SET lat=-0.0001 WHERE osm_id IN ('n3','n4');
         INSERT INTO stations(id,osm_id,name,lat,lon,station,stop) VALUES
            (30,'n30','West',0.01,-0.05,1,0),(31,'n31','East',0.01,0.08,1,0);
         INSERT INTO nodes VALUES (30,0,-500000),(31,0,800000);
         INSERT INTO ways(id,mode) VALUES (105,'rail'),(106,'rail');
         INSERT INTO way_nodes VALUES (105,0,30,1),(105,1,3,1),(106,0,4,1),(106,1,31,1);
         INSERT INTO way_bounds VALUES (105,0,0,-0.05,0.01),(106,0,0,0.02,0.08);
         INSERT INTO relations(id,type,route) VALUES (300,'route','railway'),(301,'route','railway');
         INSERT INTO members VALUES
            (300,0,'w',101,''),(301,0,'w',105,''),(301,1,'w',104,''),(301,2,'w',106,'');",
    ).unwrap();
    let route = |flags: &[&str]| {
        let mut args = vec![
            "route",
            "--from",
            "Middle",
            "--to",
            "End",
            "--mode",
            "rail",
            "--diagnostics",
        ];
        args.extend(flags);
        f.ok(&args)["legs"][0].take()
    };
    let plain = route(&[]);
    assert_eq!(plain["distance_m"], 1111.9);
    assert!(plain["diagnostics"].get("context").is_none());
    for (flag, side, id) in [
        ("--context-before", "before", "n30"),
        ("--context-after", "after", "n31"),
    ] {
        let leg = route(&[flag, id]);
        assert_eq!(leg["distance_m"], 1134.);
        assert_eq!(leg["stations"].as_array().unwrap().len(), 2);
        assert_eq!(leg["segments"].as_array().unwrap().len(), 1);
        assert_eq!(leg["segments"][0]["from"], "Middle");
        assert_eq!(leg["segments"][0]["to"], "End");
        let diag = &leg["diagnostics"];
        assert_eq!(diag["context"][side][0]["id"], id);
        assert_eq!(diag["selection"].as_array().unwrap().len(), 2);
        assert_eq!(diag["expanded_by_segment"].as_array().unwrap().len(), 1);
        let shared = diag["shared_railways"].as_array().unwrap();
        assert_eq!(shared.len(), 2);
        for line in shared {
            assert_eq!(line["segment"], 1);
            assert_eq!(line["preferred"], line["relation_id"] == 301);
        }
        for rule in ["--prefer-line", "--line"] {
            assert_eq!(
                route(&[flag, id, rule, "w101"])["distance_m"],
                plain["distance_m"]
            );
        }
    }

    let request = f.root.path().join("context.json");
    let kml = f.root.path().join("ride.kml");
    fs::write(
        &request,
        json!({"legs":[
        {"from":"Middle","to":"End","mode":"rail","context_before":["n30"],"context_after":"n31"},
        {"from":"Middle","to":"End","mode":"rail"}]})
        .to_string(),
    )
    .unwrap();
    let result = f.ok(&[
        "build",
        request.to_str().unwrap(),
        "--diagnostics",
        "-o",
        kml.to_str().unwrap(),
    ]);
    assert_eq!(result["legs"][0]["distance_m"], 1134.);
    assert_eq!(result["legs"][1]["distance_m"], plain["distance_m"]);
    assert!(result["legs"][1]["diagnostics"].get("context").is_none());
    let data = fs::read_to_string(kml).unwrap();
    assert!(!data.contains("West") && !data.contains("East"));
}

#[test]
fn context_stops_keep_travel_order_and_report_invalid_station_positions() {
    let f = Fixture::new();
    let mut args = vec![
        "route",
        "--from",
        "Middle",
        "--to",
        "End",
        "--context-before",
        "Start",
        "--context-before",
        "Hub",
        "--diagnostics",
    ];
    let result = f.ok(&args);
    let before = &result["legs"][0]["diagnostics"]["context"]["before"];
    assert_eq!(before[0]["id"], "n1");
    assert_eq!(before[1]["id"], "n9");
    for (value, code) in [
        ("Twin", "ambiguous_station"),
        ("missing", "station_not_found"),
        ("0.0,0.01", "invalid_context"),
    ] {
        args[8] = value;
        let err = f.run(&args, 1);
        assert_eq!(err["code"], code);
        assert_eq!(err["context_field"], "context_before");
        assert_eq!(err["context_index"], 2);
    }
}
