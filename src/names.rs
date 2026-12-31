use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub type Tags = Vec<(String, String)>;
pub fn tag<'a>(tags: &'a Tags, key: &str) -> Option<&'a str> {
    tags.iter().find(|(k, _)| k == key).map(|t| t.1.as_str())
}
pub fn name(tags: &Tags) -> &str {
    ["name", "name:zh", "name:ja", "name:en"]
        .iter()
        .find_map(|k| tag(tags, k))
        .or_else(|| {
            tags.iter()
                .find(|t| t.0.starts_with("name:"))
                .map(|t| t.1.as_str())
        })
        .unwrap_or("")
}
pub fn is_label(key: &str) -> bool {
    let mut parts = key.split(':');
    matches!(
        parts.next(),
        Some(
            "name"
                | "official_name"
                | "short_name"
                | "alt_name"
                | "loc_name"
                | "int_name"
                | "old_name"
                | "ref"
        )
    ) && !matches!(
        parts.next(),
        Some("source" | "etymology" | "pronunciation" | "wikidata")
    ) && parts.next().is_none()
}
pub fn normalize(s: &str) -> String {
    let mut latin = false;
    let mut out = String::new();
    for c in s.nfkc().flat_map(char::to_lowercase).nfd() {
        if is_combining_mark(c) {
            if latin {
                continue;
            }
        } else {
            latin = c.is_ascii_alphabetic() || ('À'..='ɏ').contains(&c);
        }
        match c {
            '‐' | '‑' | '‒' | '–' | '—' | '−' => out.push('-'),
            'ァ'..='ヶ' => out.push(char::from_u32(c as u32 - 96).unwrap()),
            'ß' => out.push_str("ss"),
            _ => out.push(c),
        }
    }
    out.nfc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
