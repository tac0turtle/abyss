//! Bounded in-memory LRU cache of decoded pictures for the chat UI.
//!
//! Converts `abyss-core`'s validated RGBA buffers into GPUI [`RenderImage`]s
//! (BGRA) without running any image decoder in the app crate. Evicted and
//! cleared images are returned to the caller so GPU textures are released via
//! `cx.drop_image`.

use std::collections::HashMap;
use std::sync::Arc;

use abyss_core::api::UserError;
use abyss_core::model::{DecodedImage, PhotoId};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

/// Maximum inline width of a photo inside a message bubble (logical points).
pub(crate) const INLINE_MAX_WIDTH: f32 = 360.;
/// Maximum inline height of a photo inside a message bubble (logical points).
pub(crate) const INLINE_MAX_HEIGHT: f32 = 340.;
/// Minimum inline width so tiny images remain visible and clickable.
const INLINE_MIN_WIDTH: f32 = 120.;
/// Minimum inline height so panoramic strips remain visible and clickable.
const INLINE_MIN_HEIGHT: f32 = 80.;
/// Maximum decoded images kept resident in the UI.
const MAX_UI_IMAGES: usize = 64;
/// Maximum decoded pixel bytes kept resident in the UI (64 MiB).
const MAX_UI_IMAGE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum failure/loading state entries kept so scrolling huge chats stays bounded.
const MAX_STATE_ENTRIES: usize = 512;

/// Logical `(width, height)` for an inline photo inside a bubble, preserving
/// aspect ratio within [`INLINE_MAX_WIDTH`] x [`INLINE_MAX_HEIGHT`].
pub(crate) fn inline_size(width: u32, height: u32) -> (f32, f32) {
    let w = f32::from(u16::try_from(width.clamp(1, 8192)).unwrap_or(1));
    let h = f32::from(u16::try_from(height.clamp(1, 8192)).unwrap_or(1));
    let scale = (INLINE_MAX_WIDTH / w).min(INLINE_MAX_HEIGHT / h).min(1.);
    let scaled_w = (w * scale).clamp(INLINE_MIN_WIDTH, INLINE_MAX_WIDTH);
    let scaled_h = (h * scale).clamp(INLINE_MIN_HEIGHT, INLINE_MAX_HEIGHT);
    (scaled_w.round(), scaled_h.round())
}

/// Lifecycle of one picture in the UI.
#[derive(Clone, Debug)]
pub(crate) enum PhotoState {
    Loading,
    Ready(Arc<RenderImage>),
    Failed(UserError),
}

struct Entry {
    state: PhotoState,
    bytes: usize,
    tick: u64,
}

/// Bounded LRU store of [`PhotoState`]s.
pub(crate) struct PhotoStore {
    entries: HashMap<PhotoId, Entry>,
    pinned: Option<PhotoId>,
    clock: u64,
    total_bytes: usize,
    ready_count: usize,
    max_images: usize,
    max_bytes: usize,
}

impl Default for PhotoStore {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            pinned: None,
            clock: 0,
            total_bytes: 0,
            ready_count: 0,
            max_images: MAX_UI_IMAGES,
            max_bytes: MAX_UI_IMAGE_BYTES,
        }
    }
}

impl PhotoStore {
    /// Pins `id` against LRU eviction while it is open in the full-size viewer.
    pub(crate) fn set_pinned(&mut self, id: Option<PhotoId>) {
        self.pinned = id;
    }
    fn tick(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }

    pub(crate) fn get(&self, id: PhotoId) -> Option<&PhotoState> {
        self.entries.get(&id).map(|e| &e.state)
    }

    pub(crate) fn render_image(&self, id: PhotoId) -> Option<Arc<RenderImage>> {
        match self.get(id)? {
            PhotoState::Ready(img) => Some(Arc::clone(img)),
            PhotoState::Loading | PhotoState::Failed(_) => None,
        }
    }

    /// Whether no load is in flight, ready or failed for `id`.
    pub(crate) fn needs_load(&self, id: PhotoId) -> bool {
        !self.entries.contains_key(&id)
    }

    /// Marks `id` as loading after core admitted `Command::LoadPhoto`.
    pub(crate) fn mark_loading(&mut self, id: PhotoId) -> Vec<Arc<RenderImage>> {
        let tick = self.tick();
        let mut evicted = Vec::new();
        if let Some(old) = self.entries.insert(
            id,
            Entry {
                state: PhotoState::Loading,
                bytes: 0,
                tick,
            },
        ) {
            self.release_entry(old, &mut evicted);
        }
        self.evict_excess(id, &mut evicted);
        evicted
    }

    /// Converts a decoded RGBA image from core into a GPUI BGRA [`RenderImage`]
    /// and caches it, returning any evicted images for GPU texture disposal.
    pub(crate) fn insert_loaded(
        &mut self,
        id: PhotoId,
        decoded: &DecodedImage,
    ) -> Vec<Arc<RenderImage>> {
        let Some((render, bytes)) = to_render_image(decoded) else {
            return self.mark_failed(id, UserError::Rejected);
        };
        let tick = self.tick();
        let mut evicted = Vec::new();
        if let Some(old) = self.entries.insert(
            id,
            Entry {
                state: PhotoState::Ready(render),
                bytes,
                tick,
            },
        ) {
            self.release_entry(old, &mut evicted);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.ready_count = self.ready_count.saturating_add(1);
        self.evict_excess(id, &mut evicted);
        evicted
    }

    pub(crate) fn mark_failed(&mut self, id: PhotoId, error: UserError) -> Vec<Arc<RenderImage>> {
        let tick = self.tick();
        let mut evicted = Vec::new();
        if let Some(old) = self.entries.insert(
            id,
            Entry {
                state: PhotoState::Failed(error),
                bytes: 0,
                tick,
            },
        ) {
            self.release_entry(old, &mut evicted);
        }
        self.evict_excess(id, &mut evicted);
        evicted
    }

    /// Drops transient failures (network, busy, flood wait) when back online so
    /// visible photos automatically reload on the next frame.
    pub(crate) fn clear_transient_failures(&mut self) {
        self.entries.retain(|_, entry| {
            !matches!(
                entry.state,
                PhotoState::Failed(err) if !is_permanent_failure(err)
            )
        });
    }

    /// Clears a single failure entry so the user's Retry can request it again.
    pub(crate) fn clear_failure(&mut self, id: PhotoId) {
        if matches!(self.get(id), Some(PhotoState::Failed(_))) {
            self.entries.remove(&id);
        }
    }

    /// Removes every entry (on account reset/logout) and returns all GPU images
    /// to drop.
    pub(crate) fn clear(&mut self) -> Vec<Arc<RenderImage>> {
        let mut dropped = Vec::with_capacity(self.ready_count);
        for (_, entry) in self.entries.drain() {
            if let PhotoState::Ready(img) = entry.state {
                dropped.push(img);
            }
        }
        self.total_bytes = 0;
        self.ready_count = 0;
        self.pinned = None;
        dropped
    }

    fn release_entry(&mut self, entry: Entry, evicted: &mut Vec<Arc<RenderImage>>) {
        if let PhotoState::Ready(img) = entry.state {
            self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            self.ready_count = self.ready_count.saturating_sub(1);
            evicted.push(img);
        }
    }

    fn evict_excess(&mut self, keep: PhotoId, evicted: &mut Vec<Arc<RenderImage>>) {
        let pinned = self.pinned;
        while self.ready_count > self.max_images || self.total_bytes > self.max_bytes {
            let victim = self
                .entries
                .iter()
                .filter(|&(&id, e)| {
                    id != keep && Some(id) != pinned && matches!(e.state, PhotoState::Ready(_))
                })
                .min_by_key(|(_, e)| e.tick)
                .map(|(&id, _)| id);
            let Some(victim) = victim else {
                break;
            };
            if let Some(entry) = self.entries.remove(&victim) {
                self.release_entry(entry, evicted);
            }
        }
        while self.entries.len() > MAX_STATE_ENTRIES {
            let victim = self
                .entries
                .iter()
                .filter(|&(&id, e)| id != keep && !matches!(e.state, PhotoState::Ready(_)))
                .min_by_key(|(_, e)| e.tick)
                .map(|(&id, _)| id);
            let Some(victim) = victim else {
                break;
            };
            self.entries.remove(&victim);
        }
    }
}

/// Whether a photo failure is permanent (unavailable or corrupt) rather than
/// worth retrying automatically on reconnect.
pub(crate) fn is_permanent_failure(error: UserError) -> bool {
    matches!(error, UserError::Rejected | UserError::NotFound)
}

/// Converts RGBA8 pixels from `abyss-core` into GPUI's BGRA8 [`RenderImage`].
fn to_render_image(decoded: &DecodedImage) -> Option<(Arc<RenderImage>, usize)> {
    let mut bgra = decoded.rgba.to_vec();
    let bytes = bgra.len();
    let expected = usize::try_from(decoded.width)
        .ok()?
        .checked_mul(usize::try_from(decoded.height).ok()?)?
        .checked_mul(4)?;
    if bytes != expected || decoded.width == 0 || decoded.height == 0 {
        return None;
    }
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let buffer = RgbaImage::from_raw(decoded.width, decoded.height, bgra)?;
    let mut frames = SmallVec::new();
    frames.push(Frame::new(buffer));
    Some((Arc::new(RenderImage::new(frames)), bytes))
}

#[cfg(test)]
mod tests {
    use abyss_core::model::PhotoKind;

    use super::*;

    fn id(n: i64) -> PhotoId {
        PhotoId {
            kind: PhotoKind::Photo,
            id: n,
        }
    }

    fn decoded(w: u32, h: u32, px: [u8; 4]) -> DecodedImage {
        let count = usize::try_from(w).unwrap() * usize::try_from(h).unwrap();
        let mut rgba = Vec::with_capacity(count * 4);
        for _ in 0..count {
            rgba.extend_from_slice(&px);
        }
        DecodedImage {
            width: w,
            height: h,
            rgba: Arc::from(rgba),
        }
    }

    #[test]
    fn inline_size_preserves_aspect_ratio_within_bounds() {
        assert_eq!(inline_size(1200, 800), (360., 240.));
        assert_eq!(inline_size(600, 1200), (170., 340.));
        assert_eq!(inline_size(200, 200), (200., 200.));
        assert_eq!(inline_size(10, 10), (120., 80.));
    }

    #[test]
    fn converts_rgba_to_bgra_and_evicts_lru_returning_dropped_images() {
        let mut store = PhotoStore {
            max_images: 2,
            max_bytes: 1024,
            ..PhotoStore::default()
        };
        assert!(
            store
                .insert_loaded(id(1), &decoded(2, 2, [10, 20, 30, 255]))
                .is_empty()
        );
        // Verify R and B swapped to BGRA.
        let img1 = store.render_image(id(1)).expect("ready");
        assert_eq!(
            img1.as_bytes(0).and_then(|b| b.get(..4)),
            Some(&[30, 20, 10, 255][..])
        );

        assert!(
            store
                .insert_loaded(id(2), &decoded(2, 2, [1, 2, 3, 255]))
                .is_empty()
        );
        // Inserting a 3rd evicts id(1) and returns its Arc<RenderImage>.
        let evicted = store.insert_loaded(id(3), &decoded(2, 2, [4, 5, 6, 255]));
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].id, img1.id);
        assert!(store.render_image(id(1)).is_none());
        assert!(store.render_image(id(2)).is_some());
        assert!(store.render_image(id(3)).is_some());

        let cleared = store.clear();
        assert_eq!(cleared.len(), 2);
        assert_eq!(store.ready_count, 0);
        assert_eq!(store.total_bytes, 0);
    }
}
