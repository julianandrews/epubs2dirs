use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const CACHE_VERSION: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CachedHit {
    pub heading: String,
    pub uri: String,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub contributions: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntry {
    fetched_at: u64,
    hits: Vec<CachedHit>,
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    entries: BTreeMap<String, CacheEntry>,
}

#[derive(Default)]
pub(crate) struct CacheStore {
    entries: BTreeMap<String, CacheEntry>,
    dirty: bool,
}

impl CacheStore {
    pub(crate) fn load(path: &Path) -> Self {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "cannot read authority cache");
                return Self::default();
            }
        };

        let file: CacheFile = match serde_json::from_slice(&bytes) {
            Ok(file) => file,
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "ignoring corrupt authority cache");
                return Self::default();
            }
        };
        if file.version != CACHE_VERSION {
            tracing::warn!(
                path = %path.display(),
                version = file.version,
                "ignoring authority cache with unsupported version"
            );
            return Self::default();
        }
        Self {
            entries: file.entries,
            dirty: false,
        }
    }

    pub(crate) fn get(&self, key: &str, ttl_seconds: u64) -> Option<&[CachedHit]> {
        let entry = self.entries.get(key)?;
        let now = unix_now();
        if now.saturating_sub(entry.fetched_at) > ttl_seconds {
            return None;
        }
        Some(&entry.hits)
    }

    pub(crate) fn insert(&mut self, key: String, hits: Vec<CachedHit>) {
        self.entries.insert(
            key,
            CacheEntry {
                fetched_at: unix_now(),
                hits,
            },
        );
        self.dirty = true;
    }

    pub(crate) fn flush(&mut self, path: Option<&Path>) -> anyhow::Result<()> {
        let Some(path) = path else {
            return Ok(());
        };
        if !self.dirty {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                anyhow::anyhow!("create cache directory {}: {err}", parent.display())
            })?;
        }

        let file = CacheFile {
            version: CACHE_VERSION,
            entries: self.entries.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&file)?;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let mut temp = tempfile::Builder::new()
            .prefix(".authorities.json.tmp-")
            .tempfile_in(parent)
            .map_err(|err| {
                anyhow::anyhow!("create cache temporary in {}: {err}", parent.display())
            })?;
        temp.write_all(&bytes)
            .map_err(|err| anyhow::anyhow!("write cache temporary: {err}"))?;
        temp.as_file()
            .sync_all()
            .map_err(|err| anyhow::anyhow!("sync cache temporary: {err}"))?;
        temp.persist(path)
            .map_err(|err| anyhow::anyhow!("replace cache {}: {}", path.display(), err.error))?;
        self.dirty = false;
        Ok(())
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_cache_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("authorities.json");
        let mut cache = CacheStore::default();
        cache.insert(
            "names|leftanchored|50|Twain, Mark".to_string(),
            vec![CachedHit {
                heading: "Twain, Mark, 1835-1910".to_string(),
                uri: "n1".to_string(),
                kinds: vec!["PersonalName".to_string()],
                contributions: 0,
            }],
        );
        cache.flush(Some(&path)).unwrap();

        let loaded = CacheStore::load(&path);
        let hits = loaded.get("names|leftanchored|50|Twain, Mark", 60).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].heading, "Twain, Mark, 1835-1910");
    }

    #[test]
    fn expired_entries_are_not_returned() {
        let mut cache = CacheStore::default();
        cache.entries.insert(
            "key".to_string(),
            CacheEntry {
                fetched_at: unix_now().saturating_sub(120),
                hits: vec![],
            },
        );
        assert!(cache.get("key", 60).is_none());
    }
}
