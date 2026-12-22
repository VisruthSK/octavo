use std::fmt;

/// Remembers fonts that were converted whole, which is the slowest step in
/// most documents.
///
/// A key is a short name made of letters and digits that depends on the font
/// and the quality. An entry that is lost or damaged only costs time.
pub trait Cache: fmt::Debug + Send + Sync {
    /// The value stored under `key`, or `None`.
    fn load(&self, key: &str) -> Option<Vec<u8>>;
    /// Stores `value` under `key`. Failures are the cache's own concern.
    fn store(&self, key: &str, value: &[u8]);
}

const FORMAT: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CacheKey(String);

impl CacheKey {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

pub(crate) fn key(parts: &[&[u8]]) -> CacheKey {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&FORMAT.to_le_bytes());
    for part in parts {
        hasher.update(&(part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    CacheKey(hasher.finalize().to_hex().to_string())
}
