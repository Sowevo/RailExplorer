//! Network and cache primitives shared by the opt-in map and region download paths.
use anyhow::{Result, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use std::{
    env, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(crate) fn cache() -> Result<PathBuf> {
    if let Some(path) = env::var_os("RAIL_CACHE_DIR").filter(|s| !s.is_empty()) {
        return Ok(path.into());
    }
    let home = env::home_dir()
        .ok_or_else(|| anyhow::anyhow!("Set RAIL_CACHE_DIR to a writable location"))?;
    Ok(home.join(".cache/rail-explorer/v3"))
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn write(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

pub(crate) fn bounded(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    reader.take(limit + 1).read_to_end(&mut body)?;
    ensure!(body.len() as u64 <= limit, "Response exceeds {limit} bytes");
    Ok(body)
}

pub(crate) fn url(raw: &str, local: bool) -> Result<Url> {
    let url = Url::parse(raw)?;
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "Credentials in URL are not supported"
    );
    ensure!(
        url.scheme() == "https" || (local && is_local(&url)),
        "Expected HTTPS or an explicit loopback test mirror"
    );
    Ok(url)
}
fn is_local(url: &Url) -> bool {
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
}

pub(crate) fn client(timeout: u64) -> Result<Client> {
    let policy = Policy::custom(|attempt| {
        let target = attempt.url();
        if attempt.previous().len() >= 8 {
            attempt.error("Too many redirects")
        } else if target.scheme() == "https"
            || (is_local(target) && attempt.previous().iter().all(is_local))
        {
            attempt.follow()
        } else {
            attempt.error("Unsafe redirect")
        }
    });
    Ok(Client::builder()
        .user_agent(concat!(
            "RailExplorer/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/Sowevo/RailExplorer)"
        ))
        .redirect(policy)
        .referer(false)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(timeout))
        .build()?)
}
