//! Reviewed changes to the in-memory OSM graph. Match every guard against
//! the original extract before changing any tags or generating directed edges.
use crate::{names::tag, pbf::Map};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

const BUILTIN: &str = include_str!("../../data/corrections.json");

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    region: String,
    reason: String,
    ways: Vec<Way>,
}

type Fields = BTreeMap<String, Option<String>>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Way {
    id: i64,
    nodes: Vec<i64>,
    expect: Fields,
    // An unchanged neighbour can guard the context of a repair.
    #[serde(default)]
    set: Fields,
}

pub(super) struct Rules(Vec<Rule>);

#[derive(Serialize)]
pub(super) struct Report {
    pub sha256: String,
    applied: Vec<Value>,
    skipped: Vec<Value>,
}

impl Rules {
    pub fn load(file: Option<&Path>, region: &str) -> Result<Self> {
        let custom = file
            .map(fs::read_to_string)
            .transpose()
            .context("reading corrections")?;
        Self::parse(custom.as_deref().unwrap_or(BUILTIN), region)
    }

    fn parse(input: &str, region: &str) -> Result<Self> {
        let mut rules: Vec<Rule> =
            serde_json::from_str(input).context("invalid corrections file")?;
        let mut ids = HashSet::new();
        let mut edits = HashSet::new();
        for rule in &rules {
            ensure!(
                !rule.id.trim().is_empty() && ids.insert(&rule.id),
                "missing or duplicate correction ID: {}",
                rule.id
            );
            ensure!(
                !rule.region.trim().is_empty()
                    && !rule.reason.trim().is_empty()
                    && rule.ways.iter().any(|w| !w.set.is_empty()),
                "{}: region, reason and changes required",
                rule.id
            );
            let mut seen = HashSet::new();
            for w in &rule.ways {
                ensure!(
                    w.id > 0
                        && seen.insert(w.id)
                        && w.nodes.len() >= 2
                        && w.nodes.iter().all(|&n| n > 0),
                    "{}: invalid or repeated way w{}",
                    rule.id,
                    w.id
                );
                for (key, value) in &w.set {
                    ensure!(
                        w.expect.get(key).is_some_and(|old| old != value),
                        "{}: specify a different expected value for w{} {key}",
                        rule.id,
                        w.id
                    );
                    ensure!(
                        edits.insert((&rule.region, w.id, key)),
                        "{}: conflicting change to w{} {key}",
                        rule.id,
                        w.id
                    );
                    let valid = match key.as_str() {
                        "oneway" => matches!(value.as_deref(), None | Some("yes" | "-1" | "no")),
                        "highspeed" => matches!(value.as_deref(), None | Some("yes" | "no")),
                        "service" => matches!(
                            value.as_deref(),
                            None | Some("crossover" | "yard" | "siding" | "spur")
                        ),
                        "maxspeed" => value
                            .as_ref()
                            .is_none_or(|v| v.parse::<u16>().is_ok_and(|n| n > 0)),
                        _ => false,
                    };
                    ensure!(valid, "{}: unsupported change to w{} {key}", rule.id, w.id);
                }
            }
        }
        rules.retain(|r| r.region == region);
        Ok(Self(rules))
    }

    pub fn apply(&self, map: &mut Map) -> Result<Option<Report>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&self.0)?));
        let mut applied = Vec::new();
        let mut skipped = Vec::new();
        let mut accepted = Vec::new();
        for rule in &self.0 {
            if let Err(e) = rule.check(map) {
                eprintln!("Correction {} skipped: {e}", rule.id);
                skipped.push(json!({"id":rule.id,"reason":e.to_string()}));
            } else {
                accepted.push(rule);
            }
        }
        for rule in accepted {
            let mut changes = Vec::new();
            for w in &rule.ways {
                if w.set.is_empty() {
                    continue;
                }
                let tags = &mut map.ways.get_mut(&w.id).unwrap().tags;
                for (key, value) in &w.set {
                    tags.retain(|(k, _)| k != key);
                    if let Some(v) = value {
                        tags.push((key.clone(), v.clone()));
                    }
                    changes.push(json!({"way_id":w.id,"tag":key,"from":w.expect[key],"to":value}));
                }
            }
            eprintln!("Correction {} applied ({} changes)", rule.id, changes.len());
            applied.push(json!({"id":rule.id,"reason":rule.reason,"changes":changes}));
        }
        Ok(Some(Report {
            sha256: hash,
            applied,
            skipped,
        }))
    }
}

impl Rule {
    fn check(&self, map: &Map) -> Result<()> {
        for w in &self.ways {
            let way = map
                .ways
                .get(&w.id)
                .with_context(|| format!("missing w{}", w.id))?;
            ensure!(way.nodes == w.nodes, "w{} node sequence changed", w.id);
            for (key, expected) in &w.expect {
                let actual = tag(&way.tags, key);
                ensure!(
                    actual == expected.as_deref(),
                    "w{} {key} expected {}, found {}",
                    w.id,
                    json!(expected),
                    json!(actual)
                );
            }
        }
        Ok(())
    }
}
