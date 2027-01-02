//! Real-network regression. Uses an installed or explicitly selected China
//! snapshot. Never downloads data in a test.
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

fn request(code: &str) -> Value {
    include_str!("china.jsonl")
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .find(|v| v["title"] == code)
        .unwrap()
}

fn run(code: &str) -> Value {
    run_request(request(code))
}

fn run_request(request: Value) -> Value {
    let code = &request["title"];
    let mut child = Command::new(env!("CARGO_BIN_EXE_rail"))
        .args([
            "build",
            "-",
            "--offline",
            "--region",
            "china",
            "--diagnostics",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{code}: {result}");
    result
}

#[test]
#[ignore = "requires a local China v3 database (see docs/validation.md)"]
fn v269_reselects_tracks_without_line_hints() {
    // The IDs resolve Beijing Fengtai, Gaobeidian (Hebei) and Xinxiang
    // without pinning any platform or track.
    let result = run("V269");
    let leg = &result["legs"][0];
    let segments = leg["segments"].as_array().unwrap();
    assert_eq!(segments.len(), 10);
    let section = &segments[8];
    assert_eq!(section["from"], "焦作");
    assert_eq!(section["to"], "济源");
    assert!((60_000.0..75_000.0).contains(&section["distance_m"].as_f64().unwrap()));
    assert_eq!(leg["checks"]["backtrack_m"], 0.);
    assert!((790_000.0..815_000.0).contains(&leg["distance_m"].as_f64().unwrap()));

    // At Jiaozuo the through track used to appear only after a global retry.
    if result["data_date"] == "2026-12-30" {
        let diag = &leg["diagnostics"];
        assert_eq!(diag["attempts"], 1);
        assert!(diag["retry_segment"].is_null());
        assert!(diag["expanded_states"].as_u64().unwrap() < 20_000);
        let prep = &diag["preparation"];
        assert!(prep["shape_hits"].as_u64().unwrap() > 0);
        assert!(prep["station_skipped"].as_u64().unwrap() > 0);
        assert!(prep["examined_arcs"].as_u64().unwrap() < prep["station_arcs"].as_u64().unwrap());
        let jiaozuo = diag["station_links"]
            .as_array()
            .unwrap()
            .iter()
            .find(|link| link["name"] == "焦作")
            .unwrap();
        assert!(
            jiaozuo["added_ways"]
                .as_array()
                .unwrap()
                .contains(&leg["stations"][8]["way_id"])
        );
        // Per-run pricing permits the shorter approach via 洛阳东南环线.
        // Check the inferred route on this snapshot, not a scheduled platform.
        assert_eq!(leg["distance_m"], 800788.6);
        assert_eq!(section["distance_m"], 65833.8);
        assert_eq!(segments[9]["distance_m"], 72791.7);
        assert_eq!(diag["service_cost"]["entries"], 3);
    }
}

// Station order and running time from 12306, boarding 2027-01-01.
// The train code is a test label only. Never pass timings to the router.
#[derive(serde::Deserialize)]
struct Timetable {
    code: String,
    stops: Vec<String>,
    running_minutes: Vec<u32>,
}

fn line_km(leg: &Value, name: &str) -> f64 {
    leg["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|line| line["name"] == name)
        .map(|line| line["distance_m"].as_f64().unwrap())
        .sum::<f64>()
        / 1000.
}

fn timetables() -> impl Iterator<Item = Timetable> {
    include_str!("fixtures/zhengzhou-shanghai.jsonl")
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
}

// The seven departures from Beijing, including the two trains truncated at
// Tianjin. Train codes and the 12306 times are assertions, never route hints.
#[test]
#[ignore = "requires a local China v3 database (see docs/validation.md)"]
fn beijing_departures_follow_the_requested_stops_without_hints() {
    let mut sections = 0;
    for row in include_str!("fixtures/beijing.jsonl").lines() {
        let t: Timetable = serde_json::from_str(row).unwrap();
        let input = request(&t.code);
        let leg = &input["legs"][0];
        assert_eq!(leg["mode"], "rail");
        assert_eq!(leg.as_object().unwrap().len(), 4);
        let result = run(&t.code);
        let parts = result["legs"][0]["segments"].as_array().unwrap();
        assert_eq!(parts.len() + 1, t.stops.len());
        assert_eq!(parts.len(), t.running_minutes.len());
        for (i, (part, minutes)) in parts.iter().zip(t.running_minutes).enumerate() {
            assert_eq!(
                part["from"].as_str().unwrap().trim_end_matches('站'),
                t.stops[i]
            );
            assert_eq!(
                part["to"].as_str().unwrap().trim_end_matches('站'),
                t.stops[i + 1]
            );
            assert!(
                part["theoretical_time_s"]
                    .as_f64()
                    .is_some_and(|s| s > 0. && s <= f64::from(minutes) * 60.),
                "{} {part}",
                t.code
            );
            sections += 1;
        }
    }
    assert_eq!(sections, 34);
}

#[test]
fn zhengzhou_shanghai_inputs_are_continuous_and_have_no_line_hints() {
    let mut codes = std::collections::HashSet::new();
    let mut sections = 0;
    for t in timetables() {
        let r = request(&t.code);
        assert!(codes.insert(t.code));
        assert_eq!(r["legs"].as_array().unwrap().len(), 1);
        let leg = &r["legs"][0];
        assert_eq!(leg.as_object().unwrap().len(), 4);
        assert_eq!(leg["mode"], "rail");
        assert_eq!(leg["from"], t.stops[0]);
        assert_eq!(leg["to"], *t.stops.last().unwrap());
        assert_eq!(leg["via"].as_array().unwrap().len() + 2, t.stops.len());
        assert_eq!(t.running_minutes.len() + 1, t.stops.len());
        assert!(t.running_minutes.iter().all(|&m| m > 0));
        sections += t.running_minutes.len();
    }
    assert_eq!(codes.len(), 8);
    assert_eq!(sections, 98);
}

#[test]
#[ignore = "requires a local China v3 database (see docs/validation.md)"]
fn zhengzhou_shanghai_routes_match_stop_order_and_time_bounds() {
    for t in timetables() {
        let code = &t.code;
        let result = run(code);
        let leg = &result["legs"][0];
        let parts = leg["segments"].as_array().unwrap();
        assert_eq!(parts.len(), t.running_minutes.len(), "{code}");
        assert_eq!(leg["checks"]["backtrack_m"], 0., "{code}");
        for (i, (part, minutes)) in parts.iter().zip(t.running_minutes).enumerate() {
            assert_eq!(part["from"], t.stops[i], "{code}");
            assert_eq!(part["to"], t.stops[i + 1], "{code}");
            assert!(part["distance_m"].as_f64().unwrap() > 0., "{code} {part}");
            // Even a partial sum above schedule is suspicious. A smaller
            // value cannot verify the line or the missing speed limits.
            assert!(
                part["theoretical_time_s"]
                    .as_f64()
                    .is_some_and(|s| s > 0. && s <= f64::from(minutes) * 60.),
                "{code} {part}, scheduled {minutes} min"
            );
        }
        if result["data_date"] != "2026-12-30" {
            continue;
        }
        let km = leg["distance_m"].as_f64().unwrap() / 1000.;
        assert!((950.0..1120.0).contains(&km), "{code} {km} km");
        let expanded = leg["diagnostics"]["expanded_states"].as_u64().unwrap();
        assert!(expanded < 60_000, "{code} expanded {expanded} states");
        match code.as_str() {
            "T2391" | "T3282" => {
                let diag = &leg["diagnostics"];
                assert_eq!(diag["attempts"], 1);
                let name = if code == "T2391" {
                    "上海松江"
                } else {
                    "海安"
                };
                let stop = diag["station_links"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["name"] == name)
                    .unwrap();
                let index = stop["stop_index"].as_u64().unwrap() as usize - 1;
                assert!(
                    stop["added_ways"]
                        .as_array()
                        .unwrap()
                        .contains(&leg["stations"][index]["way_id"])
                );
            }
            "G642" => assert!(expanded < 10_000, "G642 expanded {expanded} states"),
            "G1524" => {
                assert!((80_000.0..90_000.0).contains(&parts[6]["distance_m"].as_f64().unwrap()))
            }
            "V154" => {
                // Guard the old detours without blessing a particular
                // line between Nanjing and Shanghai as the scheduled route.
                assert!(parts[7]["distance_m"].as_f64().unwrap() < 200_000.);
                assert!(parts[8]["distance_m"].as_f64().unwrap() < 150_000.);
                // A legacy snapshot of the same date lacks the two bridge
                // corrections. Only check this outcome on a repaired graph.
                let meta = Command::new(env!("CARGO_BIN_EXE_rail"))
                    .args(["info", "--offline", "--region", "china"])
                    .output()
                    .unwrap();
                assert!(meta.status.success());
                let info: Value = serde_json::from_slice(&meta.stdout).unwrap();
                let applied = &info["corrections"]["applied"];
                if ["china-suzhou-jinghu-bridge", "china-nanjing-jinghu-bridge"]
                    .iter()
                    .all(|id| {
                        applied
                            .as_array()
                            .is_some_and(|v| v.iter().any(|item| item["id"] == *id))
                    })
                {
                    let intercity: f64 = leg["lines"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|line| line["name"] == "沪宁城际线")
                        .map(|line| line["distance_m"].as_f64().unwrap())
                        .sum();
                    assert!(
                        intercity < 2000.,
                        "V154 used {intercity} m of intercity track"
                    );
                }
            }
            _ => {}
        }
        eprintln!("{code}: {km:.2} km, {expanded} expanded states");
    }
}

// Same endpoints, different corridors. The only hints are the stops.
#[test]
#[ignore = "requires a local China v3 database (see docs/validation.md)"]
fn beijing_tianjin_selects_the_corridor_from_the_vias() {
    let via_wuqing = run("G6507");
    let via_langfang = run("G5007");
    for result in [&via_wuqing, &via_langfang] {
        assert_eq!(result["legs"][0]["checks"]["backtrack_m"], 0.);
    }
    if via_wuqing["data_date"] == "2026-12-30" {
        let intercity = &via_wuqing["legs"][0];
        assert_eq!(intercity["lines"][0]["name"], "京津城际线");
        assert_eq!(intercity["lines"][0]["percentage"], 100.);
        assert_eq!(intercity["stations"][0]["way_id"], 43047263);
        // The offset is measured from the station marker, not discounted.
        assert_eq!(intercity["stations"][0]["offset_m"], 116.2);
        let express = &via_langfang["legs"][0];
        assert_eq!(express["lines"][0]["name"], "京沪高速线");
        assert_eq!(express["segments"][2]["from"], "天津西");
        assert_eq!(express["segments"][2]["to"], "天津");
    }
}

// 12306 stops and running minutes, boarding 2027-01-02. No train codes,
// preferred lines or timings are supplied to the routing algorithm.
#[test]
#[ignore = "requires a local China v3 database (see docs/validation.md)"]
fn beijing_yinchuan_resolves_parallel_corridors_and_cross_line_stops() {
    let mut sections = 0;
    for row in include_str!("fixtures/beijing-yinchuan.jsonl").lines() {
        let t: Timetable = serde_json::from_str(row).unwrap();
        let code = t.code.as_str();
        let result = run(code);
        let leg = &result["legs"][0];
        let parts = leg["segments"].as_array().unwrap();
        assert_eq!(parts.len(), t.running_minutes.len());
        assert_eq!(parts.len() + 1, t.stops.len());
        assert_eq!(leg["checks"]["backtrack_m"], 0., "{code}");
        for (i, (part, minutes)) in parts.iter().zip(t.running_minutes).enumerate() {
            assert_eq!(
                part["from"].as_str().unwrap().trim_end_matches('站'),
                t.stops[i]
            );
            assert_eq!(part["to"], t.stops[i + 1]);
            assert!(
                part["theoretical_time_s"]
                    .as_f64()
                    .is_some_and(|s| s > 0. && s <= f64::from(minutes) * 60.),
                "{code} {part}"
            );
            sections += 1;
        }
        if result["data_date"] != "2026-12-30" {
            continue;
        }
        let km = |name| line_km(leg, name);
        let diag = &leg["diagnostics"];
        match code {
            "K77" => {
                assert!(km("包银高速线") > 500. && km("包兰线") == 0.);
                // Baotou and Yinchuan lack a member within the stop radius.
                // The 3 km discovery radius must still find this railway.
                for (segment, stops) in [(5, [false, true]), (6, [true, true]), (7, [true, false])]
                {
                    assert!(diag["shared_railways"].as_array().unwrap().iter().any(
                        |r| r["segment"] == segment
                            && r["relation_id"] == 12822748
                            && r["stop_candidates"] == serde_json::json!(stops)
                            && r["preferred"] == true
                    ));
                }
            }
            "V1177" => {
                assert!(km("包兰线") > 490. && km("包银高速线") == 0.);
                // Keep all service tracks. One of Fengtai's 12 candidates
                // cannot be reached from Beijing within this stage's limit.
                assert_eq!(leg["distance_m"], 1_307_854.7);
                assert_eq!(leg["stations"][1]["way_id"], 1034917347);
                assert_eq!(diag["candidates"][1].as_array().unwrap().len(), 12);
                assert!(
                    diag["unreachable_targets"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|t| t["segment"] == 1 && t["way_id"] == 1035129391_i64)
                );
                let expanded = diag["expanded_states"].as_u64().unwrap();
                let stages = diag["expanded_by_segment"].as_array().unwrap();
                assert_eq!(
                    expanded,
                    stages.iter().map(|n| n.as_u64().unwrap()).sum::<u64>()
                );
                assert!(stages[0].as_u64().unwrap() < 20_000 && expanded < 60_000);
                assert!((1..=10_000).contains(&diag["reachability_states"].as_u64().unwrap()));
            }
            "D267" => assert!(km("太中线") > 490. && km("定银线") > 170.),
            "G353" => {
                assert!(
                    km("京广高速线") > 640. && km("徐兰高速线") > 450. && km("银西高速线") > 530.
                );
                assert_eq!(km("陇海线"), 0.);
                assert!(diag["expanded_states"].as_u64().unwrap() < 60_000);
                assert!(!diag["station_sidings"].as_array().unwrap().is_empty());
                // One crossover run and one continuous siding across the via.
                assert_eq!(diag["service_cost"]["entries"], 2);
                for (index, method) in [(2, "extended"), (3, "direct")] {
                    let link = diag["station_links"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|x| x["stop_index"] == index + 1)
                        .unwrap();
                    assert_eq!(link["method"], method);
                    assert_eq!(link["relation_sides"], 2);
                    assert!(
                        link["connected_ways"]
                            .as_array()
                            .unwrap()
                            .contains(&leg["stations"][index]["way_id"])
                    );
                }
            }
            _ => panic!("unexpected train {code}"),
        }
    }
    assert_eq!(sections, 40);
}

// 12306 on 2027-01-02. T8215 continues as T8214 without a passenger
// transfer. Huzhou itself must not be added as an artificial stop.
#[test]
#[ignore = "requires a local China v3 database (see docs/validation.md)"]
fn shanghai_nanjing_routes_only_use_the_scheduled_stops() {
    let mut count = 0;
    for row in include_str!("fixtures/shanghai-nanjing.jsonl").lines() {
        let t: Timetable = serde_json::from_str(row).unwrap();
        let code = t.code.as_str();
        let input = request(code);
        let args = &input["legs"][0];
        assert_eq!(input["legs"].as_array().unwrap().len(), 1);
        assert_eq!(args["mode"], "rail");
        assert_eq!(args.as_object().unwrap().len(), 4);
        let result = run(code);
        let leg = &result["legs"][0];
        let sections = leg["segments"].as_array().unwrap();
        assert_eq!(sections.len(), t.running_minutes.len());
        assert_eq!(leg["checks"]["backtrack_m"], 0., "{code}");
        for (i, (s, minutes)) in sections.iter().zip(t.running_minutes).enumerate() {
            assert_eq!(s["from"], t.stops[i]);
            assert_eq!(s["to"], t.stops[i + 1]);
            assert!(
                s["theoretical_time_s"]
                    .as_f64()
                    .is_some_and(|n| n > 0. && n <= 60. * f64::from(minutes)),
                "{code} {s}"
            );
            count += 1;
        }
        if result["data_date"] != "2026-12-30" {
            continue;
        }
        let km = |name| line_km(leg, name);
        match code {
            "G1450" => assert!(km("京沪高速线") > 280.),
            "T7032" => assert!(km("沪宁城际线") > 295.),
            "G1052" => assert!(km("沪宁沿江高速线") > 250.),
            "V786" => {
                assert!(km("京沪线") > 300.);
                assert_eq!(km("沪宁城际线"), 0.);
                let shared = leg["diagnostics"]["shared_railways"].as_array().unwrap();
                for segment in 1..=6 {
                    assert!(shared.iter().any(|r| r["segment"] == segment
                        && r["relation_id"] == 163022
                        && r["preferred"] == true));
                }
                // The intercity line is 1.64 km from Kunshan. Keep it in
                // the comparison without treating it as a stopping track.
                for (segment, stops) in [(1, [true, false]), (2, [false, true])] {
                    assert!(shared.iter().any(|r| r["segment"] == segment
                        && r["relation_id"] == 1022200
                        && r["stop_candidates"] == serde_json::json!(stops)
                        && r["preferred"] == false));
                }
            }
            "T8215" => {
                assert!(km("沪苏湖高速线") > 150. && km("宁杭高速线") > 180.);
                let d = &leg["diagnostics"];
                let sidings = d["station_sidings"].as_array().unwrap();
                assert_eq!(sidings.len(), 2);
                assert!(sidings.iter().all(|s| s["segment"] == 3));
                assert_eq!(d["service_cost"]["entries"], 1);
                assert_eq!(d["service_cost"]["distance_m"], 1242.6);
                assert_eq!(d["service_cost"]["extra_cost_m"], 2985.3);
            }
            _ => panic!("unexpected train {code}"),
        }
    }
    assert_eq!(count, 30);
}

// 12306, 2027-01-02. Keep each ride continuous, including changes of
// train number. The two direct trains have identical routing inputs and
// different schedules, so their times cannot identify a corridor by stops.
fn chengdu_chongqing_timetables() -> impl Iterator<Item = Timetable> {
    include_str!("fixtures/chengdu-chongqing.jsonl")
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
}

#[test]
fn chengdu_chongqing_requests_have_no_line_or_time_hints() {
    let mut direct = Vec::new();
    let mut count = 0;
    for t in chengdu_chongqing_timetables() {
        let input = request(&t.code);
        assert_eq!(input["legs"].as_array().unwrap().len(), 1);
        let leg = &input["legs"][0];
        assert_eq!(leg["mode"], "rail");
        assert_eq!(leg.as_object().unwrap().len(), 4);
        assert_eq!(leg["via"].as_array().unwrap().len() + 2, t.stops.len());
        assert_eq!(t.running_minutes.len() + 1, t.stops.len());
        assert!(t.running_minutes.iter().all(|&m| m > 0));
        if t.stops.len() == 2 {
            direct.push((leg.clone(), t.running_minutes[0]));
        }
        count += 1;
    }
    assert_eq!(count, 7);
    assert_eq!(direct.len(), 2);
    assert_eq!(direct[0].0, direct[1].0);
    assert_ne!(direct[0].1, direct[1].1);
}

#[test]
#[ignore = "requires a local China v3 database (see docs/validation.md)"]
fn chengdu_chongqing_cross_line_routes_follow_stops_and_time_bounds() {
    let mut sections = 0;
    for t in chengdu_chongqing_timetables().filter(|t| t.stops.len() > 2) {
        let code = &t.code;
        let result = run(code);
        let leg = &result["legs"][0];
        let parts = leg["segments"].as_array().unwrap();
        assert_eq!(parts.len(), t.running_minutes.len(), "{code}");
        for (i, (part, minutes)) in parts.iter().zip(t.running_minutes).enumerate() {
            assert_eq!(part["from"], t.stops[i], "{code}");
            assert_eq!(part["to"], t.stops[i + 1], "{code}");
            assert!(part["distance_m"].as_f64().unwrap() > 0., "{code} {part}");
            assert!(
                part["theoretical_time_s"]
                    .as_f64()
                    .is_some_and(|s| s > 0. && s <= f64::from(minutes) * 60.),
                "{code} {part}, scheduled {minutes} min"
            );
            sections += 1;
        }
        if code == "T8561" {
            // The blocked station throat used to force a 43.74 km reversal
            // at Neijiang North. Accept any continuous, short connection.
            assert!(leg["checks"]["backtrack_m"].as_f64().unwrap() <= 5_000.);
            assert!((15_000.0..25_000.0).contains(&parts[1]["distance_m"].as_f64().unwrap()));
            assert!((390_000.0..425_000.0).contains(&leg["distance_m"].as_f64().unwrap()));
        }
        if code == "T8577" && result["data_date"] == "2026-12-30" {
            let diag = &leg["diagnostics"];
            assert_eq!(diag["reversal_retry"]["reason"], "turn");
            assert_eq!(diag["reversal_retry"]["first_turns"], 1);
            assert_eq!(diag["reversal_cost"]["turns"], 1);
            assert_eq!(diag["reversal_cost"]["extra_cost_m"], 10_000.);
            assert_eq!(leg["checks"]["backtrack_m"], 1259.9);
        }
    }
    assert_eq!(sections, 36);
}

// before/after are the immediately adjacent stops of the same service
// outside the passenger's ride.
#[derive(serde::Deserialize)]
struct ContextTimetable {
    #[serde(flatten)]
    ride: Timetable,
    before: Option<String>,
    after: Option<String>,
}

fn check_context_request(schedule: &ContextTimetable) -> Value {
    let t = &schedule.ride;
    let input = request(&t.code);
    assert_eq!(input["legs"].as_array().unwrap().len(), 1);
    let leg = &input["legs"][0];
    assert_eq!(leg["mode"], "rail");
    assert!(leg["from"].is_string() && leg["to"].is_string());
    assert_eq!(leg["via"].as_array().unwrap().len() + 2, t.stops.len());
    // Only permit mode, from, via, to and the actual adjacent stops.
    assert_eq!(
        leg.as_object().unwrap().len(),
        4 + usize::from(schedule.before.is_some()) + usize::from(schedule.after.is_some())
    );
    for (key, stop) in [
        ("context_before", &schedule.before),
        ("context_after", &schedule.after),
    ] {
        assert_eq!(
            leg.get(key).map(|v| v.as_array().unwrap().len()),
            stop.as_ref().map(|_| 1)
        );
    }
    assert_eq!(t.running_minutes.len() + 1, t.stops.len());
    assert!(t.running_minutes.iter().all(|&m| m > 0));
    input
}

fn station_name(name: &Value) -> &str {
    name.as_str()
        .unwrap()
        .trim_end_matches(" (国铁)")
        .trim_end_matches('站')
}

fn run_context_ride(schedule: &ContextTimetable) -> Value {
    let t = &schedule.ride;
    let code = t.code.as_str();
    let result = run_request(check_context_request(schedule));
    let leg = &result["legs"][0];
    let diag = &leg["diagnostics"];
    let parts = leg["segments"].as_array().unwrap();
    assert_eq!(parts.len(), t.running_minutes.len(), "{code}");
    assert_eq!(leg["stations"].as_array().unwrap().len(), t.stops.len());
    assert_eq!(diag["selection"].as_array().unwrap().len(), t.stops.len());
    assert_eq!(
        diag["expanded_by_segment"].as_array().unwrap().len(),
        parts.len()
    );
    assert_eq!(leg["checks"]["backtrack_m"], 0., "{code}");
    for (side, stop) in [("before", &schedule.before), ("after", &schedule.after)] {
        let actual = diag["context"][side]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| station_name(&s["name"]));
        assert!(actual.eq(stop.as_deref()), "{code} {side}");
    }
    for (i, (s, &minutes)) in parts.iter().zip(&t.running_minutes).enumerate() {
        assert_eq!(s["index"], i + 1, "{code}");
        assert_eq!(station_name(&s["from"]), t.stops[i], "{code}");
        assert_eq!(station_name(&s["to"]), t.stops[i + 1], "{code}");
        assert!(
            s["theoretical_time_s"]
                .as_f64()
                .is_some_and(|n| n > 0. && n <= 60. * f64::from(minutes)),
            "{code} {s}"
        );
    }
    result
}

// 12306, 2027-01-02. V551 arrives the next day.
fn nanjing_hangzhou() -> impl Iterator<Item = ContextTimetable> {
    include_str!("fixtures/nanjing-hangzhou.jsonl")
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
}

#[test]
fn nanjing_hangzhou_inputs_only_supply_ride_and_adjacent_stops() {
    let mut count = 0;
    let mut sections = 0;
    for schedule in nanjing_hangzhou() {
        let input = check_context_request(&schedule);
        let leg = &input["legs"][0];
        let t = &schedule.ride;
        assert_eq!(leg["from"], t.stops[0]);
        assert_eq!(leg["to"], t.stops.last().unwrap().as_str());
        for (key, stop) in [
            ("context_before", schedule.before),
            ("context_after", schedule.after),
        ] {
            assert_eq!(leg.get(key).cloned(), stop.map(|s| serde_json::json!([s])));
        }
        if t.code == "V551" {
            assert_eq!(t.running_minutes.last(), Some(&189));
        }
        count += 1;
        sections += t.running_minutes.len();
    }
    assert_eq!((count, sections), (6, 39));
}

#[test]
#[ignore = "requires a local China v3 database (see docs/validation.md)"]
fn nanjing_hangzhou_context_does_not_extend_the_six_rides() {
    for schedule in nanjing_hangzhou() {
        let code = schedule.ride.code.as_str();
        let result = run_context_ride(&schedule);
        let leg = &result["legs"][0];
        let diag = &leg["diagnostics"];
        if result["data_date"] != "2026-12-30" {
            continue;
        }
        let km = |name| line_km(leg, name);
        match code {
            "G7695" => assert!(km("宁杭高速线") > 250.),
            "K9025" => {
                assert!(km("宁安客专线") > 90. && km("合杭高速线") > 180. && km("宁杭高速线") > 60.)
            }
            "G7507" => assert!(km("京沪高速线") > 280. && km("沪昆高速线") > 150.),
            "T7295" => assert!(
                km("京港高速线") > 130. && km("池黄高速线") > 120. && km("杭昌高速线") > 285.
            ),
            "V551" => assert!(km("宁芜线") > 120. && km("皖赣线") > 50. && km("宣杭线") > 195.),
            "D125" => {
                assert!(km("京沪线") > 275. && km("沪昆线") > 155.);
                assert_eq!(km("沪宁城际线"), 0.);
                assert!((465_000.0..480_000.0).contains(&leg["distance_m"].as_f64().unwrap()));
                // A rejected turn near a disconnected projection must not
                // reopen the entire Wuxi approach before track expansion.
                assert!(diag["expanded_states"].as_u64().unwrap() < 75_000);
                // Without Xuzhou the highspeed tag alone must not break
                // the tie. The shorter physical path may still win.
                let mut plain = request(code);
                plain["legs"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("context_before");
                let baseline = run_request(plain);
                for (d, has_context) in [(diag, true), (&baseline["legs"][0]["diagnostics"], false)]
                {
                    let shared = d["shared_railways"].as_array().unwrap();
                    for segment in 1..=2 {
                        for relation in [163022, 1022200] {
                            let line = shared
                                .iter()
                                .find(|r| r["segment"] == segment && r["relation_id"] == relation)
                                .unwrap();
                            assert_eq!(
                                line["preferred"].as_bool(),
                                has_context.then_some(relation == 163022)
                            );
                        }
                    }
                }
            }
            _ => panic!("unexpected train {code}"),
        }
    }
}

// 12306, boarding in Beijing on 2027-01-03. V726 becomes V727 at
// Beijing. N182 is shown as N183 from Tangshan North. Both remain
// single rides, including the adjacent stops across the number change.
fn beijing_shenyang() -> impl Iterator<Item = ContextTimetable> {
    include_str!("fixtures/beijing-shenyang.jsonl")
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
}

#[test]
fn beijing_shenyang_requests_only_supply_stations_and_context() {
    let mut codes = std::collections::HashSet::new();
    let mut sections = 0;
    for schedule in beijing_shenyang() {
        let input = check_context_request(&schedule);
        let leg = &input["legs"][0];
        for key in ["from", "to", "via", "context_before", "context_after"] {
            if let Some(value) = leg.get(key) {
                let ids = value
                    .as_array()
                    .map_or(std::slice::from_ref(value), Vec::as_slice);
                for id in ids {
                    let station = id.as_str().unwrap().strip_prefix('n').unwrap();
                    assert!(station.parse::<u64>().is_ok());
                }
            }
        }
        sections += schedule.ride.running_minutes.len();
        assert!(codes.insert(schedule.ride.code));
    }
    assert_eq!((codes.len(), sections), (7, 52));
}

#[test]
#[ignore = "requires a local China v3 database (see docs/validation.md)"]
fn beijing_shenyang_tangshan_departures_continue_north_without_reversing() {
    for schedule in beijing_shenyang() {
        let code = schedule.ride.code.as_str();
        let result = run_context_ride(&schedule);
        if result["data_date"] != "2026-12-30" {
            continue;
        }
        let leg = &result["legs"][0];
        let km = |name| line_km(leg, name);
        match code {
            "G155" => assert!(km("京哈高速线") > 670.),
            "N182" => assert!(km("京哈线") > 680.),
            "V429" => {
                assert!(km("京哈线") > 300. && km("沈山线") > 380.);
                let diag = &leg["diagnostics"];
                assert!(diag["reversal_retry"].is_null());
                // Searching all approaches within the 10 km window used
                // to expand 25,479 states despite no turn on the route.
                assert!(diag["expanded_states"].as_u64().unwrap() < 20_000);
            }
            "V95" => assert!(km("沟海线") > 95. && km("沈大线") > 125.),
            // No intermediate stop before Shanhaiguan identifies the exact approach.
            "V727" => assert!(km("锦承线") > 40. && km("新义线") > 120. && km("高新线") > 55.),
            "V15" | "V1549" => {
                // The old winner reversed 5172.4 m at Tangshan to take the
                // southern shortcut. The retry could exhaust the state budget.
                let diag = &leg["diagnostics"];
                assert_eq!(diag["attempts"], 1, "{code}");
                assert!(km("津山线") > 285., "{code}");
                assert_eq!(km("丰胥线") + km("七滦线"), 0., "{code}");
                if code == "V15" {
                    // A single shared railway continues after Tangshan.
                    assert!(diag["shared_railways"].as_array().unwrap().iter().any(
                        |r| r["segment"] == 3
                            && r["relation_id"] == 3006633
                            && r["preferred"] == true
                    ));
                    assert!(km("沈山线") > 390.);
                } else {
                    assert!(km("沟海线") > 95. && km("沈大线") > 125.);
                }
            }
            _ => panic!("unexpected train {code}"),
        }
    }
}
