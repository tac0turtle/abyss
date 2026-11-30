//! Tests for grammers photo mapping, size selection, registry and chunked
//! `upload.getFile` downloads (including DC redirects, auth copy and file-ref
//! refresh).

use grammers_client::InvocationError;
use grammers_client::sender::RpcError;
use grammers_client::tl::{self, Serializable as _};

use super::calls::{Mock, rpc};
use super::{message, peer_user};
use crate::backend::grammers::map::Directory;
use crate::backend::grammers::map::message as msg;
use crate::backend::grammers::media::{PhotoRegistry, download_photo, extract_photo};
use crate::backend::{BackendError, RejectReason, SessionSnapshot};
use crate::media::MAX_DOWNLOAD_BYTES;
use crate::model::{Body, ChatId, MediaKind, MsgId, PeerKind, PhotoId, PhotoKind};
use crate::session::AbyssSession;

fn session() -> AbyssSession {
    AbyssSession::from_snapshot(SessionSnapshot::detached()).unwrap()
}

fn photo_size(kind: &str, w: i32, h: i32, size: i32) -> tl::enums::PhotoSize {
    tl::enums::PhotoSize::Size(tl::types::PhotoSize {
        r#type: kind.to_owned(),
        w,
        h,
        size,
    })
}

fn photo_media(
    id: i64,
    sizes: Vec<tl::enums::PhotoSize>,
    ttl_seconds: Option<i32>,
) -> tl::enums::MessageMedia {
    tl::enums::MessageMedia::Photo(tl::types::MessageMediaPhoto {
        spoiler: false,
        live_photo: false,
        photo: Some(tl::enums::Photo::Photo(tl::types::Photo {
            has_stickers: false,
            id,
            access_hash: 99,
            file_reference: vec![1, 2, 3],
            date: 1_700_000_000,
            sizes,
            video_sizes: None,
            dc_id: 2,
        })),
        ttl_seconds,
        video: None,
    })
}

fn image_doc_media(
    id: i64,
    mime: &str,
    size: i64,
    attrs: Vec<tl::enums::DocumentAttribute>,
) -> tl::enums::MessageMedia {
    tl::enums::MessageMedia::Document(tl::types::MessageMediaDocument {
        nopremium: false,
        spoiler: false,
        video: false,
        round: false,
        voice: false,
        document: Some(tl::enums::Document::Document(tl::types::Document {
            id,
            access_hash: 77,
            file_reference: vec![4, 5],
            date: 1_700_000_000,
            mime_type: mime.to_owned(),
            size,
            thumbs: None,
            video_thumbs: None,
            dc_id: 2,
            attributes: attrs,
        })),
        alt_documents: None,
        video_cover: None,
        video_timestamp: None,
        ttl_seconds: None,
    })
}

fn file_reply(bytes: Vec<u8>) -> Vec<u8> {
    tl::enums::upload::File::File(tl::types::upload::File {
        r#type: tl::enums::storage::FileType::FileJpeg,
        mtime: 0,
        bytes,
    })
    .to_bytes()
}

fn messages_reply(raw: tl::enums::Message) -> Vec<u8> {
    tl::enums::messages::Messages::Messages(tl::types::messages::Messages {
        messages: vec![raw],
        topics: Vec::new(),
        chats: Vec::new(),
        users: Vec::new(),
    })
    .to_bytes()
}

#[test]
fn maps_photo_choosing_best_display_size_and_keeping_spoiler() {
    let mut media = photo_media(
        42,
        vec![
            photo_size("m", 320, 240, 12_000),
            photo_size("y", 1280, 960, 80_000),
            photo_size("w", 2560, 1920, 400_000),
        ],
        None,
    );
    if let tl::enums::MessageMedia::Photo(ref mut p) = media {
        p.spoiler = true;
    }
    let mut m = message(peer_user(7), 10, "look");
    m.media = Some(media);
    let mapped = msg::message(&tl::enums::Message::Message(m), &Directory::default()).unwrap();
    let Body::Photo { photo, caption } = mapped.body else {
        panic!("expected Body::Photo");
    };
    assert_eq!(
        photo.id,
        PhotoId {
            kind: PhotoKind::Photo,
            id: 42
        }
    );
    assert_eq!((photo.width, photo.height), (1280, 960));
    assert!(photo.spoiler);
    assert_eq!(caption.text(), "look");
}

#[test]
fn ttl_photos_stay_inert_placeholders() {
    let media = photo_media(42, vec![photo_size("x", 800, 600, 40_000)], Some(10));
    let mut m = message(peer_user(7), 10, "");
    m.media = Some(media);
    let mapped = msg::message(&tl::enums::Message::Message(m), &Directory::default()).unwrap();
    assert!(matches!(
        mapped.body,
        Body::Media {
            kind: MediaKind::Photo,
            ..
        }
    ));
}

#[test]
fn maps_static_image_documents_and_keeps_stickers_and_oversized_inert() {
    let img_attr = tl::enums::DocumentAttribute::ImageSize(tl::types::DocumentAttributeImageSize {
        w: 1000,
        h: 750,
    });
    let ok_doc = image_doc_media(11, "image/png", 50_000, vec![img_attr.clone()]);
    let (photo, _) = extract_photo(&ok_doc).expect("static png document");
    assert_eq!(
        photo.id,
        PhotoId {
            kind: PhotoKind::Document,
            id: 11
        }
    );
    assert_eq!((photo.width, photo.height), (1000, 750));

    // Animated / sticker / oversized stay inert.
    let sticker = image_doc_media(
        12,
        "image/webp",
        10_000,
        vec![img_attr.clone(), tl::enums::DocumentAttribute::Animated],
    );
    assert!(extract_photo(&sticker).is_none());

    let too_big = image_doc_media(
        13,
        "image/jpeg",
        i64::try_from(MAX_DOWNLOAD_BYTES + 1).unwrap(),
        vec![img_attr],
    );
    assert!(extract_photo(&too_big).is_none());
}

#[tokio::test]
async fn cached_photo_size_returns_inline_bytes_without_rpc() {
    let cached = tl::enums::PhotoSize::PhotoCachedSize(tl::types::PhotoCachedSize {
        r#type: "m".into(),
        w: 100,
        h: 80,
        bytes: vec![0xFF, 0xD8, 0xFF],
    });
    let media = photo_media(5, vec![cached], None);
    let (photo, loc) = extract_photo(&media).unwrap();
    let registry = PhotoRegistry::default();
    registry.insert(loc);
    let mock = Mock::with(vec![]);
    let session = session();
    let chat = ChatId {
        kind: PeerKind::User,
        id: 1,
    };

    let got = download_photo(&mock, &session, &registry, chat, MsgId(1), photo.id)
        .await
        .unwrap();
    assert_eq!(got, vec![0xFF, 0xD8, 0xFF]);
    assert!(mock.requests().is_empty());
}

#[tokio::test]
async fn downloads_multi_chunk_and_refreshes_expired_file_ref_once() {
    let media = photo_media(9, vec![photo_size("x", 800, 600, 200_000)], None);
    let (photo, loc) = extract_photo(&media).unwrap();
    let registry = PhotoRegistry::default();
    registry.insert(loc);

    let mut refreshed_msg = message(peer_user(7), 33, "");
    refreshed_msg.media = Some(media);

    let chunk1 = vec![0xAAu8; 128 * 1024];
    let chunk2 = vec![0xBBu8; 4096];
    let mock = Mock::with(vec![
        rpc(400, "FILE_REFERENCE_EXPIRED"),
        Ok(messages_reply(tl::enums::Message::Message(refreshed_msg))),
        Ok(file_reply(chunk1.clone())),
        Ok(file_reply(chunk2.clone())),
    ]);
    let session = session();
    let chat = ChatId {
        kind: PeerKind::User,
        id: 7,
    };

    let got = download_photo(&mock, &session, &registry, chat, MsgId(33), photo.id)
        .await
        .unwrap();
    assert_eq!(got.len(), chunk1.len() + chunk2.len());
    assert_eq!(&got[..chunk1.len()], chunk1.as_slice());
    assert_eq!(&got[chunk1.len()..], chunk2.as_slice());
    assert_eq!(mock.requests().len(), 4);
}

#[tokio::test]
async fn handles_file_migrate_and_cross_dc_auth_copy() {
    let media = photo_media(15, vec![photo_size("x", 400, 300, 100)], None);
    let (photo, loc) = extract_photo(&media).unwrap();
    let registry = PhotoRegistry::default();
    registry.insert(loc);

    let migrate = Err(InvocationError::Rpc(RpcError {
        code: 303,
        name: "FILE_MIGRATE".into(),
        value: Some(4),
        caused_by: None,
    }));
    let exported = tl::enums::auth::ExportedAuthorization::Authorization(
        tl::types::auth::ExportedAuthorization {
            id: 1,
            bytes: vec![9, 9, 9],
        },
    )
    .to_bytes();
    let imported = tl::enums::auth::Authorization::Authorization(tl::types::auth::Authorization {
        setup_password_required: false,
        otherwise_relogin_days: None,
        tmp_sessions: None,
        future_auth_token: None,
        user: tl::enums::User::Empty(tl::types::UserEmpty { id: 1 }),
    })
    .to_bytes();

    let mock = Mock::with(vec![
        migrate,
        rpc(401, "AUTH_KEY_UNREGISTERED"),
        Ok(exported),
        Ok(imported),
        Ok(file_reply(vec![1, 2, 3, 4])),
    ]);
    let session = session();
    let chat = ChatId {
        kind: PeerKind::User,
        id: 7,
    };

    let got = download_photo(&mock, &session, &registry, chat, MsgId(1), photo.id)
        .await
        .unwrap();
    assert_eq!(got, vec![1, 2, 3, 4]);
    assert_eq!(mock.requests().len(), 5);
}

#[tokio::test]
async fn cdn_redirect_fails_cleanly_without_panicking() {
    let media = photo_media(16, vec![photo_size("x", 400, 300, 100)], None);
    let (photo, loc) = extract_photo(&media).unwrap();
    let registry = PhotoRegistry::default();
    registry.insert(loc);

    let cdn = tl::enums::upload::File::CdnRedirect(tl::types::upload::FileCdnRedirect {
        dc_id: 201,
        file_token: vec![1],
        encryption_key: vec![2; 32],
        encryption_iv: vec![3; 16],
        file_hashes: Vec::new(),
    })
    .to_bytes();
    let mock = Mock::with(vec![Ok(cdn)]);
    let session = session();
    let chat = ChatId {
        kind: PeerKind::User,
        id: 7,
    };

    let err = download_photo(&mock, &session, &registry, chat, MsgId(1), photo.id)
        .await
        .unwrap_err();
    assert_eq!(err, BackendError::Rejected(RejectReason::Other));
}
