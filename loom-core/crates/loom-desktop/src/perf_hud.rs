//! Performance HUD sampler, RSS reader, and bounded `ShapeKeyCache`.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// Cache key for computed chart geometry and static background layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShapeKey {
    /// Hash of the underlying data/parameters.
    pub data_hash: u64,
    /// Target render width in physical/logical pixels.
    pub width_px: u32,
    /// Target render height in physical/logical pixels.
    pub height_px: u32,
    /// Chart kind or preset variant identifier.
    pub variant: u16,
    /// Whether dark high-contrast mode is active.
    pub high_contrast: bool,
}

/// Bounded FIFO/LRU-style cache keyed by [`ShapeKey`].
#[derive(Debug)]
pub struct ShapeKeyCache<V> {
    capacity: usize,
    map: HashMap<ShapeKey, V>,
    order: VecDeque<ShapeKey>,
}

impl<V> ShapeKeyCache<V> {
    /// Creates a new [`ShapeKeyCache`] with at least `1` slot.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Returns a cached value for `key`, if present.
    pub fn get(&self, key: &ShapeKey) -> Option<&V> {
        self.map.get(key)
    }

    /// Inserts or updates `key` in the cache, evicting the oldest entry if full.
    pub fn insert(&mut self, key: ShapeKey, value: V) {
        if let std::collections::hash_map::Entry::Occupied(mut entry) = self.map.entry(key) {
            entry.insert(value);
            return;
        }
        if self.map.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
        self.order.push_back(key);
        self.map.insert(key, value);
    }

    /// Returns the number of cached entries.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Returns `true` when the cache holds no entries.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Rolling frame-time and memory sampler for `--perf-hud` / `LOOM_PERF_HUD=1`.
#[derive(Debug)]
pub struct PerfHudSampler {
    samples_ms: VecDeque<f32>,
    max_samples: usize,
    /// Total number of UI model rebuilds observed since startup.
    pub model_rebuilds: u64,
}

impl Default for PerfHudSampler {
    fn default() -> Self {
        Self::new(60)
    }
}

impl PerfHudSampler {
    /// Creates a sampler retaining up to `max_samples` recent frame durations.
    pub fn new(max_samples: usize) -> Self {
        Self {
            samples_ms: VecDeque::with_capacity(max_samples),
            max_samples: max_samples.max(1),
            model_rebuilds: 0,
        }
    }

    /// Returns `true` when `--perf-hud` CLI flag or `LOOM_PERF_HUD=1` is set.
    pub fn is_enabled() -> bool {
        std::env::var_os("LOOM_PERF_HUD").is_some_and(|v| v == "1" || v == "true")
            || std::env::args().any(|a| a == "--perf-hud")
    }

    /// Records a single frame duration in milliseconds.
    pub fn record_frame_ms(&mut self, ms: f32) {
        if self.samples_ms.len() >= self.max_samples {
            self.samples_ms.pop_front();
        }
        self.samples_ms.push_back(ms.max(0.0));
    }

    /// Increments the model rebuild counter.
    pub fn record_rebuild(&mut self) {
        self.model_rebuilds = self.model_rebuilds.saturating_add(1);
    }

    /// Computes the 95th-percentile frame duration in milliseconds.
    pub fn p95_ms(&self) -> f32 {
        if self.samples_ms.is_empty() {
            return 0.0;
        }
        let mut sorted: Vec<f32> = self.samples_ms.iter().copied().collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let idx = ((sorted.len() as f32 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(sorted.len() - 1);
        sorted[idx]
    }

    /// Computes the rolling average FPS from recorded frame durations.
    pub fn fps(&self) -> f32 {
        if self.samples_ms.is_empty() {
            return 60.0;
        }
        let avg_ms = self.samples_ms.iter().sum::<f32>() / self.samples_ms.len() as f32;
        if avg_ms <= 0.1 {
            120.0
        } else {
            (1000.0 / avg_ms).min(240.0)
        }
    }

    /// Formats the rolling FPS string for `LoomPerfHudState`.
    pub fn fps_text(&self) -> String {
        if self.samples_ms.is_empty() {
            "-- fps".to_string()
        } else {
            format!("{:.0} fps", self.fps())
        }
    }

    /// Formats the p95 frame time string for `LoomPerfHudState`.
    pub fn p95_text(&self) -> String {
        if self.samples_ms.is_empty() {
            "p95 -- ms".to_string()
        } else {
            format!("p95 {:.1} ms", self.p95_ms())
        }
    }

    /// Formats the current process RSS in MiB for `LoomPerfHudState`.
    pub fn rss_text() -> String {
        format!("RSS {:.0} MB", current_rss_mb())
    }

    /// Formats the model rebuild count string for `LoomPerfHudState`.
    pub fn rebuilds_text(&self) -> String {
        format!("rebuilds {}", self.model_rebuilds)
    }
}

/// Returns the current process resident set size (RSS) in MiB.
#[cfg(target_os = "macos")]
pub fn current_rss_mb() -> f32 {
    let pid = std::process::id().to_string();
    let Ok(output) = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
    else {
        return 0.0;
    };
    let kb = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<f32>()
        .unwrap_or(0.0);
    kb / 1024.0
}

/// Returns the current process resident set size (RSS) in MiB.
#[cfg(target_os = "linux")]
pub fn current_rss_mb() -> f32 {
    let Ok(statm) = std::fs::read_to_string("/proc/self/statm") else {
        return 0.0;
    };
    let pages = statm
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    (pages * 4096) as f32 / (1024.0 * 1024.0)
}

/// Returns the current process resident set size (RSS) in MiB.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn current_rss_mb() -> f32 {
    0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_key_cache_hits_and_evicts_oldest() {
        let mut cache = ShapeKeyCache::new(2);
        let k1 = ShapeKey {
            data_hash: 1,
            width_px: 100,
            height_px: 60,
            variant: 0,
            high_contrast: false,
        };
        let k2 = ShapeKey { data_hash: 2, ..k1 };
        let k3 = ShapeKey { data_hash: 3, ..k1 };
        cache.insert(k1, "a");
        cache.insert(k2, "b");
        assert_eq!(cache.get(&k1), Some(&"a"));
        cache.insert(k3, "c");
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&k1), None);
        assert_eq!(cache.get(&k3), Some(&"c"));
    }

    #[test]
    fn perf_hud_sampler_computes_p95_and_fps() {
        let mut sampler = PerfHudSampler::new(20);
        for i in 1..=20 {
            sampler.record_frame_ms(i as f32);
        }
        assert!((sampler.p95_ms() - 19.0).abs() < 0.01);
        assert!(sampler.fps() > 60.0);
        assert!(sampler.fps_text().ends_with(" fps"));
        assert!(sampler.p95_text().starts_with("p95 "));
        sampler.record_rebuild();
        assert_eq!(sampler.rebuilds_text(), "rebuilds 1");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn current_rss_mb_is_positive() {
        assert!(current_rss_mb() > 0.0);
    }
}
