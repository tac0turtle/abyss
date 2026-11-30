//! Actor-side picture loading pipeline (Stage 4): single-flight cache lookup,
//! lower-priority bounded downloads sharing [`super::admission::Admission`],
//! off-runtime pure-Rust decoding, and encrypted cache writes.

use std::collections::{HashSet, VecDeque};

use super::Actor;
use super::apply::user_error;
use super::jobs::{CallResult, Done, Outcome, TaskKind};
use crate::api::{ClientGen, Event, UserError};
use crate::backend::Backend;
use crate::cache::{CacheCmd, CacheHandle};
use crate::media::{DecodeError, PreparedImage};
use crate::model::{ChatId, DecodedImage, MsgId, PhotoId};

/// Maximum concurrent photo downloads out of `MAX_CONCURRENT` backend permits,
/// so pictures never starve history, sends or reads.
pub(super) const MAX_CONCURRENT_PHOTOS: usize = 4;
/// Maximum photos in flight (cache read, queued download, active download or decode).
const MAX_MEDIA_IN_FLIGHT: usize = 64;
/// Maximum queued photo downloads waiting for a slot.
const MAX_MEDIA_QUEUE: usize = 64;

#[derive(Clone, Copy, Debug)]
pub(super) struct MediaReq {
    pub(super) chat: ChatId,
    pub(super) msg: MsgId,
    pub(super) photo: PhotoId,
}

#[derive(Debug)]
pub(super) enum CachePhotoHit {
    Decoded(DecodedImage),
    Corrupt,
    Miss,
}

#[derive(Debug, Default)]
pub(super) struct MediaState {
    in_flight: HashSet<PhotoId>,
    queue: VecDeque<MediaReq>,
    active_downloads: usize,
}

impl MediaState {
    pub(super) fn next_download(&mut self) -> Option<MediaReq> {
        if self.active_downloads >= MAX_CONCURRENT_PHOTOS {
            return None;
        }
        let req = self.queue.pop_front()?;
        self.active_downloads += 1;
        Some(req)
    }

    pub(super) fn has_queued(&self) -> bool {
        !self.queue.is_empty() && self.active_downloads < MAX_CONCURRENT_PHOTOS
    }

    /// Drops every in-flight and queued photo request (rebuild or logout) and
    /// returns their ids so a rebuild can report failure to the UI.
    pub(super) fn drain_all(&mut self) -> Vec<PhotoId> {
        self.queue.clear();
        self.active_downloads = 0;
        self.in_flight.drain().collect()
    }
}

impl<B: Backend> Actor<B> {
    pub(super) async fn load_photo(&mut self, chat: ChatId, msg: MsgId, photo: PhotoId) {
        if self.media.in_flight.contains(&photo) {
            return;
        }
        if self.media.in_flight.len() >= MAX_MEDIA_IN_FLIGHT {
            self.emit(Event::PhotoFailed {
                photo,
                error: UserError::Busy,
            })
            .await;
            return;
        }
        self.media.in_flight.insert(photo);
        if let Some(cache) = self.cache.clone() {
            let cgen = self.cgen;
            self.spawn_local(
                TaskKind::CachePhoto(photo),
                read_cached_photo(cache, cgen, chat, msg, photo),
            );
            return;
        }
        self.enqueue_photo_download(chat, msg, photo).await;
    }

    async fn enqueue_photo_download(&mut self, chat: ChatId, msg: MsgId, photo: PhotoId) {
        if self.live.is_none() {
            self.media.in_flight.remove(&photo);
            self.emit(Event::PhotoFailed {
                photo,
                error: UserError::Network,
            })
            .await;
            return;
        }
        if self.media.queue.len() >= MAX_MEDIA_QUEUE {
            self.media.in_flight.remove(&photo);
            self.emit(Event::PhotoFailed {
                photo,
                error: UserError::Busy,
            })
            .await;
            return;
        }
        self.media.queue.push_back(MediaReq { chat, msg, photo });
    }

    pub(super) async fn on_cache_photo(
        &mut self,
        chat: ChatId,
        msg: MsgId,
        photo: PhotoId,
        hit: CachePhotoHit,
    ) {
        if !self.media.in_flight.contains(&photo) {
            return;
        }
        match hit {
            CachePhotoHit::Decoded(image) => {
                self.media.in_flight.remove(&photo);
                self.emit(Event::PhotoLoaded { photo, image }).await;
            }
            CachePhotoHit::Corrupt => {
                if let Some(cache) = &self.cache {
                    cache.write(CacheCmd::DeleteMedia(photo)).await;
                }
                self.enqueue_photo_download(chat, msg, photo).await;
            }
            CachePhotoHit::Miss => {
                self.enqueue_photo_download(chat, msg, photo).await;
            }
        }
    }

    pub(super) async fn on_photo_download(&mut self, photo: PhotoId, res: CallResult<Vec<u8>>) {
        self.media.active_downloads = self.media.active_downloads.saturating_sub(1);
        if !self.media.in_flight.contains(&photo) {
            return;
        }
        match res {
            Ok(raw) => {
                let cgen = self.cgen;
                self.spawn_local(
                    TaskKind::DecodePhoto(photo),
                    decode_downloaded_photo(cgen, photo, raw),
                );
            }
            Err(err) => {
                self.media.in_flight.remove(&photo);
                self.emit(Event::PhotoFailed {
                    photo,
                    error: user_error(err),
                })
                .await;
            }
        }
    }

    pub(super) async fn on_photo_decoded(
        &mut self,
        photo: PhotoId,
        res: Result<PreparedImage, DecodeError>,
    ) {
        if !self.media.in_flight.remove(&photo) {
            return;
        }
        match res {
            Ok(prepared) => {
                if let (Some(cache), Some(blob)) = (&self.cache, prepared.cached) {
                    cache.write(CacheCmd::PutMedia { photo, blob }).await;
                }
                self.emit(Event::PhotoLoaded {
                    photo,
                    image: prepared.image,
                })
                .await;
            }
            Err(_) => {
                self.emit(Event::PhotoFailed {
                    photo,
                    error: UserError::Rejected,
                })
                .await;
            }
        }
    }

    pub(super) async fn on_photo_download_panic(&mut self, photo: PhotoId) {
        self.media.active_downloads = self.media.active_downloads.saturating_sub(1);
        self.on_photo_task_panic(photo).await;
    }

    pub(super) async fn on_photo_task_panic(&mut self, photo: PhotoId) {
        if self.media.in_flight.remove(&photo) {
            self.emit(Event::PhotoFailed {
                photo,
                error: UserError::Internal,
            })
            .await;
        }
    }
}

async fn read_cached_photo(
    cache: CacheHandle,
    cgen: ClientGen,
    chat: ChatId,
    msg: MsgId,
    photo: PhotoId,
) -> Done {
    let hit = match cache.get_media(photo).await {
        Ok(Some(blob)) => {
            match tokio::task::spawn_blocking(move || crate::media::decode_cached(&blob)).await {
                Ok(Ok(img)) => CachePhotoHit::Decoded(img),
                _ => CachePhotoHit::Corrupt,
            }
        }
        _ => CachePhotoHit::Miss,
    };
    Done {
        cgen,
        parked: None,
        outcome: Outcome::CachePhoto {
            chat,
            msg,
            photo,
            hit,
        },
    }
}

async fn decode_downloaded_photo(cgen: ClientGen, photo: PhotoId, raw: Vec<u8>) -> Done {
    let res =
        match tokio::task::spawn_blocking(move || crate::media::decode_and_prepare(&raw)).await {
            Ok(r) => r,
            Err(_) => Err(DecodeError::Malformed),
        };
    Done {
        cgen,
        parked: None,
        outcome: Outcome::PhotoDecoded { photo, res },
    }
}
