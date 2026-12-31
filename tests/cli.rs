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
        f.ok(&args);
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
