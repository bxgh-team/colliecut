use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use project_model::time::Micros;
use tracing::warn;

use crate::decoder::{DecodeBackend, DecodedFrame, VideoDecoder};
use crate::probe::MediaError;

const HALF_PREVIEW_MAX_LONG_EDGE: u32 = 1920;

/// Target render scale for timeline preview compositing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreviewScale {
    Half,
    Full,
}

impl PreviewScale {
    /// Computes target preview dimensions: `Half` caps the long edge at 1920 px while
    /// preserving aspect ratio; `Full` preserves native source dimensions.
    pub fn target_size(self, width: u32, height: u32) -> (u32, u32) {
        match self {
            PreviewScale::Full => (width, height),
            PreviewScale::Half => {
                let long_edge = width.max(height);
                if width == 0 || height == 0 || long_edge <= HALF_PREVIEW_MAX_LONG_EDGE {
                    return (width, height);
                }
                if width >= height {
                    let scaled_h = ((height as u64 * HALF_PREVIEW_MAX_LONG_EDGE as u64
                        + long_edge as u64 / 2)
                        / long_edge as u64)
                        .max(1) as u32;
                    (HALF_PREVIEW_MAX_LONG_EDGE, scaled_h)
                } else {
                    let scaled_w = ((width as u64 * HALF_PREVIEW_MAX_LONG_EDGE as u64
                        + long_edge as u64 / 2)
                        / long_edge as u64)
                        .max(1) as u32;
                    (scaled_w, HALF_PREVIEW_MAX_LONG_EDGE)
                }
            }
        }
    }
}

/// Configuration for one video track scheduled by [`FrameScheduler`].
#[derive(Debug, Clone)]
pub struct ScheduledTrack {
    pub path: PathBuf,
    pub offset_us: Micros,
    pub backend: DecodeBackend,
}

struct CacheEntry {
    frame: Arc<DecodedFrame>,
    last_used: u64,
}

struct FrameLruCache {
    max_frames: usize,
    access_seq: u64,
    entries: HashMap<(usize, Micros), CacheEntry>,
}

impl FrameLruCache {
    fn new(max_frames: usize) -> Self {
        Self {
            max_frames,
            access_seq: 0,
            entries: HashMap::new(),
        }
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn insert(&mut self, track_idx: usize, frame: Arc<DecodedFrame>) {
        if self.max_frames == 0 {
            return;
        }
        self.access_seq = self.access_seq.wrapping_add(1);
        let key = (track_idx, frame.pts_us);

        if let Some(existing) = self.entries.get_mut(&key) {
            existing.frame = frame;
            existing.last_used = self.access_seq;
            return;
        }

        while self.entries.len() >= self.max_frames {
            let Some(&lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k)
            else {
                break;
            };
            self.entries.remove(&lru_key);
        }

        self.entries.insert(
            key,
            CacheEntry {
                frame,
                last_used: self.access_seq,
            },
        );
    }

    fn nearest_for_track(
        &mut self,
        track_idx: usize,
        target_us: Micros,
    ) -> Option<Arc<DecodedFrame>> {
        let best_key = self
            .entries
            .iter()
            .filter(|((idx, _), _)| *idx == track_idx)
            .min_by_key(|((_, pts_us), _)| (*pts_us as i128 - target_us as i128).abs())
            .map(|(k, _)| *k)?;

        self.access_seq = self.access_seq.wrapping_add(1);
        let entry = self.entries.get_mut(&best_key)?;
        entry.last_used = self.access_seq;
        Some(Arc::clone(&entry.frame))
    }
}

struct SchedulerShared {
    latest_target_us: AtomicI64,
    request_gen: AtomicU64,
    shutdown: AtomicBool,
    wake_mutex: Mutex<()>,
    wake_cv: Condvar,
    cache: Mutex<FrameLruCache>,
}

/// Multi-track frame scheduler with a non-blocking latest-wins scrub slot and bounded LRU cache.
pub struct FrameScheduler {
    tracks: Vec<ScheduledTrack>,
    shared: Arc<SchedulerShared>,
    workers: Vec<JoinHandle<()>>,
}

impl FrameScheduler {
    /// Eagerly validates and opens decoders for all `tracks` before spawning one worker thread
    /// per track. Returns `Err(MediaError)` without spawning threads if any track fails to open.
    pub fn new(tracks: Vec<ScheduledTrack>, max_cache_frames: usize) -> Result<Self, MediaError> {
        let mut decoders = Vec::with_capacity(tracks.len());
        for track in &tracks {
            decoders.push(VideoDecoder::open(&track.path, track.backend)?);
        }

        let shared = Arc::new(SchedulerShared {
            latest_target_us: AtomicI64::new(0),
            request_gen: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
            wake_mutex: Mutex::new(()),
            wake_cv: Condvar::new(),
            cache: Mutex::new(FrameLruCache::new(max_cache_frames)),
        });

        let mut workers = Vec::with_capacity(tracks.len());
        for (track_idx, (track, decoder)) in tracks.iter().zip(decoders).enumerate() {
            let shared_worker = Arc::clone(&shared);
            let offset_us = track.offset_us;
            match thread::Builder::new()
                .name(format!("frame-sched-{track_idx}"))
                .spawn(move || {
                    track_worker_loop(track_idx, offset_us, decoder, &shared_worker);
                }) {
                Ok(handle) => workers.push(handle),
                Err(err) => {
                    shared.shutdown.store(true, Ordering::Release);
                    {
                        let _guard = shared.wake_mutex.lock().unwrap_or_else(|e| e.into_inner());
                        shared.wake_cv.notify_all();
                    }
                    for handle in workers {
                        let _ = handle.join();
                    }
                    return Err(MediaError::Io(err));
                }
            }
        }

        Ok(Self {
            tracks,
            shared,
            workers,
        })
    }

    /// Requests asynchronous seek/decode for `timeline_us`, superseding any unstarted prior request.
    pub fn request_scrub(&self, timeline_us: Micros) {
        self.shared
            .latest_target_us
            .store(timeline_us, Ordering::Release);
        self.shared.request_gen.fetch_add(1, Ordering::AcqRel);
        // Hold wake_mutex briefly solely to synchronize with workers' check-then-wait predicate.
        let _guard = self
            .shared
            .wake_mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.shared.wake_cv.notify_all();
    }

    /// Returns the best currently cached frame for each track at `timeline_us`, or `None` if a
    /// track has no decoded frame yet or `timeline_us` precedes `track.offset_us`.
    pub fn current_frames(&self, timeline_us: Micros) -> Vec<Option<Arc<DecodedFrame>>> {
        let mut cache = self.shared.cache.lock().unwrap_or_else(|e| e.into_inner());
        self.tracks
            .iter()
            .enumerate()
            .map(|(track_idx, track)| {
                if timeline_us < track.offset_us {
                    return None;
                }
                let target_us = timeline_us.saturating_sub(track.offset_us);
                cache.nearest_for_track(track_idx, target_us)
            })
            .collect()
    }

    /// Returns the number of decoded frames currently stored in the bounded LRU cache.
    pub fn cache_len(&self) -> usize {
        self.shared
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

impl Drop for FrameScheduler {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        {
            let _guard = self
                .shared
                .wake_mutex
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.shared.wake_cv.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

fn track_worker_loop(
    track_idx: usize,
    offset_us: Micros,
    mut decoder: VideoDecoder,
    shared: &SchedulerShared,
) {
    let mut seen_gen = 0u64;

    loop {
        let (timeline_us, req_gen) = {
            let mut guard = shared.wake_mutex.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if shared.shutdown.load(Ordering::Acquire) {
                    return;
                }
                let current_gen = shared.request_gen.load(Ordering::Acquire);
                if current_gen != seen_gen {
                    let target = shared.latest_target_us.load(Ordering::Acquire);
                    break (target, current_gen);
                }
                guard = shared.wake_cv.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        };
        seen_gen = req_gen;

        if timeline_us < offset_us {
            continue;
        }

        let track_target_us = timeline_us.saturating_sub(offset_us);
        match decoder.seek_exact(track_target_us) {
            Ok(Some(frame)) => {
                if shared.shutdown.load(Ordering::Acquire) {
                    return;
                }
                let mut cache = shared.cache.lock().unwrap_or_else(|e| e.into_inner());
                cache.insert(track_idx, Arc::new(frame));
            }
            Ok(None) => {}
            Err(err) => {
                warn!(
                    track_idx,
                    target_us = track_target_us,
                    error = %err,
                    "scheduled track seek failed"
                );
            }
        }
    }
}
