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
    last_tick: Option<std::time::Instant>,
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
            last_tick: None,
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

    /// Records the inter-frame interval since the previous present/frame tick.
    ///
    /// The first call seeds the baseline timestamp without recording a sample
    /// so frame pacing metrics reflect true intervals between rendered frames.
    pub fn record_present_tick(&mut self) {
        let now = std::time::Instant::now();
        if let Some(prev) = self.last_tick.replace(now) {
            let dt_ms = now.saturating_duration_since(prev).as_secs_f32() * 1000.0;
            self.record_frame_ms(dt_ms);
        }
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

    /// Computes the rolling average FPS from recorded frame durations (`0.0` when empty).
    pub fn fps(&self) -> f32 {
        if self.samples_ms.is_empty() {
            return 0.0;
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

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mach_rss {
    use std::ffi::{c_int, c_uint, c_void};

    #[repr(C)]
    #[derive(Default)]
    struct TimeValue {
        seconds: c_int,
        microseconds: c_int,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MachTaskBasicInfo {
        virtual_size: u64,
        resident_size: u64,
        resident_size_max: u64,
        user_time: TimeValue,
        system_time: TimeValue,
        policy: c_int,
        suspend_count: c_int,
    }

    const MACH_TASK_BASIC_INFO: c_uint = 20;
    const KERN_SUCCESS: c_int = 0;

    extern "C" {
        fn mach_task_self() -> c_uint;
        fn task_info(
            target_task: c_uint,
            flavor: c_uint,
            task_info_out: *mut c_void,
            task_info_out_cnt: *mut c_uint,
        ) -> c_int;
    }

    pub(super) fn resident_mb() -> f32 {
        let mut info = MachTaskBasicInfo::default();
        let mut count =
            (std::mem::size_of::<MachTaskBasicInfo>() / std::mem::size_of::<c_uint>()) as c_uint;
        // SAFETY: `info` is a zero-initialized `MachTaskBasicInfo` buffer of `count`
        // 32-bit natural words matching `MACH_TASK_BASIC_INFO` on macOS.
        let status = unsafe {
            task_info(
                mach_task_self(),
                MACH_TASK_BASIC_INFO,
                (&mut info as *mut MachTaskBasicInfo).cast::<c_void>(),
                &mut count,
            )
        };
        if status == KERN_SUCCESS {
            info.resident_size as f32 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }
}

/// Returns the current process resident set size (RSS) in MiB.
#[cfg(target_os = "macos")]
pub fn current_rss_mb() -> f32 {
    mach_rss::resident_mb()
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
        assert_eq!(sampler.fps(), 0.0);
        assert_eq!(sampler.fps_text(), "-- fps");
        assert_eq!(sampler.p95_text(), "p95 -- ms");
        sampler.record_present_tick();
        assert_eq!(sampler.fps(), 0.0);
        sampler.record_present_tick();
        assert!(sampler.fps() > 0.0);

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
