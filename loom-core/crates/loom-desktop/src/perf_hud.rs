use std::collections::{HashMap, VecDeque};
use std::hash::Hash;

/// Keyed geometry/path cache (`ShapeKey` pattern) with bounded LRU-style eviction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShapeKey {
    pub data_hash: u64,
    pub width_px: u32,
    pub height_px: u32,
    pub variant: u16,
    pub high_contrast: bool,
}

#[derive(Debug)]
pub struct ShapeKeyCache<V> {
    capacity: usize,
    map: HashMap<ShapeKey, V>,
    order: VecDeque<ShapeKey>,
}

impl<V> ShapeKeyCache<V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn get(&self, key: &ShapeKey) -> Option<&V> {
        self.map.get(key)
    }

    pub fn insert(&mut self, key: ShapeKey, value: V) {
        if self.map.contains_key(&key) {
            self.map.insert(key, value);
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

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Rolling frame-time & memory sampler for `--perf-hud` / `LOOM_PERF_HUD=1`.
#[derive(Debug)]
pub struct PerfHudSampler {
    samples_ms: VecDeque<f32>,
    max_samples: usize,
    pub model_rebuilds: u64,
}

impl Default for PerfHudSampler {
    fn default() -> Self {
        Self::new(60)
    }
}

impl PerfHudSampler {
    pub fn new(max_samples: usize) -> Self {
        Self {
            samples_ms: VecDeque::with_capacity(max_samples),
            max_samples: max_samples.max(1),
            model_rebuilds: 0,
        }
    }

    pub fn is_enabled() -> bool {
        std::env::var_os("LOOM_PERF_HUD").is_some_and(|v| v == "1" || v == "true")
            || std::env::args().any(|a| a == "--perf-hud")
    }

    pub fn record_frame_ms(&mut self, ms: f32) {
        if self.samples_ms.len() >= self.max_samples {
            self.samples_ms.pop_front();
        }
        self.samples_ms.push_back(ms.max(0.0));
    }

    pub fn record_rebuild(&mut self) {
        self.model_rebuilds = self.model_rebuilds.saturating_add(1);
    }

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
    fn perf_hud_sampler_computes_p95() {
        let mut sampler = PerfHudSampler::new(20);
        for i in 1..=20 {
            sampler.record_frame_ms(i as f32);
        }
        assert!((sampler.p95_ms() - 19.0).abs() < 0.01);
    }
}
