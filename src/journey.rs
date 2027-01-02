mod segment;

use crate::{
    failure,
    geo::{self, Point},
    preview, problem,
    routing::{self, Leg, Route, Span, round},
    store,
};
use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path, time::Instant};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    legs: Vec<Leg>,
    title: Option<String>,
    pub region: Option<String>,
}
impl Spec {
    pub fn single(leg: Leg) -> Self {
        Self {
            legs: vec![leg],
            title: None,
            region: None,
        }
    }
}
pub struct Options<'a> {
    pub details: bool,
    pub summary: bool,
    pub diagnostics: bool,
    pub lang: Option<&'a str>,
    pub preview: Option<preview::Target<'a>>,
}

fn overlaps(db: &Connection, spans: &[Span]) -> Result<(f64, f64)> {
    let mut intervals = HashMap::<i64, Vec<(f64, i32, i32)>>::new();
    for s in spans {
        let [a, b] = s.span;
        let events = intervals.entry(s.way_id).or_default();
        let (f, r) = if a < b { (1, 0) } else { (0, 1) };
        events.push((a.min(b), f, r));
        events.push((a.max(b), -f, -r));
    }
    let (mut repeated, mut backward) = (0., 0.);
    for (wid, mut events) in intervals {
        if events.len() <= 2 {
            continue;
        }
        events.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut f, mut r) = (0, 0);
        for w in events.windows(2) {
            f += w[0].1;
            r += w[0].2;
            if f + r > 1 && w[1].0 > w[0].0 {
                let line = store::shape(db, wid)?;
                let d = geo::length(&geo::slice(&line.points, w[0].0, w[1].0));
                repeated += d * (f + r - 1) as f64;
                backward += d * f.min(r) as f64;
            }
        }
    }
    Ok((repeated, backward))
}

struct Track {
    leg: usize,
    points: Vec<Point>,
    colour: String,
}
fn report(
    db: &Connection,
    route: Route,
    opts: &Options,
    index: usize,
    mut tracks: Option<&mut Vec<Track>>,
    kml: bool,
) -> Result<Value> {
    let mut totals: Vec<(Option<String>, f64)> = vec![];
    let mut runs: Vec<(Option<String>, f64)> = vec![];
    let mut translations = HashMap::new();
    let (mut prev_name, mut prev_speed) = (None, None);
    let (mut switches, mut speed_changes) = (0, 0);
    let mut total = 0.;
    let mut segments = Vec::with_capacity(route.segment_ends.len());
    let mut stats = segment::Stats::default();
    let mut crossovers = Vec::new();
    let mut sidings = Vec::new();
    let mut service_tracks = Vec::new();
    let mut other_service = false;
    let mut labels = db.prepare_cached(
        "SELECT coalesce(name,ref),highspeed,labels,maxspeed,service FROM ways WHERE id=?",
    )?;
    for (pos, s) in route.spans.iter().enumerate() {
        let line = store::shape(db, s.way_id)?;
        let points = geo::slice(&line.points, s.span[0], s.span[1]);
        let dist = geo::length(&points);
        let (name, speed, group): (Option<String>, Option<String>, Option<i64>) = labels
            .query_row([s.way_id], |r| {
                stats.add(dist, r.get_ref(3)?.as_str_or_null()?);
                let service = r.get_ref(4)?.as_str_or_null()?;
                if let Some(kind) = service {
                    other_service |= !matches!(kind, "siding" | "crossover");
                    if opts.diagnostics {
                        service_tracks.push(json!({"segment":segments.len()+1, "way_id":s.way_id,
                            "service":kind, "distance_m":round(dist)}));
                    }
                }
                if service == Some("siding") {
                    sidings.push(json!({"segment":segments.len()+1, "way_id":s.way_id, "distance_m":round(dist)}));
                }
                if opts.diagnostics && service == Some("crossover") {
                    // Either end can be a fractional stop projection.
                    // One edge plus each strictly interior junction.
                    let a = s.span[0].min(s.span[1]).floor() as usize + 1;
                    let b = s.span[0].max(s.span[1]).ceil() as usize;
                    let edges = 1 + line.nodes[a..b].iter().filter(|n| n.1).count();
                    crossovers.push(json!({"segment": segments.len()+1, "way_id": s.way_id,
                        "distance_m": round(dist), "edges": edges}));
                }
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        if pos + 1 == route.segment_ends[segments.len()] {
            segments.push(std::mem::take(&mut stats).finish(segments.len(), &route.stops));
        }
        if let Some(lang) = opts.lang
            && let Some(n) = &name
            && translations.get(n).is_none_or(|v| v == n)
        {
            translations.insert(n.clone(), store::display(db, group, lang, n)?);
        }
        if let Some(row) = totals.iter_mut().find(|t| t.0 == name) {
            row.1 += dist
        } else {
            totals.push((name.clone(), dist))
        }
        if let Some(row) = runs.last_mut()
            && row.0 == name
        {
            row.1 += dist
        } else {
            runs.push((name.clone(), dist))
        }
        if name.is_some() {
            switches += i32::from(prev_name.is_some() && prev_name != name);
            prev_name = name;
        }
        if matches!(speed.as_deref(), Some("yes" | "no")) {
            speed_changes += i32::from(prev_speed.is_some() && prev_speed != speed);
            prev_speed = speed;
        }
        total += dist;
        if let Some(out) = tracks.as_deref_mut() {
            let colour = if kml {
                store::colour(db, s.way_id, index)?
            } else {
                String::new()
            };
            if let Some(prev) = out.last_mut()
                && prev.leg == index
                && prev.colour == colour
                && prev.points.last() == points.first()
            {
                prev.points.extend_from_slice(&points[1..]);
            } else {
                out.push(Track {
                    leg: index,
                    points,
                    colour,
                })
            }
        }
    }
    let (repeated, backward) = overlaps(db, &route.spans)?;
    let direct = geo::length(
        &route
            .stops
            .iter()
            .map(|s| serde_json::from_value(s["point"].clone()))
            .collect::<serde_json::Result<Vec<_>>>()?,
    );
    let ratio = if direct > 0. {
        Some(total / direct)
    } else {
        None
    };
    let mut max: f64 = 0.;
    let mut offsets = vec![];
    for (i, s) in route.stops.iter().enumerate() {
        let m = s["offset_m"].as_f64().unwrap();
        max = max.max(m);
        if m > if s["kind"] == "coordinate" { 50. } else { 100. } {
            offsets.push(json!({"index":i+1,"name":s["name"],"offset_m":m,"way_id":s["way_id"]}));
        }
    }
    let mut alerts = vec![];
    if ratio.is_some_and(|n| n > 1.6) && total - direct > 1000. {
        alerts.push("detour")
    }
    if backward >= 100. {
        alerts.push("backtrack")
    }
    if repeated >= 100. {
        alerts.push("repeated_track")
    }
    if !offsets.is_empty() {
        alerts.push("large_offset")
    }
    if switches >= 5 && switches as f64 * 10000. > total {
        alerts.push("frequent_line_changes")
    }
    if !sidings.is_empty() {
        alerts.push("station_siding")
    }
    if other_service {
        alerts.push("service_track")
    }
    if route.stops.iter().any(|s| s.get("service").is_some()) {
        alerts.push("service_stop")
    }
    if speed_changes > 0 {
        alerts.push("highspeed_change")
    }
    let line = |(name, m): &(Option<String>, f64)| {
        let mut v = json!({"name":name,"distance_m":round(*m)});
        if opts.lang.is_some() {
            v["display_name"] = json!(name.as_ref().and_then(|n| translations.get(n)))
        }
        v
    };
    let lines = totals
        .iter()
        .map(|t| {
            let mut v = line(t);
            v["percentage"] = json!(if total > 0. {
                (t.1 / total * 10000.).round_ties_even() / 100.
            } else {
                0.
            });
            v
        })
        .collect::<Vec<_>>();
    let mut out = json!({"name":route.title,"mode":route.mode,"lines":lines,"distance_m":round(total),
        "way_count":route.spans.len(),"stations":route.stops,"segments":segments,
        "checks":{"alerts":alerts,"direct_m":round(direct),"detour_ratio":ratio.map(|v|(v*1000.).round_ties_even()/1000.),
        "repeated_m":round(repeated),"backtrack_m":round(backward),"large_offsets":offsets,
        "max_offset_m":max,"line_changes":switches,"highspeed_changes":speed_changes}});
    if opts.details {
        out["path"] = json!(route.spans);
        out["line_sequence"] = json!(runs.iter().map(line).collect::<Vec<_>>())
    }
    if opts.diagnostics {
        out["diagnostics"] = route.diagnostics;
        out["diagnostics"]["crossovers"] = json!(crossovers);
        out["diagnostics"]["station_sidings"] = json!(sidings);
        out["diagnostics"]["service_tracks"] = json!(service_tracks);
    }
    Ok(out)
}

pub fn plan(
    db: &Connection,
    info: &Value,
    spec: Spec,
    opts: &Options,
    output: Option<&Path>,
) -> Result<Value> {
    let started = Instant::now();
    ensure!(
        (1..=100).contains(&spec.legs.len()),
        "expected 1 to 100 legs"
    );
    if let Some(region) = spec.region {
        ensure!(info["region"] == region, "region mismatch")
    }
    let mut legs = vec![];
    let mut tracks = vec![];
    let as_kml = output
        .and_then(Path::extension)
        .is_some_and(|e| e.eq_ignore_ascii_case("kml"));
    let mut total = 0.;
    let mut warnings = vec!["基于 OSM 轨道和站点偏移推算，未核实车次、站台或调度。".to_owned()];
    for (i, l) in spec.legs.iter().enumerate() {
        let route =
            routing::route_with_diagnostics(db, l, opts.lang, opts.diagnostics).map_err(|err| {
                let mut fields = failure(err);
                let code = fields["code"].as_str().unwrap().to_owned();
                let msg = fields["error"].as_str().unwrap().to_owned();
                fields["leg"] = (i + 1).into();
                if opts.diagnostics {
                    fields["diagnostics"]["elapsed_ms"] =
                        json!(started.elapsed().as_secs_f64() * 1000.);
                    fields["diagnostics"]["process_peak_mib"] = json!(crate::memory::peak_mib());
                }
                problem(&code, &msg, fields)
            })?;
        let mut leg = report(
            db,
            route,
            opts,
            i,
            (output.is_some() || opts.preview.is_some()).then_some(&mut tracks),
            as_kml || opts.preview.is_some(),
        )?;
        let alerts = leg["checks"]["alerts"].as_array().unwrap();
        if !alerts.is_empty() {
            warnings.push(format!(
                "第 {} 段请核查 {}",
                i + 1,
                alerts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        for offset in leg["checks"]["large_offsets"].as_array().unwrap() {
            warnings.push(format!(
                "第 {} 段第 {} 个点 {} 距选用轨道 w{} 有 {} 米，请核对。",
                i + 1,
                offset["index"],
                offset["name"].as_str().unwrap(),
                offset["way_id"],
                offset["offset_m"]
            ));
        }
        for s in leg["stations"].as_array().unwrap() {
            if let Some(service) = s["service"].as_str() {
                warnings.push(format!(
                    "{} 选用 w{}（service={service}），请核实该轨道的实际用途。",
                    s["name"].as_str().unwrap(),
                    s["way_id"]
                ));
            }
            if let Some(nearest) = s["nearest_way_id"].as_i64() {
                warnings.push(format!(
                    "{} 按全程里程和站点偏移综合选轨，已从 w{nearest} 改用 w{}。",
                    s["name"].as_str().unwrap(),
                    s["way_id"]
                ));
            }
        }
        if opts.summary {
            leg.as_object_mut().unwrap().remove("stations");
        }
        total += leg["distance_m"].as_f64().unwrap();
        legs.push(leg);
    }
    if let Some(file) = output {
        // Keep non-KML output independent of colour changes in the optional map.
        let mut joined = Vec::<Track>::new();
        if opts.preview.is_some() && !as_kml {
            for t in &tracks {
                if let Some(prev) = joined.last_mut()
                    && prev.leg == t.leg
                    && prev.points.last() == t.points.first()
                {
                    prev.points.extend_from_slice(&t.points[1..]);
                } else {
                    joined.push(Track {
                        leg: t.leg,
                        points: t.points.clone(),
                        colour: String::new(),
                    });
                }
            }
        }
        export(
            file,
            spec.title.as_deref().unwrap_or("轨道行程"),
            &legs,
            if joined.is_empty() { &tracks } else { &joined },
        )?
    }
    let mut result = json!({"ok":true,"region":info["region"],"data_date":info["data_date"],"estimated":true,
        "warnings":warnings,"distance_m":round(total),"legs":legs,"output":output});
    if let Some(target) = opts.preview {
        let lines = tracks
            .iter()
            .map(|track| {
                let rgb = u32::from_str_radix(&track.colour, 16).unwrap_or(0x1976d2);
                preview::Line {
                    name: legs[track.leg]["name"].as_str().unwrap_or(""),
                    rgb: [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8],
                    points: &track.points,
                }
            })
            .collect::<Vec<_>>();
        result["preview"] =
            preview::render(&lines, target, total).map_err(|e| preview::failed(e, output))?;
    }
    if opts.diagnostics {
        result["diagnostics"] = json!({
            "elapsed_ms": started.elapsed().as_secs_f64() * 1000.,
            "process_peak_mib": crate::memory::peak_mib(),
        })
    }
    Ok(result)
}

fn xml(text: &str) -> String {
    text.chars()
        .filter(|c| *c >= ' ' || matches!(c, '\t' | '\n' | '\r'))
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn export(file: &Path, title: &str, legs: &[Value], tracks: &[Track]) -> Result<()> {
    use std::io::Write;
    let name = |t: &Track| legs[t.leg]["name"].as_str().unwrap();
    let ext = file
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let parent = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    let mut out = std::io::BufWriter::new(&mut tmp);
    match ext.as_str() {
        "kml" => {
            writeln!(
                out,
                r#"<?xml version="1.0" encoding="UTF-8"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document><name>{}</name>"#,
                xml(title)
            )?;
            for t in tracks {
                let c = &t.colour;
                writeln!(
                    out,
                    "<Placemark><name>第 {} 段 · {}</name><Style><LineStyle><color>ff{}{}{}</color><width>4</width></LineStyle></Style><MultiGeometry><LineString><tessellate>1</tessellate><coordinates>",
                    t.leg + 1,
                    xml(name(t)),
                    &c[4..6],
                    &c[2..4],
                    &c[..2]
                )?;
                for [lat, lon] in &t.points {
                    writeln!(out, "{lon},{lat},0")?
                }
                writeln!(
                    out,
                    "</coordinates></LineString></MultiGeometry></Placemark>"
                )?;
            }
            writeln!(out, "</Document></kml>")?;
        }
        "gpx" => {
            writeln!(
                out,
                r#"<?xml version="1.0" encoding="UTF-8"?><gpx xmlns="http://www.topografix.com/GPX/1/1" version="1.1" creator="Rail Explorer"><trk><name>{}</name>"#,
                xml(title)
            )?;
            for t in tracks {
                writeln!(out, "<trkseg>")?;
                for [lat, lon] in &t.points {
                    writeln!(out, r#"<trkpt lat="{lat}" lon="{lon}"/>"#)?
                }
                writeln!(out, "</trkseg>")?;
            }
            writeln!(out, "</trk></gpx>")?;
        }
        "geojson" => {
            let features=tracks.iter().map(|t|json!({"type":"Feature","properties":{"leg":t.leg+1,"name":name(t)},
                "geometry":{"type":"LineString","coordinates":t.points.iter().map(|[lat,lon]|[lon,lat]).collect::<Vec<_>>()}})).collect::<Vec<_>>();
            serde_json::to_writer(
                &mut out,
                &json!({"type":"FeatureCollection","name":title,"features":features}),
            )?;
        }
        _ => anyhow::bail!("choose .kml, .gpx or .geojson"),
    }
    out.flush()?;
    drop(out);
    tmp.persist_noclobber(file)?;
    Ok(())
}
