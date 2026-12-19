//! Bounded LRU cache for multiresolution waveform pyramids (M16.7).

use std::collections::HashMap;

use suramak_core::Uuid;

use crate::peaks::PeakPyramid;

/// Default memory ceiling for cached waveform pyramids (16 MiB ≈ ~24 full
/// 4-level pyramids).
pub const DEFAULT_CACHE_BUDGET_BYTES: usize = 16 * 1024 * 1024;

struct CacheEntry {
    pyramid: PeakPyramid,
    bytes: usize,
    last_used: u64,
}

/// Byte-bounded LRU cache of [`PeakPyramid`]s keyed by transcript [`Uuid`].
pub struct WaveformCache {
    max_bytes: usize,
    total_bytes: usize,
    tick: u64,
    evictions: u64,
    entries: HashMap<Uuid, CacheEntry>,
}

impl Default for WaveformCache {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_BUDGET_BYTES)
    }
}

impl WaveformCache {
    /// Creates an empty cache with a hard `max_bytes` budget.
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            total_bytes: 0,
            tick: 0,
            evictions: 0,
            entries: HashMap::new(),
        }
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of entries evicted due to byte-budget pressure.
    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    /// Looks up `id` and marks it most-recently-used.
    pub fn get(&mut self, id: Uuid) -> Option<&PeakPyramid> {
        let next = self.next_tick();
        let entry = self.entries.get_mut(&id)?;
        entry.last_used = next;
        Some(&entry.pyramid)
    }

    /// Non-mutating lookup without changing LRU recency.
    pub fn peek(&self, id: Uuid) -> Option<&PeakPyramid> {
        self.entries.get(&id).map(|entry| &entry.pyramid)
    }

    /// Inserts `pyramid` for `id`, evicting least-recently-used entries until
    /// `total_bytes <= max_bytes`. Entries larger than `max_bytes` are not cached.
    pub fn insert(&mut self, id: Uuid, pyramid: PeakPyramid) {
        self.remove(id);
        let bytes = pyramid.byte_size();
        if bytes > self.max_bytes {
            return;
        }
        while self.total_bytes.saturating_add(bytes) > self.max_bytes {
            if !self.evict_lru() {
                break;
            }
        }
        let tick = self.next_tick();
        self.total_bytes += bytes;
        self.entries.insert(
            id,
            CacheEntry {
                pyramid,
                bytes,
                last_used: tick,
            },
        );
    }

    /// Removes `id` from the cache, returning its pyramid if present.
    pub fn remove(&mut self, id: Uuid) -> Option<PeakPyramid> {
        let entry = self.entries.remove(&id)?;
        self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
        Some(entry.pyramid)
    }

    /// Drops all cached entries.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn evict_lru(&mut self) -> bool {
        let victim = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(id, _)| *id);
        let Some(victim) = victim else {
            return false;
        };
        if let Some(removed) = self.entries.remove(&victim) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            self.evictions += 1;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peaks::Peaks;

    fn sample_pyramid(buckets: usize) -> PeakPyramid {
        PeakPyramid::from_single(Peaks::from_samples(&[0.5, -0.5, 0.25], buckets))
    }

    #[test]
    fn cache_evicts_least_recently_used_to_respect_byte_budget() {
        let p = sample_pyramid(128);
        let one_size = p.byte_size();
        let mut cache = WaveformCache::new(one_size * 2);

        let id1 = Uuid::new_v4();
        let id2 = Uuid::new_v4();
        let id3 = Uuid::new_v4();

        cache.insert(id1, p.clone());
        cache.insert(id2, p.clone());
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), one_size * 2);

        // Touch id1 so id2 becomes least-recently-used.
        assert!(cache.get(id1).is_some());

        cache.insert(id3, p.clone());
        assert_eq!(cache.len(), 2);
        assert!(cache.total_bytes() <= cache.max_bytes());
        assert_eq!(cache.evictions(), 1);
        assert!(cache.peek(id1).is_some(), "recently read entry stays");
        assert!(cache.peek(id2).is_none(), "LRU entry must be evicted");
        assert!(cache.peek(id3).is_some());
    }

    #[test]
    fn cache_skips_oversized_entries_and_supports_remove_and_clear() {
        let big = sample_pyramid(4096);
        let mut cache = WaveformCache::new(big.byte_size() - 1);
        let id = Uuid::new_v4();
        cache.insert(id, big);
        assert!(cache.is_empty());
        assert_eq!(cache.total_bytes(), 0);

        let small = sample_pyramid(64);
        let mut cache = WaveformCache::new(small.byte_size() * 4);
        cache.insert(id, small);
        assert_eq!(cache.len(), 1);
        assert!(cache.remove(id).is_some());
        assert_eq!(cache.total_bytes(), 0);

        cache.insert(id, sample_pyramid(64));
        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.total_bytes(), 0);
    }
}
