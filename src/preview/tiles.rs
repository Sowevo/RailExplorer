//! Fetch only visible OpenStreetMap tiles. Never use the cache in offline mode.
use crate::network;
use anyhow::{Context, Result, ensure};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, env, fs};
use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};

const OSM: &str = "https://tile.openstreetmap.org";
type Key = (u32, i32, i32);

#[derive(Default, Deserialize, Serialize)]
struct Metadata {
    expires: u64,
    etag: Option<String>,
    modified: Option<String>,
}

fn decode(raw: &[u8]) -> Result<Pixmap> {
    // Check IHDR dimensions before allocating a decoded image.
    ensure!(
        raw.get(16..24) == Some(&[0, 0, 1, 0, 0, 0, 1, 0][..]),
        "Expected a 256×256 map tile"
    );
    let tile = Pixmap::decode_png(raw)?;
    ensure!(
        tile.width() == 256 && tile.height() == 256,
        "Invalid tile dimensions"
    );
    Ok(tile)
}

fn get(client: &Client, (z, x, y): Key) -> Result<Pixmap> {
    let base = env::var("RAIL_TILE_URL").unwrap_or_else(|_| OSM.into());
    let url = network::url(
        &format!("{}/{z}/{x}/{y}.png", base.trim_end_matches('/')),
        true,
    )?;
    let source = if base == OSM {
        "osm".to_string()
    } else {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(base.as_bytes()))
    };
    let path = network::cache()?
        .join("tiles")
        .join(source)
        .join(format!("{z}/{x}/{y}.png"));
    let meta = path.with_extension("json");
    let mut old = fs::read(&path).ok().and_then(|data| decode(&data).ok());
    let mut req = client.get(url);
    let mut info = Metadata::default();
    if old.is_some() {
        info = fs::read(&meta)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        if info.expires > network::now() {
            return Ok(old.take().unwrap());
        }
        if let Some(value) = &info.etag {
            req = req.header("If-None-Match", value)
        }
        if let Some(value) = &info.modified {
            req = req.header("If-Modified-Since", value)
        }
    }
    let response = req.send()?.error_for_status()?;
    let headers = response.headers().clone();
    let header = |k: &str| headers.get(k).and_then(|value| value.to_str().ok());
    let (image, raw) = if response.status() == 304 {
        (old.context("304 without cached tile")?, None)
    } else {
        let data = network::bounded(response, 1024 * 1024)?;
        info = Metadata::default();
        (decode(&data)?, Some(data))
    };
    let controls = header("cache-control").unwrap_or("").to_lowercase();
    if controls.contains("no-store") {
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&meta);
    } else {
        let ttl = controls
            .split(',')
            .find_map(|s| s.trim().strip_prefix("max-age=")?.parse::<u64>().ok())
            .unwrap_or(7 * 86400);
        let age = header("age").and_then(|s| s.parse().ok()).unwrap_or(0);
        info.expires = if controls.contains("no-cache") {
            0
        } else {
            network::now().saturating_add(ttl.saturating_sub(age))
        };
        info.etag = header("etag").map(String::from).or(info.etag);
        info.modified = header("last-modified").map(String::from).or(info.modified);
        if let Some(bytes) = raw {
            network::write(&path, &bytes)?;
        }
        network::write(&meta, &serde_json::to_vec(&info)?)?;
    }
    Ok(image)
}

pub(super) fn basemap(view: &super::View) -> Result<Pixmap> {
    use rayon::prelude::*;
    let mut sheet = Pixmap::new(view.w as u32, view.h as u32).context("Invalid viewport")?;
    sheet.fill(Color::from_rgba8(223, 237, 243, 255));
    let count = 1i32 << view.z;
    let (ox, oy) = (view.x, view.y);
    let mut positions = BTreeMap::new();
    for x in ox.div_euclid(256)..=(ox + view.w - 1).div_euclid(256) {
        for y in oy.div_euclid(256).max(0)..=(oy + view.h - 1).div_euclid(256).min(count - 1) {
            positions
                .entry((view.z, x.rem_euclid(count), y))
                .or_insert_with(Vec::new)
                .push((x * 256 - ox, y * 256 - oy));
        }
    }
    eprintln!(
        "OpenStreetMap: zoom {}, {} visible tiles",
        view.z,
        positions.len()
    );
    let client = network::client(25)?;
    let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build()?;
    let tiles = pool.install(|| {
        positions
            .par_iter()
            .map(|(&key, places)| {
                Ok((
                    get(&client, key).with_context(|| format!("Tile {key:?}"))?,
                    places,
                ))
            })
            .collect::<Result<Vec<_>>>()
    })?;
    for (tile, places) in tiles {
        for &(x, y) in places {
            sheet.draw_pixmap(
                x,
                y,
                tile.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
    }
    Ok(sheet)
}
