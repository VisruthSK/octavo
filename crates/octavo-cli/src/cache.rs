use octavo::Cache;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub struct DiskCache(PathBuf);

impl DiskCache {
    pub fn new(root: &Path) -> DiskCache {
        DiskCache(root.join("fonts"))
    }

    fn partial_path(&self, key: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        self.0
            .join(format!("{key}.{}.{id}.partial", std::process::id()))
    }
}

impl Cache for DiskCache {
    fn load(&self, key: &str) -> Option<Vec<u8>> {
        fs::read(self.0.join(key)).ok()
    }

    fn store(&self, key: &str, value: &[u8]) {
        let _ = fs::create_dir_all(&self.0);
        let partial = self.partial_path(key);
        if fs::write(&partial, value).is_ok() && fs::rename(&partial, self.0.join(key)).is_err() {
            let _ = fs::remove_file(&partial);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_name_is_unique_per_call() {
        let cache = DiskCache::new(Path::new("cache"));
        let a = cache.partial_path("font-key");
        let b = cache.partial_path("font-key");
        assert_ne!(a, b);
        let pid = std::process::id().to_string();
        assert!(a.to_string_lossy().contains(&pid));
        assert!(b.to_string_lossy().contains(&pid));
    }

    #[test]
    fn a_stored_entry_is_loaded_and_leaves_no_partial_file() {
        let root = std::env::temp_dir().join(format!("octavo-disk-cache-{}", std::process::id()));
        let cache = DiskCache::new(&root);
        assert_eq!(cache.load("key"), None);
        cache.store("key", b"one");
        cache.store("key", b"two");
        let loaded = cache.load("key");
        let files = fs::read_dir(root.join("fonts")).unwrap().count();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(loaded.as_deref(), Some(&b"two"[..]));
        assert_eq!(files, 1);
    }
}
