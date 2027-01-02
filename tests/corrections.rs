//! Corrections must affect both SQLite's directed edges and the tags used
//! when splitting tracks on coordinate inputs. The fixture PBF stays intact.
use rail_explorer::index;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const SOURCE: &str = "tests/fixtures/network.osm.pbf";

fn rules() -> Value {
    json!([{
        "id":"bridge", "region":"demo", "reason":"reversed node order",
        "ways":[
            {"id":101, "nodes":[3,4], "expect":{"oneway":"yes","maxspeed":null},
                "set":{"oneway":"-1","maxspeed":"80"}},
            {"id":100, "nodes":[1,2,3], "expect":{"name":"Main"}}
        ]
    }])
}

fn query(path: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_rail"))
        .args(args)
        .arg("--db")
        .arg(path)
        .arg("--offline")
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn both_builders_apply_and_record_the_same_correction() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rules.json");
    fs::write(&file, rules().to_string()).unwrap();
    let db = dir.path().join("a.db");
    let built = query(
        &db,
        &[
            "index",
            SOURCE,
            "--region",
            "demo",
            "--corrections",
            file.to_str().unwrap(),
        ],
    );
    assert_eq!(built["ok"], true, "{built}");
    let info = query(&db, &["validate", "--direction-gaps"]);
    assert_eq!(info["direction_gaps"], json!([]));
    let audit = &info["corrections"];
    assert_eq!(audit["applied"][0]["id"], "bridge");
    assert_eq!(audit["applied"][0]["changes"].as_array().unwrap().len(), 2);
    assert_eq!(audit["skipped"], json!([]));
    let db2 = dir.path().join("b.db");
    let status = Command::new(env!("CARGO_BIN_EXE_rail-index"))
        .args([SOURCE, "--db"])
        .arg(&db2)
        .args(["--region", "demo", "--corrections"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    let other = query(&db2, &["info"]);
    assert_eq!(other["corrections"], *audit);
    assert_eq!(other["build_id"], info["build_id"]);
    let original =
        index::build(Path::new(SOURCE), &dir.path().join("original.db"), "demo").unwrap();
    assert_eq!(original["source_sha256"], info["source_sha256"]);
    assert_ne!(original["build_id"], info["build_id"]);
    assert_eq!(original["counts"], info["counts"]);
    for (from, to) in [("End", "Middle"), ("0,0.018", "0,0.012")] {
        let route = |a, b| query(&db, &["route", "--from", a, "--to", b, "--line", "w101"]);
        let r = route(from, to);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["legs"][0]["segments"][0]["speed_coverage_pct"], 100.);
        assert_eq!(route(to, from)["code"], "no_path");
    }
}

#[test]
fn a_changed_or_missing_guard_skips_the_entire_rule() {
    let dir = tempfile::tempdir().unwrap();
    for (i, guard) in [
        json!({"id":100,"nodes":[1,2,3],"expect":{"name":"Old name"}}),
        json!({"id":100,"nodes":[3,2,1],"expect":{"name":"Main"}}),
        json!({"id":999,"nodes":[1,2,3],"expect":{"name":"Main"}}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut rules = rules();
        rules[0]["ways"][1] = guard;
        let file = dir.path().join("corrections.json");
        fs::write(&file, rules.to_string()).unwrap();
        let db = dir.path().join(format!("{i}.db"));
        let info =
            index::build_with_corrections(Path::new(SOURCE), &db, "demo", Some(&file)).unwrap();
        assert_eq!(info["corrections"]["skipped"][0]["id"], "bridge");
        assert_eq!(info["corrections"]["applied"], json!([]));
        let (conn, _) = index::open(&db).unwrap();
        let tags = conn
            .query_row("SELECT oneway,maxspeed FROM ways WHERE id=101", [], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .unwrap();
        assert_eq!(tags, ("yes".into(), None));
    }
}

#[test]
fn invalid_rules_cannot_publish_and_other_regions_are_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("test.db");
    let file = dir.path().join("rules.json");
    let mut invalid = rules();
    invalid[0]["ways"][0]["set"]["oneway"] = "reverse".into();
    let mut unchecked = rules();
    unchecked[0]["ways"][0]["expect"] = json!({});
    let mut conflict = rules()[0].clone();
    conflict["id"] = "duplicate".into();
    for input in [invalid, unchecked, json!([rules()[0], conflict])] {
        fs::write(&file, input.to_string()).unwrap();
        assert!(
            index::build_with_corrections(Path::new(SOURCE), &db, "demo", Some(&file)).is_err()
        );
        assert!(!db.exists());
    }
    fs::write(&file, rules().to_string()).unwrap();
    let info = index::build_with_corrections(Path::new(SOURCE), &db, "other", Some(&file)).unwrap();
    assert!(info.get("corrections").is_none());
}

#[test]
fn scan_reports_a_short_chain_but_excludes_a_switch() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../src/schema.sql")).unwrap();
    db.execute_batch("INSERT INTO nodes VALUES (2,100,200);
        INSERT INTO ways(id,name,mode,oneway) VALUES
        (1,'Main','rail','yes'),(2,'Main','rail','yes'),(3,'Main','rail','yes'),(4,'Main','rail','yes');
        INSERT INTO edges(src,way_id,a,b,dst,meters) VALUES
        (1,1,0,1,2,500),(3,2,0,1,2,10),(4,3,0,1,3,16),(4,4,0,1,5,600);").unwrap();
    let gaps = index::direction_gaps(&db).unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["suspect_ways"], json!([3, 2]));
    assert_eq!(gaps[0]["meters"], 26.);
    db.execute(
        "INSERT INTO edges(src,way_id,a,b,dst,meters) VALUES (3,5,0,1,6,10)",
        [],
    )
    .unwrap();
    assert!(index::direction_gaps(&db).unwrap().is_empty());
}
