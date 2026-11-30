//! Telegram photo metadata extraction, bounded locator registry and chunked
//! `upload.getFile` downloads (Stage 4).
//!
//! Access hashes and file references never leave this module: the domain model
//! sees only [`Photo`] (`id`, `width`, `height`, `spoiler`), while this module
//! keeps a bounded in-memory [`PhotoRegistry`] per client instance and
//! transparently refreshes expired or missing file references via
//! `messages.getMessages` / `channels.getMessages`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, MutexGuard, PoisonError};

use grammers_client::InvocationError;
use grammers_client::session::Session as _;
use grammers_client::tl;

use super::errors::{backend_error, kind};
use super::invoke::{Invoke, RetryClass, call, call_in_dc};
use super::map;
use crate::backend::{BackendError, RejectReason};
use crate::media::{MAX_DISPLAY_EDGE, MAX_DOWNLOAD_BYTES, MAX_SOURCE_EDGE};
use crate::model::{ChatId, MsgId, PeerKind, Photo, PhotoId, PhotoKind};
use crate::session::AbyssSession;

/// Chunk size for `upload.getFile` (128 KiB, divisible by 4 KiB and <= 512 KiB).
const CHUNK_SIZE: i32 = 128 * 1024;
/// Maximum locators kept per client instance.
const MAX_REGISTRY: usize = 2048;
/// Maximum `FILE_MIGRATE_X` redirects followed in one download.
const MAX_DC_REDIRECTS: u8 = 2;
/// Fallback display dimension when an image document omits `ImageSize`.
const FALLBACK_EDGE: u32 = 640;

/// Everything needed to fetch a picture from Telegram. Never leaves the backend.
#[derive(Clone)]
pub(crate) struct PhotoLocator {
    photo_id: PhotoId,
    access_hash: i64,
    file_reference: Vec<u8>,
    dc_id: i32,
    thumb_size: String,
    expected_size: Option<usize>,
    /// Present for `PhotoCachedSize`: no network download needed.
    cached_bytes: Option<Vec<u8>>,
}

impl std::fmt::Debug for PhotoLocator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhotoLocator")
            .field("photo_id", &self.photo_id)
            .field("dc_id", &self.dc_id)
            .finish_non_exhaustive()
    }
}

impl PhotoLocator {
    fn input_location(&self) -> tl::enums::InputFileLocation {
        match self.photo_id.kind {
            PhotoKind::Photo => tl::types::InputPhotoFileLocation {
                id: self.photo_id.id,
                access_hash: self.access_hash,
                file_reference: self.file_reference.clone(),
                thumb_size: self.thumb_size.clone(),
            }
            .into(),
            PhotoKind::Document => tl::types::InputDocumentFileLocation {
                id: self.photo_id.id,
                access_hash: self.access_hash,
                file_reference: self.file_reference.clone(),
                thumb_size: String::new(),
            }
            .into(),
        }
    }
}

/// Bounded FIFO/LRU-style registry of [`PhotoLocator`]s for one client instance.
#[derive(Default)]
pub(crate) struct PhotoRegistry {
    inner: Mutex<RegistryState>,
}

#[derive(Default)]
struct RegistryState {
    entries: HashMap<PhotoId, PhotoLocator>,
    order: VecDeque<PhotoId>,
    /// Non-home DCs to which this instance has already exported/imported auth.
    authed_dcs: HashSet<i32>,
}

impl std::fmt::Debug for PhotoRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhotoRegistry").finish_non_exhaustive()
    }
}

impl PhotoRegistry {
    fn lock(&self) -> MutexGuard<'_, RegistryState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn insert(&self, loc: PhotoLocator) {
        let mut state = self.lock();
        let id = loc.photo_id;
        let existed = state.entries.insert(id, loc).is_some();
        if !existed {
            state.order.push_back(id);
            while state.entries.len() > MAX_REGISTRY {
                let Some(oldest) = state.order.pop_front() else {
                    break;
                };
                state.entries.remove(&oldest);
            }
        }
    }

    pub(crate) fn get(&self, id: PhotoId) -> Option<PhotoLocator> {
        self.lock().entries.get(&id).cloned()
    }

    fn has_dc_auth(&self, dc_id: i32) -> bool {
        self.lock().authed_dcs.contains(&dc_id)
    }

    fn mark_dc_authed(&self, dc_id: i32) {
        self.lock().authed_dcs.insert(dc_id);
    }

    /// Records the photo locator from a raw TL message, if it holds a viewable picture.
    pub(crate) fn remember_message(&self, raw: &tl::enums::Message) {
        if let tl::enums::Message::Message(m) = raw
            && let Some((_, loc)) = m.media.as_ref().and_then(extract_photo)
        {
            self.insert(loc);
        }
    }

    /// Records any photo locator carried by a raw TL update.
    pub(crate) fn remember_update(&self, raw: &tl::enums::Update) {
        use tl::enums::Update as U;
        match raw {
            U::NewMessage(u) => self.remember_message(&u.message),
            U::NewChannelMessage(u) => self.remember_message(&u.message),
            U::EditMessage(u) => self.remember_message(&u.message),
            U::EditChannelMessage(u) => self.remember_message(&u.message),
            _ => {}
        }
    }
}

/// Extracts domain [`Photo`] metadata and its backend [`PhotoLocator`] from a
/// Telegram `MessageMedia`. Returns `None` for non-images, empty/expired photos,
/// self-destructing (`ttl_seconds`) media, stickers, GIFs, videos or oversized
/// image documents.
pub(crate) fn extract_photo(media: &tl::enums::MessageMedia) -> Option<(Photo, PhotoLocator)> {
    match media {
        tl::enums::MessageMedia::Photo(p) => extract_media_photo(p),
        tl::enums::MessageMedia::Document(d) => extract_image_document(d),
        _ => None,
    }
}

fn extract_media_photo(m: &tl::types::MessageMediaPhoto) -> Option<(Photo, PhotoLocator)> {
    if m.ttl_seconds.is_some() {
        return None;
    }
    let tl::enums::Photo::Photo(photo) = m.photo.as_ref()? else {
        return None;
    };
    let chosen = pick_photo_size(&photo.sizes)?;
    let id = PhotoId {
        kind: PhotoKind::Photo,
        id: photo.id,
    };
    let domain = Photo {
        id,
        width: chosen.w.clamp(1, MAX_SOURCE_EDGE),
        height: chosen.h.clamp(1, MAX_SOURCE_EDGE),
        spoiler: m.spoiler,
    };
    let locator = PhotoLocator {
        photo_id: id,
        access_hash: photo.access_hash,
        file_reference: photo.file_reference.clone(),
        dc_id: photo.dc_id,
        thumb_size: chosen.size_type,
        expected_size: chosen.size,
        cached_bytes: chosen.cached_bytes,
    };
    Some((domain, locator))
}

struct ChosenSize {
    size_type: String,
    w: u32,
    h: u32,
    size: Option<usize>,
    cached_bytes: Option<Vec<u8>>,
}

/// Picks the best Telegram `PhotoSize` for viewing: prefers the largest size
/// whose longest edge is at most [`MAX_DISPLAY_EDGE`] (typically `y` 1280px or
/// `x` 800px), otherwise the smallest size above it (downscaled after decode).
fn pick_photo_size(sizes: &[tl::enums::PhotoSize]) -> Option<ChosenSize> {
    let mut best_fit: Option<ChosenSize> = None;
    let mut smallest_over: Option<ChosenSize> = None;
    for raw in sizes {
        let Some(cand) = photo_size_candidate(raw) else {
            continue;
        };
        if cand.size.is_some_and(|s| s > MAX_DOWNLOAD_BYTES) {
            continue;
        }
        let edge = cand.w.max(cand.h);
        if edge <= MAX_DISPLAY_EDGE {
            let better = best_fit.as_ref().is_none_or(|b| edge > b.w.max(b.h));
            if better {
                best_fit = Some(cand);
            }
        } else {
            let better = smallest_over.as_ref().is_none_or(|b| edge < b.w.max(b.h));
            if better {
                smallest_over = Some(cand);
            }
        }
    }
    best_fit.or(smallest_over)
}

fn photo_size_candidate(size: &tl::enums::PhotoSize) -> Option<ChosenSize> {
    use tl::enums::PhotoSize as S;
    let positive = |n: i32| u32::try_from(n).ok().filter(|&v| v > 0);
    match size {
        S::Size(s) => Some(ChosenSize {
            size_type: s.r#type.clone(),
            w: positive(s.w)?,
            h: positive(s.h)?,
            size: usize::try_from(s.size).ok().filter(|&n| n > 0),
            cached_bytes: None,
        }),
        S::Progressive(s) => Some(ChosenSize {
            size_type: s.r#type.clone(),
            w: positive(s.w)?,
            h: positive(s.h)?,
            size: s
                .sizes
                .last()
                .copied()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| n > 0),
            cached_bytes: None,
        }),
        S::PhotoCachedSize(s) => Some(ChosenSize {
            size_type: s.r#type.clone(),
            w: positive(s.w)?,
            h: positive(s.h)?,
            size: Some(s.bytes.len()),
            cached_bytes: (!s.bytes.is_empty()).then(|| s.bytes.clone()),
        }),
        S::Empty(_) | S::PhotoStrippedSize(_) | S::PhotoPathSize(_) => None,
    }
}

fn is_supported_image_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/jpeg" | "image/jpg" | "image/png" | "image/webp"
    )
}

fn extract_image_document(m: &tl::types::MessageMediaDocument) -> Option<(Photo, PhotoLocator)> {
    if m.voice || m.round || m.video || m.ttl_seconds.is_some() {
        return None;
    }
    let tl::enums::Document::Document(doc) = m.document.as_ref()? else {
        return None;
    };
    if !is_supported_image_mime(&doc.mime_type) {
        return None;
    }
    let size = usize::try_from(doc.size)
        .ok()
        .filter(|&s| s > 0 && s <= MAX_DOWNLOAD_BYTES)?;
    let mut dims: Option<(u32, u32)> = None;
    for attr in &doc.attributes {
        use tl::enums::DocumentAttribute as A;
        match attr {
            A::Sticker(_) | A::CustomEmoji(_) | A::Animated | A::Video(_) | A::Audio(_) => {
                return None;
            }
            A::ImageSize(sz) => {
                if let (Ok(w), Ok(h)) = (u32::try_from(sz.w), u32::try_from(sz.h))
                    && w > 0
                    && h > 0
                {
                    dims = Some((w, h));
                }
            }
            A::Filename(_) | A::HasStickers => {}
        }
    }
    let (w, h) = dims.unwrap_or((FALLBACK_EDGE, FALLBACK_EDGE));
    let id = PhotoId {
        kind: PhotoKind::Document,
        id: doc.id,
    };
    let domain = Photo {
        id,
        width: w.clamp(1, MAX_SOURCE_EDGE),
        height: h.clamp(1, MAX_SOURCE_EDGE),
        spoiler: m.spoiler,
    };
    let locator = PhotoLocator {
        photo_id: id,
        access_hash: doc.access_hash,
        file_reference: doc.file_reference.clone(),
        dc_id: doc.dc_id,
        thumb_size: String::new(),
        expected_size: Some(size),
        cached_bytes: None,
    };
    Some((domain, locator))
}

/// Downloads raw bytes for `photo_id`, using `registry` first and refreshing
/// `(chat, msg)` once if the locator is absent or its `file_reference` expired.
pub(crate) async fn download_photo<I: Invoke>(
    invoker: &I,
    session: &AbyssSession,
    registry: &PhotoRegistry,
    chat: ChatId,
    msg: MsgId,
    photo_id: PhotoId,
) -> Result<Vec<u8>, BackendError> {
    let mut refreshed = false;
    let mut locator = if let Some(loc) = registry.get(photo_id) {
        loc
    } else {
        refreshed = true;
        refresh_locator(invoker, session, registry, chat, msg, photo_id).await?
    };
    loop {
        if let Some(bytes) = locator.cached_bytes.as_ref() {
            if bytes.len() > MAX_DOWNLOAD_BYTES {
                return Err(BackendError::Rejected(RejectReason::Other));
            }
            return Ok(bytes.clone());
        }
        match fetch_chunks(invoker, session, registry, &locator).await {
            Ok(bytes) => return Ok(bytes),
            Err(DownloadError::FileRefExpired) if !refreshed => {
                refreshed = true;
                locator = refresh_locator(invoker, session, registry, chat, msg, photo_id).await?;
            }
            Err(DownloadError::FileRefExpired) => {
                return Err(BackendError::Rejected(RejectReason::Other));
            }
            Err(DownloadError::Backend(e)) => return Err(e),
        }
    }
}

enum DownloadError {
    FileRefExpired,
    Backend(BackendError),
}

async fn fetch_chunks<I: Invoke>(
    invoker: &I,
    session: &AbyssSession,
    registry: &PhotoRegistry,
    locator: &PhotoLocator,
) -> Result<Vec<u8>, DownloadError> {
    let home_dc = session
        .home_dc_id()
        .map_err(|_| DownloadError::Backend(BackendError::Transient))?;
    let mut dc = if locator.dc_id > 0 {
        locator.dc_id
    } else {
        home_dc
    };
    let mut redirects = 0u8;
    let mut authed_this_call = false;
    let mut out = Vec::with_capacity(locator.expected_size.unwrap_or(0).min(MAX_DOWNLOAD_BYTES));
    let mut offset = 0i64;
    let location = locator.input_location();
    let chunk_usize = usize::try_from(CHUNK_SIZE).unwrap_or(128 * 1024);

    loop {
        let req = tl::functions::upload::GetFile {
            precise: true,
            cdn_supported: false,
            location: location.clone(),
            offset,
            limit: CHUNK_SIZE,
        };
        match call_in_dc(invoker, dc, RetryClass::Read, &req).await {
            Ok(tl::enums::upload::File::File(f)) => {
                let len = f.bytes.len();
                if out.len().saturating_add(len) > MAX_DOWNLOAD_BYTES {
                    return Err(DownloadError::Backend(BackendError::Rejected(
                        RejectReason::Other,
                    )));
                }
                out.extend_from_slice(&f.bytes);
                let reached_expected = locator.expected_size.is_some_and(|exp| out.len() >= exp);
                if len == 0 || len < chunk_usize || reached_expected {
                    return Ok(out);
                }
                let step = i64::try_from(len).unwrap_or(i64::from(CHUNK_SIZE));
                offset = offset.saturating_add(step);
            }
            Ok(tl::enums::upload::File::CdnRedirect(_)) => {
                tracing::warn!("unexpected CDN redirect when cdn_supported = false");
                return Err(DownloadError::Backend(BackendError::Rejected(
                    RejectReason::Other,
                )));
            }
            Err(err) => {
                handle_chunk_error(
                    invoker,
                    registry,
                    home_dc,
                    &mut dc,
                    &mut redirects,
                    &mut authed_this_call,
                    &err,
                )
                .await?;
            }
        }
    }
}

async fn handle_chunk_error<I: Invoke>(
    invoker: &I,
    registry: &PhotoRegistry,
    home_dc: i32,
    dc: &mut i32,
    redirects: &mut u8,
    authed_this_call: &mut bool,
    err: &InvocationError,
) -> Result<(), DownloadError> {
    if let InvocationError::Rpc(rpc) = err {
        if rpc.name.starts_with("FILE_REFERENCE_") || rpc.name == "FILEREF_UPGRADE_NEEDED" {
            return Err(DownloadError::FileRefExpired);
        }
        if rpc.code == 303
            && rpc.name == "FILE_MIGRATE"
            && *redirects < MAX_DC_REDIRECTS
            && let Some(target) = rpc.value.and_then(|v| i32::try_from(v).ok())
            && target > 0
        {
            *dc = target;
            *redirects += 1;
            *authed_this_call = false;
            return Ok(());
        }
        if rpc.name == "AUTH_KEY_UNREGISTERED" && *dc != home_dc && !*authed_this_call {
            *authed_this_call = true;
            copy_auth_to_dc(invoker, registry, *dc)
                .await
                .map_err(DownloadError::Backend)?;
            return Ok(());
        }
    }
    Err(DownloadError::Backend(backend_error(kind(err))))
}

async fn copy_auth_to_dc<I: Invoke>(
    invoker: &I,
    registry: &PhotoRegistry,
    target_dc: i32,
) -> Result<(), BackendError> {
    if registry.has_dc_auth(target_dc) {
        return Ok(());
    }
    let tl::enums::auth::ExportedAuthorization::Authorization(exported) = call(
        invoker,
        RetryClass::Read,
        &tl::functions::auth::ExportAuthorization { dc_id: target_dc },
    )
    .await
    .map_err(|e| backend_error(kind(&e)))?;

    call_in_dc(
        invoker,
        target_dc,
        RetryClass::Read,
        &tl::functions::auth::ImportAuthorization {
            id: exported.id,
            bytes: exported.bytes,
        },
    )
    .await
    .map_err(|e| backend_error(kind(&e)))?;

    registry.mark_dc_authed(target_dc);
    Ok(())
}

/// Refreshes `(chat, msg)` from Telegram to obtain a current `PhotoLocator`.
async fn refresh_locator<I: Invoke>(
    invoker: &I,
    session: &AbyssSession,
    registry: &PhotoRegistry,
    chat: ChatId,
    msg: MsgId,
    photo_id: PhotoId,
) -> Result<PhotoLocator, BackendError> {
    let ids = vec![tl::enums::InputMessage::Id(tl::types::InputMessageId {
        id: msg.0,
    })];
    let resp = match chat.kind {
        PeerKind::Channel => {
            let pid = map::peer_id(chat).ok_or(BackendError::Rejected(RejectReason::Other))?;
            let info = session
                .peer(pid)
                .await
                .ok()
                .flatten()
                .ok_or(BackendError::Rejected(RejectReason::Other))?;
            let peer = map::input_peer(chat, Some(&info))
                .ok_or(BackendError::Rejected(RejectReason::Other))?;
            let channel =
                map::input_channel(&peer).ok_or(BackendError::Rejected(RejectReason::Other))?;
            call(
                invoker,
                RetryClass::Read,
                &tl::functions::channels::GetMessages { channel, id: ids },
            )
            .await
        }
        PeerKind::User | PeerKind::Chat => {
            call(
                invoker,
                RetryClass::Read,
                &tl::functions::messages::GetMessages { id: ids },
            )
            .await
        }
    }
    .map_err(|e| backend_error(kind(&e)))?;

    let parts = map::messages_parts(&resp, 1)
        .map_err(|map::Oversized| BackendError::Rejected(RejectReason::Other))?;
    for raw in parts.messages {
        if let tl::enums::Message::Message(m) = raw
            && let Some((_, loc)) = m.media.as_ref().and_then(extract_photo)
            && loc.photo_id == photo_id
        {
            registry.insert(loc.clone());
            return Ok(loc);
        }
    }
    Err(BackendError::Rejected(RejectReason::Other))
}
