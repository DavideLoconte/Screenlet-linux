//! The paired tablets, in `paired.json`: fingerprint -> name and, when the
//! tablet hosts one, its Wi-Fi Direct group.

use super::{dir, write_private};
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());

fn path() -> PathBuf {
    dir().join("paired.json")
}

pub fn all() -> Map<String, Value> {
    std::fs::read(path()).ok().and_then(|d| serde_json::from_slice::<Value>(&d).ok())
        .and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

pub fn add(fingerprint: &str, name: &str, p2p: Option<&Value>) {
    let _held = LOCK.lock();
    let mut all = all();

    let entry = all.entry(fingerprint.to_string()).or_insert_with(|| json!({}));
    entry["name"] = json!(name);
    if let Some(p2p) = p2p {
        entry["p2p"] = p2p.clone();
    }

    let _ = write_private(&path(), &serde_json::to_vec_pretty(&all).unwrap_or_default());
}

/// The whole fingerprint for the short id a tablet announces over mDNS.
pub fn by_id(id: &str) -> Option<String> {
    if id.is_empty() {
        return None;
    }

    all().keys().find(|fp| fp.starts_with(id)).cloned()
}
