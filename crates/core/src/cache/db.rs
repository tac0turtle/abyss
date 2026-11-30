//! SQLCipher-backed storage. All methods are blocking; core runs them on a
//! dedicated worker so the async runtime never waits on disk.
//!
//! Byte accounting is transaction-local: every mutating method computes the new
//! total alongside its transaction and assigns it only after a successful commit.

use std::collections::HashSet;
use std::path::Path;

use rusqlite::{
    Connection, OptionalExtension, ParamsFromIter, Transaction, ffi, params, params_from_iter,
};

use super::census::{self, Open};
use super::{
    CacheError, CacheKey, MAX_CACHE_BYTES, MAX_CACHED_PER_CHAT, MAX_MEDIA_CACHE_BYTES,
    MAX_MEDIA_ROW_BYTES, MAX_ROW_BYTES,
};
use crate::model::{
    ChatId, ChatSummary, Message, MsgId, PeerKind, PhotoId, PhotoKind, ThreadKey, TopicId,
    group_by_chat,
};
use crate::store::MAX_DIALOGS;

const SCHEMA_VERSION: i64 = 9;
/// Version 2 replaced `Message::edited` with `edit_date`; version 1 message rows
/// cannot be decoded, so they are dropped (the cache is disposable).
const MIGRATE_1_TO_2: &str =
    "BEGIN; DELETE FROM messages; DELETE FROM cached_chats; PRAGMA user_version = 2; COMMIT;";
/// Version 3 added `ChatSummary::last_id`; version 2 chat rows cannot be
/// decoded, so the cached chat list is dropped (messages are unchanged).
const MIGRATE_2_TO_3: &str = "BEGIN; DELETE FROM chats; PRAGMA user_version = 3; COMMIT;";
/// Version 4 added `messages.topic` (plan stage 2, section 10). Version 3
/// rows were filed before threads were normalized, so every message and its
/// LRU row is dropped and the table recreated (the cache is disposable).
/// The chat list is kept.
fn migrate_3_to_4() -> String {
    format!(
        "BEGIN; DROP TABLE messages; DELETE FROM cached_chats; {MESSAGES} \
         PRAGMA user_version = 4; COMMIT;"
    )
}
/// Version 5 added `ChatSummary::folder`; version 4 chat rows cannot be
/// decoded, so the cached chat list is dropped (messages are unchanged).
const MIGRATE_4_TO_5: &str = "BEGIN; DELETE FROM chats; PRAGMA user_version = 5; COMMIT;";
/// Version 6 added `ChatSummary::muted` and `ChatKind::Private::contact`;
/// version 5 chat rows cannot be decoded, so the cached chat list is dropped
/// (messages are unchanged).
const MIGRATE_5_TO_6: &str = "BEGIN; DELETE FROM chats; PRAGMA user_version = 6; COMMIT;";
/// Version 7 replaced `ChatSummary::unread` with `read` (the count and the
/// read pointer; stage 2 plan, section 17.6.1); version 6 chat rows cannot
/// be decoded, so the cached chat list is dropped (messages are unchanged).
const MIGRATE_6_TO_7: &str = "BEGIN; DELETE FROM chats; PRAGMA user_version = 7; COMMIT;";
/// Version 8 persists the confirmed topic badge with its dialog version.
/// Positional chat rows change; message rows remain compatible.
const MIGRATE_7_TO_8: &str = "BEGIN; DELETE FROM chats; PRAGMA user_version = 8; COMMIT;";
/// Version 9 adds the encrypted `media` table for validated, downscaled pictures.
/// Existing chats and messages remain compatible.
fn migrate_8_to_9() -> String {
    format!("BEGIN; {MEDIA} PRAGMA user_version = 9; COMMIT;")
}
/// Messages deleted per eviction step.
const EVICT_BATCH: i64 = 1000;
/// Upper bound on eviction steps per call; exceeding it is reported, not hidden.
const MAX_EVICT_STEPS: usize = 1024;

const SCHEMA: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE chats (
    kind INTEGER NOT NULL, id INTEGER NOT NULL, ord INTEGER NOT NULL, body BLOB NOT NULL,
    PRIMARY KEY (kind, id)) WITHOUT ROWID;
-- One row per chat that has (or had) cached messages; drives LRU eviction
-- without scanning `messages`. last_access 0 = never opened.
CREATE TABLE cached_chats (
    kind INTEGER NOT NULL, chat INTEGER NOT NULL, last_access INTEGER NOT NULL,
    PRIMARY KEY (kind, chat)) WITHOUT ROWID;
CREATE INDEX cached_chats_lru ON cached_chats (last_access);
INSERT INTO meta (key, value) VALUES ('clock', 0);
";

// Additive to every supported cache schema. A scoped marker shares the
// lifetime of its LRU row, which outlives the chat's last cached message.
const HISTORY_QUARANTINE: &str = "
CREATE TABLE IF NOT EXISTS history_quarantine (
    kind INTEGER NOT NULL, chat INTEGER NOT NULL, PRIMARY KEY (kind, chat),
    FOREIGN KEY (kind, chat) REFERENCES cached_chats (kind, chat) ON DELETE CASCADE
) WITHOUT ROWID;
";

/// The `messages` table and its indexes. Ids are unique per chat, so the key
/// stays `(kind, chat, id)`; `topic` is the row's thread within its chat (see
/// [`topic_code`]), and `messages_thread` serves one topic's pages.
const MESSAGES: &str = "
CREATE TABLE messages (
    kind INTEGER NOT NULL, chat INTEGER NOT NULL, id INTEGER NOT NULL,
    topic INTEGER NOT NULL, size INTEGER NOT NULL, body BLOB NOT NULL,
    PRIMARY KEY (kind, chat, id)) WITHOUT ROWID;
CREATE INDEX messages_account_id ON messages (id) WHERE kind IN (0, 1);
CREATE INDEX messages_thread ON messages (kind, chat, topic, id);
";

/// Validated, downscaled, re-encoded pictures, evicted least-recently-used.
const MEDIA: &str = "
CREATE TABLE IF NOT EXISTS media (
    kind INTEGER NOT NULL, id INTEGER NOT NULL,
    size INTEGER NOT NULL, last_access INTEGER NOT NULL, body BLOB NOT NULL,
    PRIMARY KEY (kind, id)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS media_lru ON media (last_access);
";

/// SQL expression selecting `body` only if it is a blob within the row limit, so
/// oversized values are never copied into Rust memory. Parameter `?{param}` must
/// be bound to `MAX_ROW_BYTES`.
fn bounded_body(param: u8) -> String {
    format!("CASE WHEN typeof(body) = 'blob' AND length(body) <= ?{param} THEN body END")
}

/// An open cache database. Fields drop in declaration order: the connection
/// closes first and the census entry is released last, on every path,
/// unwinding included, so nothing waiting on the census (shutdown, process
/// exit) ever sees the cache gone while its connection is still closing.
#[derive(Debug)]
pub struct Cache {
    conn: Connection,
    /// Sum of `messages.size`, as committed.
    bytes: u64,
    budget: u64,
    /// Sum of `media.size`, as committed.
    media_bytes: u64,
    media_budget: u64,
    /// If the durable marker could not be written, serve no history from
    /// this connection for the rest of the session.
    history_disabled: bool,
    /// Census entry (see `census`). Must stay the last field.
    _entry: Open,
}

fn photo_kind_code(kind: PhotoKind) -> i64 {
    match kind {
        PhotoKind::Photo => 0,
        PhotoKind::Document => 1,
    }
}

fn media_row_limit() -> i64 {
    i64::try_from(MAX_MEDIA_ROW_BYTES).unwrap_or(i64::MAX)
}

fn kind_code(kind: PeerKind) -> i64 {
    match kind {
        PeerKind::User => 0,
        PeerKind::Chat => 1,
        PeerKind::Channel => 2,
    }
}

fn kind_from_code(code: i64) -> Option<PeerKind> {
    match code {
        0 => Some(PeerKind::User),
        1 => Some(PeerKind::Chat),
        2 => Some(PeerKind::Channel),
        _ => None,
    }
}

fn row_limit() -> i64 {
    i64::try_from(MAX_ROW_BYTES).unwrap_or(i64::MAX)
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

/// Serializes `value` unless it exceeds the row limit.
fn encode<T: serde::Serialize>(value: &T) -> Result<Option<Vec<u8>>, CacheError> {
    let body = postcard::to_allocvec(value)?;
    Ok((body.len() <= MAX_ROW_BYTES).then_some(body))
}

/// The stored `topic` of a message's thread: 0 for a whole chat, otherwise
/// the topic id. A `TopicId` is at least 1, so the two never collide, and a
/// negative column matches no thread.
fn topic_code(topic: Option<TopicId>) -> i64 {
    topic.map_or(0, |t| i64::from(t.get()))
}

/// Whether `thread` addresses `m`'s row: same chat, same topic. A whole-chat
/// key addresses exactly the thread `{ chat, topic: None }`, the rows with
/// topic 0. Core files every message under its normalized thread (plan stage
/// 2, section 3), so a forum's messages all carry a topic and no whole-chat
/// key reaches them; a message of another thread is rejected.
fn addresses(thread: ThreadKey, m: &Message) -> bool {
    m.thread == thread
}

/// Logs the messages of `msgs` that `thread` does not address: a write
/// rejects them (plan stage 2, section 3).
fn note_rejected(thread: ThreadKey, msgs: &[Message]) {
    let rejected = msgs.iter().filter(|m| !addresses(thread, m)).count();
    if rejected > 0 {
        tracing::warn!(rejected, "messages of another thread were not cached");
    }
}

/// The SQL form of [`addresses`]: rows of `thread.chat` (parameters `?1`
/// kind and `?2` chat) whose `topic` is the thread's [`topic_code`].
#[derive(Clone, Copy, Debug)]
struct Rows {
    kind: i64,
    chat: i64,
    topic: i64,
}

impl Rows {
    fn of(thread: ThreadKey) -> Self {
        Self {
            kind: kind_code(thread.chat.kind),
            chat: thread.chat.id,
            topic: topic_code(thread.topic),
        }
    }

    /// The table to select from. A topic key names `messages_thread`:
    /// without statistics, SQLite otherwise prefers the primary key for any
    /// query that reads `body`, and filters the chat's rows by topic one by
    /// one (`topic_pages_use_the_thread_index`). A whole-chat key keeps the
    /// primary key: outside a forum every row of the chat has topic 0, so
    /// the filter drops nothing.
    fn table(self) -> &'static str {
        if self.topic == 0 {
            "messages"
        } else {
            "messages INDEXED BY messages_thread"
        }
    }

    /// `AND topic = ?{param}`. `param` must be the statement's highest
    /// parameter: [`Self::params`] binds the topic last.
    fn topic_clause(param: u8) -> String {
        format!(" AND topic = ?{param}")
    }

    /// Kind, chat, then `rest`, then the topic.
    fn params(self, rest: &[i64]) -> ParamsFromIter<Vec<i64>> {
        let head = [self.kind, self.chat].into_iter();
        let tail = std::iter::once(self.topic);
        params_from_iter(head.chain(rest.iter().copied()).chain(tail).collect())
    }
}

/// Which page of a thread [`Cache::page`] reads, relative to a bound id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    /// The newest messages at or below the bound.
    Tail,
    /// The newest messages below the bound.
    Before,
    /// The oldest messages above the bound.
    After,
}

impl Page {
    /// The condition and order on `id`; the bound is `?3`.
    fn clause(self) -> &'static str {
        match self {
            Self::Tail => "id <= ?3 ORDER BY id DESC",
            Self::Before => "id < ?3 ORDER BY id DESC",
            Self::After => "id > ?3 ORDER BY id ASC",
        }
    }
}

/// The SQL and parameters of a page of `thread` (see [`addresses`]):
/// `id`, `topic` and the bounded `body` of up to `limit` rows.
fn page_query(
    thread: ThreadKey,
    page: Page,
    bound: i64,
    limit: u32,
) -> (String, ParamsFromIter<Vec<i64>>) {
    let rows = Rows::of(thread);
    let sql = format!(
        "SELECT id, topic, {} FROM {} WHERE kind = ?1 AND chat = ?2{}
         AND NOT EXISTS (SELECT 1 FROM meta WHERE key = 'history_quarantined')
         AND NOT EXISTS (SELECT 1 FROM history_quarantine WHERE kind = ?1 AND chat = ?2)
         AND {} LIMIT ?4",
        bounded_body(5),
        rows.table(),
        Rows::topic_clause(6),
        page.clause(),
    );
    (sql, rows.params(&[bound, i64::from(limit), row_limit()]))
}

/// Decodes a message row. A bad row gives `None`: an undecodable or invalid
/// body (a non-positive `TopicId` inside it included), or a key that
/// disagrees with the decoded message: its `id`, its chat, or its `topic`
/// column against the decoded thread (a negative column never agrees).
fn decode_message(chat: ChatId, id: i32, topic: i64, body: Option<Vec<u8>>) -> Option<Message> {
    let m: Message = postcard::from_bytes(&body?).ok()?;
    let keyed = m.id == MsgId(id) && m.thread.chat == chat && topic_code(m.thread.topic) == topic;
    (keyed && m.is_valid()).then_some(m)
}

/// The chat a raw `(kind, id)` SQL key names, if `kind` is a known code.
fn chat_id(kind: i64, id: i64) -> Option<ChatId> {
    Some(ChatId {
        kind: kind_from_code(kind)?,
        id,
    })
}

// Chat rows have their own format marker so obsolete positional rows can be
// discarded without dropping cached history or interpreting the old mute field.
const CHAT_ROW_FORMAT: &[u8; 7] = b"\xffABYSS\x01";

fn decode_chat(kind: i64, id: i64, body: Option<Vec<u8>>) -> Option<ChatSummary> {
    let body = body?;
    let c: ChatSummary =
        postcard::from_bytes(body.strip_prefix(CHAT_ROW_FORMAT.as_slice())?).ok()?;
    (Some(c.id) == chat_id(kind, id) && c.is_valid()).then_some(c)
}

impl Cache {
    /// Opens or creates the cache in `dir`.
    ///
    /// Refused before SQLCipher or the disk is touched until SQLCipher is
    /// initialized with the exit hook in place (`census::init`), and once
    /// admission to `dir` is closed (core shutdown, process exit). The
    /// census entry is taken before the connection opens; on an error the
    /// connection, declared after it, closes first.
    pub fn open(dir: &Path, key: &CacheKey) -> Result<Self, CacheError> {
        census::init().map_err(CacheError::Init)?;
        let entry = Open::enter(dir).map_err(CacheError::Refused)?;
        super::prepare_dir(dir)?;
        let mut conn = Self::connect(dir)?;
        Self::unlock(&conn, key)?;
        Self::migrate(&conn)?;
        conn.execute_batch(HISTORY_QUARANTINE)?;
        if retry_quarantined_history(&mut conn).is_err() {
            tracing::warn!("could not purge quarantined cache history on reopen");
        }
        let bytes: i64 =
            conn.query_row("SELECT COALESCE(SUM(size), 0) FROM messages", [], |r| {
                r.get(0)
            })?;
        let media_bytes: i64 =
            conn.query_row("SELECT COALESCE(SUM(size), 0) FROM media", [], |r| r.get(0))?;
        Ok(Self {
            conn,
            bytes: to_u64(bytes),
            budget: MAX_CACHE_BYTES,
            media_bytes: to_u64(media_bytes),
            media_budget: MAX_MEDIA_CACHE_BYTES,
            history_disabled: false,
            _entry: entry,
        })
    }

    /// Opens the database file without following a symlink (round 26,
    /// finding 2). The directory is resolved first, so a symlink above it
    /// (macOS's `/var` -> `/private/var`) is allowed, while a `cache.db`
    /// that is itself a link is refused (`SQLITE_OPEN_NOFOLLOW` fails on any
    /// link in the name it is given). The side files (`-wal`, `-shm`,
    /// `-journal`) are named after that resolved path, and SQLite's unix VFS
    /// opens every file with `O_NOFOLLOW` (SQLCipher 4.20.0, `unixOpen` and
    /// `unixOpenSharedMemory`), so a linked side file fails to open too.
    fn connect(dir: &Path) -> Result<Connection, CacheError> {
        let dir = std::fs::canonicalize(dir)?;
        let flags = rusqlite::OpenFlags::default() | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW;
        Ok(Connection::open_with_flags(super::db_path(&dir), flags)?)
    }

    fn unlock(conn: &Connection, key: &CacheKey) -> Result<(), CacheError> {
        // Enable SQLCipher's memory wiping before it ever sees the key.
        conn.execute_batch("PRAGMA cipher_memory_security = ON;")?;
        let literal = key.hex_literal();
        let len = std::ffi::c_int::try_from(literal.len()).unwrap_or(0);
        // SAFETY: the raw handle is only passed to `sqlite3_key_v2` below, which
        // neither closes it nor outlives `conn`.
        let db = unsafe { conn.handle() };
        // SAFETY: `db` is valid for the lifetime of `conn`; "main" is a
        // NUL-terminated C string; `literal` is a live buffer of `len` bytes.
        // sqlite3_key_v2 copies the key, so no SQL string ever holds it.
        let rc = unsafe { ffi::sqlite3_key_v2(db, c"main".as_ptr(), literal.as_ptr().cast(), len) };
        drop(literal);
        if rc != ffi::SQLITE_OK {
            return Err(rusqlite::Error::SqliteFailure(ffi::Error::new(rc), None).into());
        }
        // Any read fails with NOTADB when the key is wrong.
        let probe: Result<i64, _> =
            conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0));
        match probe {
            Err(rusqlite::Error::SqliteFailure(e, _))
                if e.code == rusqlite::ErrorCode::NotADatabase =>
            {
                return Err(CacheError::WrongKey);
            }
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        let provider: String = conn.query_row("PRAGMA cipher_provider", [], |r| r.get(0))?;
        if cfg!(target_os = "macos") && provider != "commoncrypto" {
            return Err(CacheError::WrongProvider(provider));
        }
        conn.execute_batch(
            "PRAGMA temp_store = MEMORY;
             PRAGMA secure_delete = ON;
             PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
        Ok(())
    }

    fn migrate(conn: &Connection) -> Result<(), CacheError> {
        let mut version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == 0 {
            conn.execute_batch(&format!(
                "BEGIN; {SCHEMA} {MESSAGES} {MEDIA} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
            ))?;
            return Ok(());
        }
        if !(1..=SCHEMA_VERSION).contains(&version) {
            return Err(CacheError::UnknownSchema(version));
        }
        while version < SCHEMA_VERSION {
            match version {
                1 => conn.execute_batch(MIGRATE_1_TO_2)?,
                2 => conn.execute_batch(MIGRATE_2_TO_3)?,
                3 => conn.execute_batch(&migrate_3_to_4())?,
                4 => conn.execute_batch(MIGRATE_4_TO_5)?,
                5 => conn.execute_batch(MIGRATE_5_TO_6)?,
                6 => conn.execute_batch(MIGRATE_6_TO_7)?,
                7 => conn.execute_batch(MIGRATE_7_TO_8)?,
                8 => conn.execute_batch(&migrate_8_to_9())?,
                other => return Err(CacheError::UnknownSchema(other)),
            }
            version += 1;
        }
        Ok(())
    }

    pub fn total_bytes(&self) -> u64 {
        self.bytes
    }

    pub fn media_bytes(&self) -> u64 {
        self.media_bytes
    }

    /// Crypto-erase: closes the connection (SQLCipher wipes its in-memory key),
    /// drops the caller's key, runs `delete_key` to remove the persistent key, and
    /// only then unlinks the files. If deleting the key fails, the files are kept
    /// and the error is returned, so the caller can retry rather than believe the
    /// data is erased.
    pub fn erase<E>(
        self,
        dir: &Path,
        key: CacheKey,
        delete_key: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), EraseError<E>> {
        self.conn.close().map_err(|(_, e)| EraseError::Close(e))?;
        drop(key);
        delete_key().map_err(EraseError::DeleteKey)?;
        super::remove_files(dir).map_err(EraseError::Files)
    }

    #[cfg(test)]
    pub(super) fn set_budget(&mut self, budget: u64) {
        self.budget = budget;
    }

    #[cfg(test)]
    pub(super) fn set_media_budget(&mut self, budget: u64) {
        self.media_budget = budget;
    }

    #[cfg(test)]
    pub(super) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// SQLite's plan for the production query of `page` in `thread`, its
    /// steps joined by `"; "`.
    #[cfg(test)]
    pub(super) fn page_plan(&self, thread: ThreadKey, page: Page) -> Result<String, CacheError> {
        let (sql, args) = page_query(thread, page, 100, 10);
        let mut stmt = self.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let steps = stmt
            .query_map(args, |r| r.get::<_, String>(3))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(steps.join("; "))
    }
}

/// What [`Cache::bind`] found (plan section 16, account binding).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    /// The cache belongs to the given account.
    Same,
    /// The cache was empty and unowned; it now belongs to the given account.
    Claimed,
    /// Empty and unowned, and no account was given: nothing to protect.
    Blank,
    /// Owned by another account, or holding rows of an unknown owner. The
    /// caller must not serve it: crypto-erase and recreate.
    Foreign,
}

// Account binding.
impl Cache {
    /// Binds the cache to `owner` (the verified self user id), or checks an
    /// unbound cache when `owner` is `None`. Rows are served only after
    /// `Same` or `Claimed`.
    pub fn bind(&mut self, owner: Option<i64>) -> Result<Binding, CacheError> {
        let stored: Option<i64> = self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'owner'", [], |r| {
                r.get(0)
            })
            .optional()?;
        if let (Some(stored), Some(owner)) = (stored, owner)
            && stored == owner
        {
            return Ok(Binding::Same);
        }
        if stored.is_some() || !self.is_empty()? {
            return Ok(Binding::Foreign);
        }
        let Some(owner) = owner else {
            return Ok(Binding::Blank);
        };
        self.conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('owner', ?1)",
            params![owner],
        )?;
        Ok(Binding::Claimed)
    }

    fn is_empty(&self) -> Result<bool, CacheError> {
        let any: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM chats)
             OR EXISTS (SELECT 1 FROM messages)
             OR EXISTS (SELECT 1 FROM media)",
            [],
            |r| r.get(0),
        )?;
        Ok(!any)
    }
}

#[derive(Debug)]
pub enum EraseError<E> {
    Close(rusqlite::Error),
    DeleteKey(E),
    Files(std::io::Error),
}

// Chat list.
impl Cache {
    /// Replaces the cached chat list (server order). Invalid or oversized chats are
    /// skipped. Bounded by `MAX_DIALOGS`.
    pub fn put_chats(&mut self, chats: &[ChatSummary]) -> Result<(), CacheError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM chats", [])?;
        let mut ord = 0i64;
        for chat in chats.iter().filter(|c| c.is_valid()).take(MAX_DIALOGS) {
            let Some(body) = encode(&(CHAT_ROW_FORMAT, chat))? else {
                continue;
            };
            tx.execute(
                "INSERT OR REPLACE INTO chats (kind, id, ord, body) VALUES (?1, ?2, ?3, ?4)",
                params![kind_code(chat.id.kind), chat.id.id, ord, body],
            )?;
            ord += 1;
        }
        tx.commit()?;
        Ok(())
    }

    /// Cached chat list in stored order. Invalid rows are deleted.
    pub fn chats(&mut self) -> Result<Vec<ChatSummary>, CacheError> {
        let sql = format!(
            "SELECT kind, id, {} FROM chats ORDER BY ord LIMIT ?1",
            bounded_body(2)
        );
        let limit = i64::try_from(MAX_DIALOGS).unwrap_or(i64::MAX);
        let mut out = Vec::new();
        let mut bad: Vec<(i64, i64)> = Vec::new();
        {
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(params![limit, row_limit()])?;
            while let Some(row) = rows.next()? {
                let (kind, id): (i64, i64) = (row.get(0)?, row.get(1)?);
                match decode_chat(kind, id, row.get(2)?) {
                    Some(chat) => out.push(chat),
                    None => bad.push((kind, id)),
                }
            }
        }
        for (kind, id) in bad {
            self.conn.execute(
                "DELETE FROM chats WHERE kind = ?1 AND id = ?2",
                params![kind, id],
            )?;
        }
        Ok(out)
    }

    /// Marks `chat` most recently used for eviction purposes.
    pub fn touch(&mut self, chat: ChatId) -> Result<(), CacheError> {
        let tx = self.conn.transaction()?;
        let clock: i64 = tx.query_row(
            "UPDATE meta SET value = value + 1 WHERE key = 'clock' RETURNING value",
            [],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO cached_chats (kind, chat, last_access) VALUES (?1, ?2, ?3)
             ON CONFLICT (kind, chat) DO UPDATE SET last_access = ?3",
            params![kind_code(chat.kind), chat.id, clock],
        )?;
        tx.commit()?;
        Ok(())
    }
}

// Messages.
impl Cache {
    /// Runs `f` in a transaction with the current byte total and commits; the
    /// total `f` returns is assigned only after the commit succeeds.
    fn write<T>(
        &mut self,
        f: impl FnOnce(&Transaction<'_>, u64) -> Result<(T, u64), CacheError>,
    ) -> Result<T, CacheError> {
        let tx = self.conn.transaction()?;
        let (out, bytes) = f(&tx, self.bytes)?;
        tx.commit()?;
        self.bytes = bytes;
        Ok(out)
    }

    /// Inserts or replaces messages of one thread, then enforces the bounds.
    /// Messages `thread` does not address (see [`addresses`]), invalid or
    /// oversized messages are skipped.
    pub fn put_messages(&mut self, thread: ThreadKey, msgs: &[Message]) -> Result<(), CacheError> {
        let chat = thread.chat;
        note_rejected(thread, msgs);
        self.write(|tx, mut bytes| {
            register_chat(tx, chat)?;
            for m in msgs.iter().filter(|m| addresses(thread, m)) {
                bytes = upsert(tx, chat, m, bytes)?;
            }
            Ok(((), trim_chat(tx, chat, bytes)?))
        })?;
        self.enforce_budget()
    }

    /// Makes the cache agree with a server page covering ids `lo..=hi` of
    /// `thread`: its cached messages in that range that the server did not
    /// return are deleted. Other topics' rows interleave by id and are never
    /// touched. Returns the deleted ids.
    pub fn reconcile_range(
        &mut self,
        thread: ThreadKey,
        lo: MsgId,
        hi: MsgId,
        server: &[Message],
    ) -> Result<Vec<MsgId>, CacheError> {
        let chat = thread.chat;
        note_rejected(thread, server);
        let page: Vec<&Message> = server
            .iter()
            .filter(|m| addresses(thread, m) && (lo..=hi).contains(&m.id))
            .collect();
        let present: HashSet<MsgId> = page.iter().map(|m| m.id).collect();
        let gone = self.write(|tx, bytes| {
            register_chat(tx, chat)?;
            let gone: Vec<MsgId> = ids_in_range(tx, thread, lo, hi)?
                .into_iter()
                .filter(|id| !present.contains(id))
                .collect();
            let mut bytes = delete_ids(tx, chat, &gone, bytes)?;
            for m in page {
                bytes = upsert(tx, chat, m, bytes)?;
            }
            Ok((gone, trim_chat(tx, chat, bytes)?))
        })?;
        self.enforce_budget()?;
        Ok(gone)
    }

    pub fn delete_messages(&mut self, chat: ChatId, ids: &[MsgId]) -> Result<(), CacheError> {
        self.write(|tx, bytes| Ok(((), delete_ids(tx, chat, ids, bytes)?)))
    }

    /// Deletes every cached message of `chat`, whatever its thread.
    pub fn delete_chat_messages(&mut self, chat: ChatId) -> Result<(), CacheError> {
        self.write(|tx, bytes| Ok(((), delete_chat_history(tx, chat, bytes)?)))
    }

    /// Commit the quarantine before attempting deletion. Only the purge
    /// transaction can clear its marker, so rollback leaves reads blocked.
    pub(super) fn purge_history(&mut self, chat: Option<ChatId>) -> Result<(), CacheError> {
        if let Err(err) = quarantine_history(&self.conn, chat) {
            self.history_disabled = true;
            return Err(err);
        }
        if let Some(chat) = chat {
            return self.write(|tx, bytes| {
                let bytes = delete_chat_history(tx, chat, bytes)?;
                tx.execute(
                    "DELETE FROM history_quarantine WHERE kind = ?1 AND chat = ?2",
                    params![kind_code(chat.kind), chat.id],
                )?;
                Ok(((), bytes))
            });
        }
        self.write(|tx, _| {
            purge_account_history(tx)?;
            Ok(((), 0))
        })
    }

    /// Deletion without a chat (private chats and basic groups, whose ids are
    /// account-unique). Returns what was deleted, grouped by chat.
    pub fn delete_unscoped(
        &mut self,
        ids: &[MsgId],
    ) -> Result<Vec<(ChatId, Vec<MsgId>)>, CacheError> {
        self.write(|tx, mut bytes| {
            let mut deleted = Vec::new();
            for &id in ids {
                let owner: Option<(i64, i64)> = tx
                    .query_row(
                        "SELECT kind, chat FROM messages WHERE kind IN (0, 1) AND id = ?1",
                        [id.0],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some(chat) = owner.and_then(|(kind, chat)| chat_id(kind, chat)) else {
                    continue;
                };
                bytes = delete_ids(tx, chat, &[id], bytes)?;
                deleted.push((chat, id));
            }
            Ok((group_by_chat(deleted), bytes))
        })
    }

    /// Newest `limit` messages, ascending.
    pub fn tail(&mut self, thread: ThreadKey, limit: u32) -> Result<Vec<Message>, CacheError> {
        let mut v = self.page(thread, Page::Tail, i64::from(i32::MAX), limit)?;
        v.reverse();
        Ok(v)
    }

    /// Up to `limit` messages older than `before`, ascending.
    pub fn before(
        &mut self,
        thread: ThreadKey,
        before: MsgId,
        limit: u32,
    ) -> Result<Vec<Message>, CacheError> {
        let mut v = self.page(thread, Page::Before, i64::from(before.0), limit)?;
        v.reverse();
        Ok(v)
    }

    /// Up to `limit` messages newer than `after`, ascending.
    pub fn after(
        &mut self,
        thread: ThreadKey,
        after: MsgId,
        limit: u32,
    ) -> Result<Vec<Message>, CacheError> {
        self.page(thread, Page::After, i64::from(after.0), limit)
    }

    /// A page of `thread` (see [`addresses`]). Bad rows are deleted and
    /// skipped (see [`decode_message`]).
    fn page(
        &mut self,
        thread: ThreadKey,
        page: Page,
        bound: i64,
        limit: u32,
    ) -> Result<Vec<Message>, CacheError> {
        if self.history_disabled {
            return Ok(Vec::new());
        }
        let chat = thread.chat;
        let (sql, args) = page_query(thread, page, bound, limit);
        let mut out = Vec::new();
        let mut bad = Vec::new();
        {
            let mut stmt = self.conn.prepare_cached(&sql)?;
            let mut rows = stmt.query(args)?;
            while let Some(row) = rows.next()? {
                let id: i32 = row.get(0)?;
                match decode_message(chat, id, row.get(1)?, row.get(2)?) {
                    Some(m) => out.push(m),
                    None => bad.push(MsgId(id)),
                }
            }
        }
        if !bad.is_empty() {
            self.delete_messages(chat, &bad)?;
        }
        Ok(out)
    }

    /// Evicts the oldest messages of the least recently used chats until under
    /// budget. Each step is an indexed lookup plus one bounded delete.
    fn enforce_budget(&mut self) -> Result<(), CacheError> {
        for _ in 0..MAX_EVICT_STEPS {
            if self.bytes <= self.budget {
                return Ok(());
            }
            if !self.write(evict_step)? {
                return Err(CacheError::OverBudget);
            }
        }
        if self.bytes <= self.budget {
            Ok(())
        } else {
            Err(CacheError::OverBudget)
        }
    }
}

fn quarantine_history(conn: &Connection, chat: Option<ChatId>) -> Result<(), CacheError> {
    // Sync the marker's WAL commit before purge. The later purge and marker
    // removal share one transaction and can roll back together.
    conn.pragma_update(None, "synchronous", "FULL")?;
    let marked = if let Some(chat) = chat {
        conn.execute(
            "INSERT OR IGNORE INTO history_quarantine (kind, chat)
             SELECT kind, chat FROM cached_chats WHERE kind = ?1 AND chat = ?2",
            params![kind_code(chat.kind), chat.id],
        )
    } else {
        conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('history_quarantined', 1)",
            [],
        )
    };
    let restored = conn.pragma_update(None, "synchronous", "NORMAL");
    marked?;
    Ok(restored?)
}

fn retry_quarantined_history(conn: &mut Connection) -> Result<(), CacheError> {
    let tx = conn.transaction()?;
    let (account, scoped): (bool, bool) = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'history_quarantined'),
                EXISTS (SELECT 1 FROM history_quarantine)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if account {
        purge_account_history(&tx)?;
    } else if scoped {
        tx.execute_batch(
            "DELETE FROM messages WHERE (kind, chat) IN (SELECT kind, chat FROM history_quarantine);
             DELETE FROM history_quarantine;",
        )?;
    }
    Ok(tx.commit()?)
}

fn purge_account_history(tx: &Transaction<'_>) -> Result<(), CacheError> {
    // Deleting the LRU rows also deletes their scoped quarantine markers.
    tx.execute_batch(
        "DELETE FROM messages;
         DELETE FROM cached_chats;
         DELETE FROM meta WHERE key = 'history_quarantined';",
    )?;
    Ok(())
}

fn delete_chat_history(
    tx: &Transaction<'_>,
    chat: ChatId,
    mut bytes: u64,
) -> Result<u64, CacheError> {
    let mut stmt =
        tx.prepare_cached("DELETE FROM messages WHERE kind = ?1 AND chat = ?2 RETURNING size")?;
    let mut rows = stmt.query(params![kind_code(chat.kind), chat.id])?;
    while let Some(row) = rows.next()? {
        bytes = bytes.saturating_sub(to_u64(row.get(0)?));
    }
    Ok(bytes)
}

/// Deletes up to `EVICT_BATCH` of the least recently used chat's oldest
/// messages, forgetting the chat once it is empty. Returns whether there was a
/// chat to evict from.
fn evict_step(tx: &Transaction<'_>, bytes: u64) -> Result<(bool, u64), CacheError> {
    let victim: Option<(i64, i64)> = tx
        .query_row(
            "SELECT kind, chat FROM cached_chats ORDER BY last_access LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((kind, chat)) = victim else {
        return Ok((false, bytes));
    };
    let (rows, freed) = delete_oldest(tx, kind, chat, EVICT_BATCH)?;
    if rows == 0 {
        tx.execute(
            "DELETE FROM cached_chats WHERE kind = ?1 AND chat = ?2",
            params![kind, chat],
        )?;
    }
    Ok((true, bytes.saturating_sub(freed)))
}

/// Ensures `chat` has an LRU row (never opened = evicted first).
fn register_chat(tx: &Transaction<'_>, chat: ChatId) -> Result<(), CacheError> {
    tx.execute(
        "INSERT OR IGNORE INTO cached_chats (kind, chat, last_access) VALUES (?1, ?2, 0)",
        params![kind_code(chat.kind), chat.id],
    )?;
    Ok(())
}

/// Inserts or replaces one message; returns the updated byte total.
fn upsert(tx: &Transaction<'_>, chat: ChatId, m: &Message, bytes: u64) -> Result<u64, CacheError> {
    if !m.is_valid() {
        return Ok(bytes);
    }
    let Some(body) = encode(m)? else {
        return Ok(bytes); // never store what we would refuse to load
    };
    let kind = kind_code(chat.kind);
    let topic = topic_code(m.thread.topic);
    let old: Option<i64> = tx
        .query_row(
            "SELECT size FROM messages WHERE kind = ?1 AND chat = ?2 AND id = ?3",
            params![kind, chat.id, m.id.0],
            |r| r.get(0),
        )
        .optional()?;
    let size = i64::try_from(body.len()).unwrap_or(i64::MAX);
    tx.execute(
        "INSERT OR REPLACE INTO messages (kind, chat, id, topic, size, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![kind, chat.id, m.id.0, topic, size, body],
    )?;
    Ok(bytes
        .saturating_sub(to_u64(old.unwrap_or(0)))
        .saturating_add(to_u64(size)))
}

/// Deletes `ids` of `chat`; returns the updated byte total.
fn delete_ids(
    tx: &Transaction<'_>,
    chat: ChatId,
    ids: &[MsgId],
    bytes: u64,
) -> Result<u64, CacheError> {
    let mut stmt = tx.prepare_cached(
        "DELETE FROM messages WHERE kind = ?1 AND chat = ?2 AND id = ?3 RETURNING size",
    )?;
    let kind = kind_code(chat.kind);
    let mut bytes = bytes;
    for id in ids {
        let size: Option<i64> = stmt
            .query_row(params![kind, chat.id, id.0], |r| r.get(0))
            .optional()?;
        bytes = bytes.saturating_sub(to_u64(size.unwrap_or(0)));
    }
    Ok(bytes)
}

/// Deletes the `limit` oldest messages of a chat, given by its raw SQL key so
/// eviction also works on rows whose kind no longer decodes. Returns the number
/// of rows deleted and the bytes they freed.
fn delete_oldest(
    tx: &Transaction<'_>,
    kind: i64,
    chat: i64,
    limit: i64,
) -> Result<(usize, u64), CacheError> {
    let mut stmt = tx.prepare_cached(
        "DELETE FROM messages WHERE kind = ?1 AND chat = ?2 AND id IN
         (SELECT id FROM messages WHERE kind = ?1 AND chat = ?2 ORDER BY id LIMIT ?3)
         RETURNING size",
    )?;
    let mut rows = stmt.query(params![kind, chat, limit])?;
    let (mut count, mut freed) = (0usize, 0u64);
    while let Some(row) = rows.next()? {
        count += 1;
        freed = freed.saturating_add(to_u64(row.get(0)?));
    }
    Ok((count, freed))
}

/// The cached ids of `thread` (see [`addresses`]) in `lo..=hi`, by row key.
fn ids_in_range(
    tx: &Transaction<'_>,
    thread: ThreadKey,
    lo: MsgId,
    hi: MsgId,
) -> Result<Vec<MsgId>, CacheError> {
    let rows = Rows::of(thread);
    let sql = format!(
        "SELECT id FROM {} WHERE kind = ?1 AND chat = ?2 AND id BETWEEN ?3 AND ?4{}",
        rows.table(),
        Rows::topic_clause(5)
    );
    let mut stmt = tx.prepare_cached(&sql)?;
    let ids = stmt
        .query_map(rows.params(&[lo.0.into(), hi.0.into()]), |r| {
            Ok(MsgId(r.get(0)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ids)
}

/// Drops the oldest messages of `chat` beyond `MAX_CACHED_PER_CHAT`; returns the
/// updated byte total.
fn trim_chat(tx: &Transaction<'_>, chat: ChatId, bytes: u64) -> Result<u64, CacheError> {
    let kind = kind_code(chat.kind);
    let count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM messages WHERE kind = ?1 AND chat = ?2",
        params![kind, chat.id],
        |r| r.get(0),
    )?;
    let excess = count - i64::from(MAX_CACHED_PER_CHAT);
    if excess <= 0 {
        return Ok(bytes);
    }
    let (_, freed) = delete_oldest(tx, kind, chat.id, excess)?;
    Ok(bytes.saturating_sub(freed))
}

// Media cache: validated, downscaled, re-encoded pictures with LRU eviction.
impl Cache {
    /// Returns the cached blob for `photo` if present and within
    /// [`MAX_MEDIA_ROW_BYTES`], updating its LRU timestamp. Oversized or
    /// non-blob rows are deleted without copying them into Rust memory.
    pub fn get_media(&mut self, photo: PhotoId) -> Result<Option<Vec<u8>>, CacheError> {
        let kind = photo_kind_code(photo.kind);
        let row: Option<(Option<Vec<u8>>, i64)> = self
            .conn
            .query_row(
                "SELECT CASE WHEN typeof(body) = 'blob' AND length(body) <= ?3 THEN body END, size
                 FROM media WHERE kind = ?1 AND id = ?2",
                params![kind, photo.id, media_row_limit()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((body, _)) = row else {
            return Ok(None);
        };
        let Some(body) = body else {
            let _ = self.delete_media(photo);
            return Ok(None);
        };
        let tx = self.conn.transaction()?;
        let clock: i64 = tx.query_row(
            "UPDATE meta SET value = value + 1 WHERE key = 'clock' RETURNING value",
            [],
            |r| r.get(0),
        )?;
        tx.execute(
            "UPDATE media SET last_access = ?3 WHERE kind = ?1 AND id = ?2",
            params![kind, photo.id, clock],
        )?;
        tx.commit()?;
        Ok(Some(body))
    }

    /// Stores a validated, re-encoded media blob and evicts least-recently-used
    /// entries to stay within [`MAX_MEDIA_CACHE_BYTES`]. Blobs that are empty or
    /// exceed [`MAX_MEDIA_ROW_BYTES`] are ignored.
    pub fn put_media(&mut self, photo: PhotoId, blob: &[u8]) -> Result<(), CacheError> {
        if blob.is_empty() || blob.len() > MAX_MEDIA_ROW_BYTES {
            return Ok(());
        }
        let Ok(size) = i64::try_from(blob.len()) else {
            return Ok(());
        };
        let kind = photo_kind_code(photo.kind);
        let tx = self.conn.transaction()?;
        let old: Option<i64> = tx
            .query_row(
                "SELECT size FROM media WHERE kind = ?1 AND id = ?2",
                params![kind, photo.id],
                |r| r.get(0),
            )
            .optional()?;
        let clock: i64 = tx.query_row(
            "UPDATE meta SET value = value + 1 WHERE key = 'clock' RETURNING value",
            [],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO media (kind, id, size, last_access, body)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![kind, photo.id, size, clock, blob],
        )?;
        let mut total = self
            .media_bytes
            .saturating_sub(to_u64(old.unwrap_or(0)))
            .saturating_add(to_u64(size));
        total = evict_media(&tx, total, self.media_budget, photo)?;
        tx.commit()?;
        self.media_bytes = total;
        Ok(())
    }

    /// Removes a single media entry (e.g. a corrupt row).
    pub fn delete_media(&mut self, photo: PhotoId) -> Result<(), CacheError> {
        let kind = photo_kind_code(photo.kind);
        let tx = self.conn.transaction()?;
        let size: Option<i64> = tx
            .query_row(
                "DELETE FROM media WHERE kind = ?1 AND id = ?2 RETURNING size",
                params![kind, photo.id],
                |r| r.get(0),
            )
            .optional()?;
        tx.commit()?;
        self.media_bytes = self.media_bytes.saturating_sub(to_u64(size.unwrap_or(0)));
        Ok(())
    }
}

/// Evicts oldest-accessed media rows (other than the entry just inserted) until
/// `total <= budget`.
fn evict_media(
    tx: &Transaction<'_>,
    mut total: u64,
    budget: u64,
    keep: PhotoId,
) -> Result<u64, CacheError> {
    if total <= budget {
        return Ok(total);
    }
    let keep_kind = photo_kind_code(keep.kind);
    let mut pick = tx.prepare_cached(
        "SELECT kind, id, size FROM media
         WHERE NOT (kind = ?1 AND id = ?2)
         ORDER BY last_access ASC LIMIT 64",
    )?;
    let mut del = tx.prepare_cached("DELETE FROM media WHERE kind = ?1 AND id = ?2")?;
    for _ in 0..MAX_EVICT_STEPS {
        if total <= budget {
            return Ok(total);
        }
        let victims: Vec<(i64, i64, i64)> = pick
            .query_map(params![keep_kind, keep.id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        if victims.is_empty() {
            break;
        }
        for (k, id, sz) in victims {
            if total <= budget {
                break;
            }
            del.execute(params![k, id])?;
            total = total.saturating_sub(to_u64(sz));
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `kind IN (0, 1)` SQL (index and unscoped deletion) must select exactly
    /// the kinds whose message ids are account-unique.
    #[test]
    fn account_unique_kinds_match_sql_codes() {
        for kind in [PeerKind::User, PeerKind::Chat, PeerKind::Channel] {
            let code = kind_code(kind);
            assert_eq!(kind_from_code(code), Some(kind));
            assert_eq!(
                kind.has_account_unique_ids(),
                [0, 1].contains(&code),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn media_cache_puts_gets_evicts_lru_and_drops_oversized() {
        let dir = tempfile::tempdir().unwrap();
        let key = CacheKey::generate().unwrap();
        let mut cache = Cache::open(dir.path(), &key).unwrap();
        cache.set_media_budget(100);

        let a = PhotoId {
            kind: PhotoKind::Photo,
            id: 1,
        };
        let b = PhotoId {
            kind: PhotoKind::Photo,
            id: 2,
        };
        let c = PhotoId {
            kind: PhotoKind::Document,
            id: 1,
        };
        cache.put_media(a, &[1u8; 60]).unwrap();
        cache.put_media(b, &[2u8; 40]).unwrap();
        assert_eq!(cache.media_bytes(), 100);
        // Touch `a` so `b` becomes least recently used.
        assert_eq!(cache.get_media(a).unwrap(), Some(vec![1u8; 60]));
        // Inserting `c` (40 bytes) must evict `b`, keeping `a` and `c`.
        cache.put_media(c, &[3u8; 40]).unwrap();
        assert_eq!(cache.get_media(b).unwrap(), None);
        assert_eq!(cache.get_media(a).unwrap(), Some(vec![1u8; 60]));
        assert_eq!(cache.get_media(c).unwrap(), Some(vec![3u8; 40]));
        assert_eq!(cache.media_bytes(), 100);

        // An unowned cache with media rows is Foreign.
        assert_eq!(cache.bind(None).unwrap(), Binding::Foreign);

        // Corrupt oversized row inserted directly into SQLite is dropped on read.
        let big = vec![9u8; MAX_MEDIA_ROW_BYTES + 1];
        let d = PhotoId {
            kind: PhotoKind::Photo,
            id: 99,
        };
        cache
            .conn()
            .execute(
                "INSERT INTO media (kind, id, size, last_access, body) VALUES (0, 99, ?1, 999, ?2)",
                params![i64::try_from(big.len()).unwrap(), big],
            )
            .unwrap();
        assert_eq!(cache.get_media(d).unwrap(), None);
    }
}
