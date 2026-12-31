//! KML and route preview. Project only the supplied geometry; never open KML links.
mod draw;
mod tiles;

use crate::{
    geo::{self, Point},
    network, problem,
    routing::round,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs::File, io::Write, path::Path};

const MAX_KML: u64 = 32 * 1024 * 1024;
const HEADER: i32 = 104;
const FOOTER: i32 = 48;
type Rgb = [u8; 3];
pub(crate) struct Line<'a> {
    pub name: &'a str,
    pub rgb: Rgb,
    pub points: &'a [Point],
}
struct Parsed<'a> {
    name: &'a str,
    rgb: Rgb,
    points: Vec<Point>,
}

fn parse<'a>(doc: &'a roxmltree::Document<'_>) -> Result<Vec<Parsed<'a>>> {
    use std::collections::HashMap;
    let mut result = Vec::new();
    let mut styles = HashMap::new();
    for node in doc.descendants().filter(|n| n.has_tag_name("Style")) {
        if let Some(id) = node.attribute("id") {
            styles.insert(id, node);
        }
    }
    let mut count = 0;
    for mark in doc.descendants().filter(|n| n.has_tag_name("Placemark")) {
        let child = |s: &str| mark.children().find(|n| n.has_tag_name(s));
        let mut name = child("name").and_then(|n| n.text()).unwrap_or("").trim();
        if let Some((prefix, rest)) = name.split_once('·')
            && prefix.starts_with('第')
            && prefix.trim_end().ends_with('段')
        {
            name = rest.trim();
        }
        let style = child("Style").or_else(|| {
            styles
                .get(child("styleUrl")?.text()?.trim().strip_prefix('#')?)
                .copied()
        });
        let rgb = style
            .and_then(|s| s.children().find(|n| n.has_tag_name("LineStyle")))
            .and_then(|s| s.children().find(|n| n.has_tag_name("color")))
            .and_then(|n| n.text())
            .map(str::trim)
            .filter(|v| v.len() == 8)
            .and_then(|v| u32::from_str_radix(v, 16).ok())
            .map(|abgr| [abgr as u8, (abgr >> 8) as u8, (abgr >> 16) as u8])
            .unwrap_or([25, 118, 210]);
        for coords in mark.descendants().filter(|n| {
            n.has_tag_name("coordinates")
                && n.parent().is_some_and(|p| p.has_tag_name("LineString"))
        }) {
            let mut points = vec![];
            for text in coords.text().unwrap_or("").split_whitespace() {
                count += 1;
                ensure!(count <= 1_000_000, "KML has too many points");
                let mut split = text.split(',');
                let lon = split.next().context("Missing longitude")?.parse()?;
                let lat = split.next().context("Missing latitude")?.parse()?;
                points.push([lat, lon]);
            }
            if points.len() >= 2 {
                result.push(Parsed { name, rgb, points })
            }
        }
    }
    ensure!(!result.is_empty(), "KML contains no LineString tracks");
    Ok(result)
}

#[derive(Clone, Copy, Debug)]
pub struct Size(u32, u32);
impl std::str::FromStr for Size {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        let (a, b) = s.split_once(['x', 'X']).context("Expected WIDTHxHEIGHT")?;
        let (w, h) = (a.parse::<u32>()?, b.parse::<u32>()?);
        ensure!(
            (600..=3200).contains(&w) && (600..=3200).contains(&h) && w.max(h) * 2 <= w.min(h) * 5,
            "Each side must be 600–3200 pixels, aspect ratio at most 2.5"
        );
        Ok(Self(w, h))
    }
}
#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub path: &'a Path,
    pub size: Option<Size>,
}
impl Target<'_> {
    pub fn validate(self, offline: bool) -> Result<()> {
        if offline {
            return Err(problem(
                "preview_offline",
                "PNG previews require online map access. Omit --preview to export offline.",
                json!({}),
            ));
        }
        ensure!(
            self.path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("png")),
            "Preview output must be .png"
        );
        ensure!(!self.path.try_exists()?, "Preview file already exists");
        ensure!(self.dir().is_dir(), "Preview directory does not exist");
        Ok(())
    }
    fn dir(&self) -> &Path {
        self.path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
    }
}
pub fn from_kml(path: &Path, target: Target<'_>) -> Result<Value> {
    let data = network::bounded(File::open(path)?, MAX_KML)?;
    let doc = roxmltree::Document::parse_with_options(
        std::str::from_utf8(&data)?.trim_start_matches('\u{feff}'),
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 500_000,
            ..Default::default()
        },
    )?;
    let parsed = parse(&doc)?;
    let lines = parsed
        .iter()
        .map(|p| Line {
            name: p.name,
            rgb: p.rgb,
            points: &p.points,
        })
        .collect::<Vec<_>>();
    let distance = lines.iter().map(|l| geo::length(l.points)).sum();
    render(&lines, target, distance)
}
pub fn failed(err: anyhow::Error, output: Option<&Path>) -> anyhow::Error {
    problem(
        "preview_failed",
        &format!("PNG preview failed: {err:#}"),
        json!({"output":output}),
    )
}
struct View {
    w: i32,
    h: i32,
    output: Size,
    z: u32,
    x: i32,
    y: i32,
    world: f64,
}
type PathPixels = Vec<(f32, f32)>;
fn project(lines: &[Line<'_>], size: Option<Size>) -> Result<(View, Vec<PathPixels>)> {
    let (mut left, mut top, mut right, mut bottom) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    let mut paths = vec![];
    let mut previous: Option<f64> = None;
    for segment in lines {
        let mut path = vec![];
        for &[lat, lon] in segment.points {
            ensure!(
                (-180.0..=180.0).contains(&lon) && (-85.05112878..=85.05112878).contains(&lat),
                "Point outside Web Mercator range"
            );
            let mut x = (lon + 180.) / 360.;
            if let Some(prev) = previous {
                x += (prev - x).round();
            }
            previous = Some(x);
            let y = (1. - lat.to_radians().tan().asinh() / std::f64::consts::PI) * 0.5;
            left = left.min(x);
            right = right.max(x);
            top = top.min(y);
            bottom = bottom.max(y);
            path.push((x, y));
        }
        ensure!(path.len() >= 2, "Insufficient track points");
        paths.push(path);
    }
    ensure!(!paths.is_empty(), "No tracks");
    let (dx, dy) = (right - left, bottom - top);
    let (w, h, out) = if let Some(out) = size {
        let k = 1240. / out.0.max(out.1) as f64;
        (
            (out.0 as f64 * k).round() as i32,
            (out.1 as f64 * k).round() as i32 - HEADER - FOOTER,
            out,
        )
    } else {
        let (w, h) = if dy > 1.3 * dx {
            (770, 1160)
        } else if dx > 1.5 * dy {
            (1040, 568)
        } else {
            (900, 900)
        };
        (
            w,
            h,
            Size((w * 3 / 2) as u32, ((h + HEADER + FOOTER) * 3 / 2) as u32),
        )
    };
    let mut z = 19;
    while z > 0
        && (dx * f64::from(256 << z) > f64::from(w - 144)
            || dy * f64::from(256 << z) > f64::from(h - 160.min(h / 2)))
    {
        z -= 1
    }
    let world = f64::from(256 << z);
    ensure!(
        dx * world <= f64::from(w - 10),
        "Track wraps around the world too many times"
    );
    let x = (((left + right) * world - f64::from(w)) * 0.5).round() as i32;
    let y = (((top + bottom) * world - f64::from(h)) * 0.5).round() as i32;
    let paths = paths
        .into_iter()
        .map(|p| {
            p.into_iter()
                .map(|(u, v)| {
                    (
                        (u * world - f64::from(x)) as f32,
                        (v * world - f64::from(y)) as f32 + HEADER as f32,
                    )
                })
                .collect()
        })
        .collect();
    Ok((
        View {
            w,
            h,
            output: out,
            z,
            x,
            y,
            world,
        },
        paths,
    ))
}
pub(crate) fn render(lines: &[Line<'_>], target: Target<'_>, metres: f64) -> Result<Value> {
    let (view, paths) = project(lines, target.size)?;
    let base = tiles::basemap(&view)?;
    let image = draw::paint(&view, &paths, lines, base, metres)?;
    let mut tmp = tempfile::NamedTempFile::new_in(target.dir())?;
    tmp.write_all(&image.encode_png()?)?;
    tmp.persist_noclobber(target.path)?;
    Ok(
        json!({"ok":true,"output":target.path,"width":view.output.0,"height":view.output.1,"zoom":view.z,
        "distance_m":round(metres),"segments":lines.len()}),
    )
}
