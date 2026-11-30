//! Actor tests for the picture pipeline: download, decode, encrypted cache
//! round-trip, single-flight deduplication, corrupt image rejection, transient
//! retry and rebuild cancellation.

use super::*;
use crate::model::{PhotoId, PhotoKind};

fn photo_id(id: i64) -> PhotoId {
    PhotoId {
        kind: PhotoKind::Photo,
        id,
    }
}

fn valid_png(w: u32, h: u32) -> Vec<u8> {
    let n = usize::try_from(w).unwrap() * usize::try_from(h).unwrap();
    let mut rgba = Vec::with_capacity(n * 4);
    for _ in 0..n {
        rgba.extend_from_slice(&[32, 96, 200, 255]);
    }
    crate::media::encode_png(w, h, &rgba).unwrap()
}

#[tokio::test]
async fn downloads_decodes_caches_and_serves_second_load_from_encrypted_cache() {
    let dir = tempfile::tempdir().unwrap();
    let key = CacheKey::generate().unwrap();
    let cache = CacheHandle::spawn(dir.path().to_path_buf(), &key).unwrap();
    let pid = photo_id(77);

    let mut script = FakeScript::demo(1, 2);
    script.photos.insert(pid, valid_png(24, 16));

    let (backend, fake) = FakeBackend::new(script);
    let mut h = start(
        backend,
        fake,
        Setup {
            cache: Some(cache.clone()),
            ..Setup::default()
        },
    )
    .await;
    h.online().await;

    h.send(Command::LoadPhoto {
        chat: chat(1),
        msg: MsgId(1),
        photo: pid,
    })
    .await;
    let (ev, _) = h
        .until(|e| matches!(e, Event::PhotoLoaded { photo, .. } if *photo == pid))
        .await;
    let Event::PhotoLoaded { image, .. } = ev else {
        panic!("expected PhotoLoaded");
    };
    assert_eq!((image.width, image.height), (24, 16));
    assert_eq!(h.fake.photo_calls().len(), 1);

    // Wait for the fire-and-forget cache write to commit.
    cache.barrier().await.unwrap();

    // Now make the backend fail on any further downloads: the second load MUST
    // hit the encrypted disk cache without touching the server.
    h.fake
        .inject(Op::DownloadPhoto, Fault::Error(BackendError::Transient));
    h.send(Command::LoadPhoto {
        chat: chat(1),
        msg: MsgId(1),
        photo: pid,
    })
    .await;
    let (ev2, _) = h
        .until(|e| matches!(e, Event::PhotoLoaded { photo, .. } if *photo == pid))
        .await;
    assert!(matches!(ev2, Event::PhotoLoaded { photo, .. } if photo == pid));
    assert_eq!(h.fake.photo_calls().len(), 1, "cache hit must skip server");

    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn deduplicates_in_flight_loads_for_same_photo() {
    let pid = photo_id(5);
    let mut script = FakeScript::demo(1, 1);
    script.photos.insert(pid, valid_png(8, 8));

    let (backend, fake) = FakeBackend::new(script);
    let mut h = start(backend, fake, Setup::default()).await;
    h.online().await;
    h.fake
        .inject(Op::DownloadPhoto, Fault::Delay(Duration::from_millis(50)));

    for _ in 0..3 {
        h.send(Command::LoadPhoto {
            chat: chat(1),
            msg: MsgId(1),
            photo: pid,
        })
        .await;
    }
    let _ = h
        .until(|e| matches!(e, Event::PhotoLoaded { photo, .. } if *photo == pid))
        .await;
    assert_eq!(h.fake.photo_calls().len(), 1);
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn corrupt_server_bytes_fail_with_rejected_and_transient_error_is_retryable() {
    let bad_pid = photo_id(10);
    let good_pid = photo_id(11);
    let mut script = FakeScript::demo(1, 1);
    script.photos.insert(bad_pid, b"not a valid image".to_vec());
    script.photos.insert(good_pid, valid_png(10, 10));

    let (backend, fake) = FakeBackend::new(script);
    let mut h = start(backend, fake, Setup::default()).await;
    h.online().await;

    h.send(Command::LoadPhoto {
        chat: chat(1),
        msg: MsgId(1),
        photo: bad_pid,
    })
    .await;
    let (ev, _) = h
        .until(|e| matches!(e, Event::PhotoFailed { photo, .. } if *photo == bad_pid))
        .await;
    assert!(matches!(
        ev,
        Event::PhotoFailed {
            error: UserError::Rejected,
            ..
        }
    ));

    h.fake
        .inject(Op::DownloadPhoto, Fault::Error(BackendError::Transient));
    h.send(Command::LoadPhoto {
        chat: chat(1),
        msg: MsgId(1),
        photo: good_pid,
    })
    .await;
    let (ev, _) = h
        .until(|e| matches!(e, Event::PhotoFailed { photo, .. } if *photo == good_pid))
        .await;
    assert!(matches!(
        ev,
        Event::PhotoFailed {
            error: UserError::Network,
            ..
        }
    ));

    // Retry succeeds cleanly.
    h.send(Command::LoadPhoto {
        chat: chat(1),
        msg: MsgId(1),
        photo: good_pid,
    })
    .await;
    let _ = h
        .until(|e| matches!(e, Event::PhotoLoaded { photo, .. } if *photo == good_pid))
        .await;
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn rebuild_cancels_hanging_photo_and_notifies_ui() {
    let pid = photo_id(20);
    let mut script = FakeScript::demo(1, 1);
    script.photos.insert(pid, valid_png(8, 8));

    let (backend, fake) = FakeBackend::new(script);
    let mut h = start(backend, fake, Setup::default()).await;
    h.online().await;
    h.fake.inject(Op::DownloadPhoto, Fault::Hang);

    h.send(Command::LoadPhoto {
        chat: chat(1),
        msg: MsgId(1),
        photo: pid,
    })
    .await;
    // Wait until the hanging call reaches the fake server.
    tokio::time::advance(Duration::from_millis(50)).await;
    tokio::task::yield_now().await;

    // Trigger a rebuild via Wake.
    h.internal.send(Internal::Wake).await.unwrap();
    let (ev, _) = h
        .until(|e| matches!(e, Event::PhotoFailed { photo, .. } if *photo == pid))
        .await;
    assert!(matches!(
        ev,
        Event::PhotoFailed {
            error: UserError::Network,
            ..
        }
    ));
    h.online().await;
    h.stop().await;
}
