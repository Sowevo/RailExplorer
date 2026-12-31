//! End-to-end network tests use only an ephemeral loopback server and synthetic data.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufRead, BufReader, Cursor, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
};
use tempfile::TempDir;

#[derive(Default)]
struct Feed {
    catalog: Value,
    zip: Vec<u8>,
    tile: Vec<u8>,
    requests: Vec<String>,
    bad_range: bool,
    truncate: bool,
    revalidate: bool,
}

fn respond(stream: &mut TcpStream, feed: &Mutex<Feed>) -> std::io::Result<()> {
    let mut raw = String::new();
    let mut reader = BufReader::new(&mut *stream);
    while reader.read_line(&mut raw)? != 0 && !raw.ends_with("\r\n\r\n") {}
    let raw = raw.to_lowercase();
    let mut f = feed.lock().unwrap();
    f.requests.push(raw.clone());
    let mut status = "200 OK";
    let mut headers = String::new();
    let mut bytes = Vec::new();
    if raw.starts_with("get /manifest ") {
        bytes = serde_json::to_vec(&f.catalog).unwrap()
    } else if raw.starts_with("get /db.zip ") {
        if let Some((_, value)) = raw.split_once("range: bytes=") {
            let start = value.split('-').next().unwrap().parse::<usize>().unwrap();
            status = "206 Partial Content";
            let advertised = if f.bad_range { start + 1 } else { start };
            headers = format!(
                "Content-Range: bytes {advertised}-{}/{}\r\n",
                f.zip.len() - 1,
                f.zip.len()
            );
            bytes = f.zip[start..].to_vec();
        } else {
            bytes = f.zip.clone()
        }
    } else if raw.starts_with("get /tiles/") && !f.tile.is_empty() {
        if raw.contains("if-none-match: \"v1\"") {
            status = "304 Not Modified";
        } else {
            bytes = f.tile.clone()
        }
        let age = if f.revalidate { 0 } else { 86400 };
        headers = format!("ETag: \"v1\"\r\nCache-Control: max-age={age}\r\n");
    } else {
        status = "404 Not Found";
    }
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\n{headers}Content-Length: {}\r\n\r\n",
        bytes.len()
    )?;
    if f.truncate && raw.starts_with("get /db.zip ") {
        bytes.truncate(100);
    }
    stream.write_all(&bytes)
}
struct Sandbox {
    root: TempDir,
    base: String,
    feed: Arc<Mutex<Feed>>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = TcpStream::connect(self.base.trim_start_matches("http://"));
        self.worker.take().unwrap().join().unwrap();
    }
}
impl Sandbox {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());
        let feed = Arc::new(Mutex::new(Feed::default()));
        let server = Arc::downgrade(&feed);
        let worker = thread::spawn(move || {
            for client in socket.incoming() {
                let mut stream = client.unwrap();
                let mut first = [0];
                if stream.peek(&mut first).unwrap_or(0) == 0 {
                    break;
                }
                let Some(f) = server.upgrade() else { break };
                let _ = respond(&mut stream, &f);
            }
        });
        Self {
            root,
            base,
            feed,
            worker: Some(worker),
        }
    }
    fn path(&self, s: &str) -> PathBuf {
        self.root.path().join(s)
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rail"));
        cmd.current_dir(self.root.path())
            .args(args)
            .env_remove("RAIL_DATA_DIR")
            .env_remove("RAIL_OFFLINE")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .env("RAIL_AUTO_UPDATE", "0d")
            .env("RAIL_CACHE_DIR", self.path("cache"))
            .env("RAIL_MANIFEST_URL", format!("{}/manifest", self.base))
            .env("RAIL_TILE_URL", format!("{}/tiles", self.base));
        cmd
    }
    fn run(&self, args: &[&str], ok: bool) -> Value {
        let out = self.cmd(args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(if ok { 0 } else { 1 }),
            "{args:?}: {out:?}"
        );
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["ok"], ok);
        v
    }
    fn ok(&self, args: &[&str]) -> Value {
        self.run(args, true)
    }
    fn requests(&self) -> usize {
        self.feed.lock().unwrap().requests.len()
    }
    fn snapshot(&self, version: &str) {
        let path = self.path(&format!("{version}.db"));
        rail_explorer::index::build("tests/fixtures/network.osm.pbf".as_ref(), &path, "sample")
            .unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "UPDATE metadata SET value=? WHERE key='data_date'",
            [json!("2025-01-01").to_string()],
        )
        .unwrap();
        db.execute(
            "UPDATE metadata SET value=? WHERE key='build_id'",
            [json!(version).to_string()],
        )
        .unwrap();
        drop(db);
        let (_, meta) = rail_explorer::index::open(&path).unwrap();
        let data = fs::read(path).unwrap();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("rail.db", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&data).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let mut f = self.feed.lock().unwrap();
        f.catalog = json!({"index_format":3,"regions":{"sample":{
            "region":"sample","index_format":3,"build_id":version,"data_date":meta["data_date"],"source_sha256":meta["source_sha256"],
            "url":format!("{}/db.zip",self.base),"size":data.len(),"compressed_size":bytes.len(),
            "sha256":format!("{:x}",Sha256::digest(&bytes)),"database_sha256":format!("{:x}",Sha256::digest(&data))
        }}});
        f.zip = bytes;
    }
    fn expire(&self) {
        let p = self.path("cache/regions/sample/managed.json");
        let mut state: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
        state["checked"] = 0.into();
        fs::write(p, state.to_string()).unwrap();
    }
}
const QUERY: &[&str] = &[
    "route", "--region", "sample", "--from", "Start", "--to", "End",
];
const INFO: &[&str] = &["info", "--region", "sample"];
#[test]
fn managed_install_refresh_fallback_pin_and_cleanup() {
    let s = Sandbox::new();
    s.snapshot("a");
    s.run(INFO, false);
    assert_eq!(
        s.run(&["data", "install", "sample", "--offline"], false)["code"],
        "data_offline"
    );
    s.ok(&["station", "Start", "--db", "a.db", "--region", "sample"]);
    assert_eq!(s.requests(), 0);
    let mut child = s.cmd(QUERY).stdout(Stdio::piped()).spawn().unwrap();
    assert_eq!(s.ok(QUERY)["distance_m"], 2245.9);
    assert!(child.wait().unwrap().success());
    assert_eq!(s.requests(), 2);
    let list = s.ok(&["data", "list", "--offline"]);
    assert_eq!(list["regions"][0]["installed"], true);
    let previous = s.ok(INFO);
    let path = PathBuf::from(previous["database"].as_str().unwrap());
    fs::write(&path, b"damaged").unwrap();
    s.ok(&["data", "install", "sample"]);
    assert_eq!(s.ok(INFO)["build_id"], "a");
    s.snapshot("b");
    assert_eq!(s.ok(&["data", "check"])["regions"][0]["update"], true);
    assert_eq!(s.ok(INFO)["build_id"], "a");
    s.expire();
    s.ok(QUERY);
    assert_eq!(s.ok(INFO)["build_id"], "b");
    let pin = s.ok(&["data", "rollback", "sample", "--offline"]);
    assert_eq!(pin["pinned"], true);
    assert_eq!(s.ok(INFO)["build_id"], "a");
    s.expire();
    let n = s.requests();
    s.ok(QUERY);
    s.ok(&["data", "list", "--offline"]);
    assert_eq!(s.requests(), n);
    s.ok(&["data", "update", "--all"]);
    assert_eq!(
        s.requests(),
        n + 1,
        "the previous generation should be reused"
    );
    s.snapshot("bad");
    s.feed.lock().unwrap().zip[10] ^= 1;
    s.expire();
    s.ok(QUERY);
    assert_eq!(s.ok(INFO)["build_id"], "b");
    let n = s.requests();
    s.ok(QUERY);
    assert_eq!(s.requests(), n);
    s.run(&["data", "update", "sample"], false);
    s.ok(&["data", "clean"]);
    s.ok(&["data", "rollback", "sample"]);
    assert_eq!(s.ok(INFO)["build_id"], "a");
    s.ok(&["data", "remove", "sample"]);
    s.run(INFO, false);
    assert!(s.path("a.db").is_file());
    s.run(&["data", "remove", "../"], false);
}

#[test]
fn partial_download_needs_matching_range_and_both_hashes() {
    let s = Sandbox::new();
    s.snapshot("one");
    s.feed.lock().unwrap().truncate = true;
    s.run(QUERY, false);
    s.run(INFO, false);
    {
        let mut f = s.feed.lock().unwrap();
        f.truncate = false;
        f.bad_range = true;
    }
    s.run(QUERY, false);
    s.feed.lock().unwrap().bad_range = false;
    s.ok(QUERY);
    assert!(
        s.feed
            .lock()
            .unwrap()
            .requests
            .iter()
            .any(|r| r.contains("range: bytes=100-"))
    );
    s.snapshot("two");
    s.feed.lock().unwrap().catalog["regions"]["sample"]["database_sha256"] = "0".repeat(64).into();
    s.run(&["data", "update", "sample"], false);
    assert_eq!(s.ok(INFO)["build_id"], "one");
    s.feed.lock().unwrap().catalog["regions"]["sample"]["index_format"] = 2.into();
    s.run(&["data", "update", "sample"], false);
    assert_eq!(s.ok(INFO)["build_id"], "one");
}

#[test]
fn preview_maps_local_tracks_revalidates_cache_and_rejects_offline() {
    let s = Sandbox::new();
    let mut tile = tiny_skia::Pixmap::new(256, 256).unwrap();
    tile.fill(tiny_skia::Color::WHITE);
    {
        let mut f = s.feed.lock().unwrap();
        f.tile = tile.encode_png().unwrap();
        f.revalidate = true;
    }
    fs::write(s.path("map.kml"),r##"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
    <Style id="test"><LineStyle><color>ff0000ff</color></LineStyle></Style>
    <NetworkLink><Link><href>http://127.0.0.1/ignored</href></Link></NetworkLink>
    <Placemark><styleUrl>#test</styleUrl><LineString><coordinates>179.9,10 -179.9,10</coordinates></LineString></Placemark>
    </Document></kml>"##).unwrap();
    let v = s.ok(&["preview", "map.kml", "-o", "map.png", "--size", "900x600"]);
    assert!(v["zoom"].as_u64().unwrap() > 8);
    let image = tiny_skia::Pixmap::load_png(s.path("map.png")).unwrap();
    assert_eq!((image.width(), image.height()), (900, 600));
    assert!(
        image
            .pixels()
            .iter()
            .any(|p| p.red() == 255 && p.green() == 0 && p.blue() == 0)
    );
    let n = s.requests();
    assert!(n > 0);
    s.feed.lock().unwrap().revalidate = false;
    s.ok(&["preview", "map.kml", "-o", "again.png", "--size", "900x600"]);
    assert_eq!(s.requests(), n * 2);
    assert!(
        s.feed
            .lock()
            .unwrap()
            .requests
            .iter()
            .skip(n)
            .all(|r| r.contains("if-none-match: \"v1\""))
    );
    s.ok(&[
        "preview",
        "map.kml",
        "-o",
        "cached.png",
        "--size",
        "900x600",
    ]);
    assert_eq!(s.requests(), n * 2);
    assert_eq!(
        fs::read(s.path("map.png")).unwrap(),
        fs::read(s.path("cached.png")).unwrap()
    );
    let v = s.run(
        &["preview", "map.kml", "-o", "offline.png", "--offline"],
        false,
    );
    assert_eq!(v["code"], "preview_offline");
    s.run(&["preview", "map.kml", "-o", "map.png"], false);
    assert!(!s.path("offline.png").exists());
    assert_eq!(s.requests(), n * 2);
}

#[test]
fn route_and_build_preserve_export_when_the_map_fails() {
    let s = Sandbox::new();
    s.snapshot("a");
    let args = [
        "route",
        "--from",
        "Start",
        "--to",
        "End",
        "--db",
        "a.db",
        "--preview",
        "out.png",
        "-o",
        "out.kml",
    ];
    let out = s.cmd(&args).env("RAIL_OFFLINE", "1").output().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["code"],
        "preview_offline"
    );
    assert_eq!(s.requests(), 0);
    assert!(!s.path("out.kml").exists());
    let v = s.run(&args, false);
    assert_eq!(v["code"], "preview_failed");
    assert_eq!(v["output"], "out.kml");
    assert!(s.path("out.kml").is_file() && !s.path("out.png").exists());
    let mut tile = tiny_skia::Pixmap::new(256, 256).unwrap();
    tile.fill(tiny_skia::Color::WHITE);
    s.feed.lock().unwrap().tile = tile.encode_png().unwrap();
    fs::write(
        s.path("spec.json"),
        r#"{"region":"sample","legs":[{"from":"Start","to":"End"}]}"#,
    )
    .unwrap();
    s.ok(&["build", "spec.json", "-o", "without.gpx"]);
    let r = s.ok(&[
        "build",
        "spec.json",
        "-o",
        "with.gpx",
        "--preview",
        "out.png",
        "--size",
        "600x700",
    ]);
    assert_eq!(r["preview"]["height"], 700);
    assert_eq!(
        fs::read(s.path("without.gpx")).unwrap(),
        fs::read(s.path("with.gpx")).unwrap()
    );
    assert!(s.path("out.png").exists());
    fs::write(s.path("bad.kml"),"<kml><Placemark><LineString><coordinates>0,95 1,96</coordinates></LineString></Placemark></kml>").unwrap();
    let n = s.requests();
    s.run(&["preview", "bad.kml", "-o", "bad.png"], false);
    assert_eq!(s.requests(), n);
}
