//! SQLite session store: transcripts, resume, and checkpoints.
//!
//! The store owns `~/.niki/sessions.db` (ADR-006). It reads and writes only its
//! own schema and imports no other session store. Timestamps are Unix seconds
//! taken from [`std::time::SystemTime`], and message order is the autoincrement
//! id, so a transcript replays in the order it was written.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use niki_provider::Image;
use rusqlite::{Connection, OptionalExtension, ToSql, params};
use sha2::{Digest, Sha256};

pub mod export;
pub mod goals;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    created_at INTEGER NOT NULL,
    title TEXT,
    cwd TEXT NOT NULL,
    archived_at INTEGER
);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(id),
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    images TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS messages_session ON messages(session_id, id);
CREATE TABLE IF NOT EXISTS checkpoints (
    session_id TEXT NOT NULL REFERENCES sessions(id),
    label TEXT NOT NULL,
    message_id INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, label)
);
CREATE TABLE IF NOT EXISTS events (
    session_id TEXT NOT NULL REFERENCES sessions(id),
    seq INTEGER NOT NULL,
    turn INTEGER NOT NULL,
    kind TEXT NOT NULL,
    call_id TEXT,
    name TEXT,
    payload TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, seq)
);
CREATE INDEX IF NOT EXISTS events_session_turn ON events(session_id, turn);
CREATE TABLE IF NOT EXISTS edits (
    session_id TEXT NOT NULL REFERENCES sessions(id),
    call_id TEXT NOT NULL,
    path TEXT NOT NULL,
    before_sha TEXT,
    after_sha TEXT,
    before_text TEXT,
    restorable INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, call_id, path)
);
CREATE TABLE IF NOT EXISTS drafts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cwd TEXT NOT NULL,
    name TEXT NOT NULL,
    text TEXT NOT NULL,
    cursor INTEGER NOT NULL DEFAULT 0,
    images TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (cwd, name)
);
CREATE TABLE IF NOT EXISTS session_views (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id),
    payload TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS histories (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id),
    payload TEXT NOT NULL,
    message_id INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS recipes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    cwd TEXT NOT NULL,
    name TEXT NOT NULL,
    instruction TEXT NOT NULL,
    command TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (cwd, name)
);
CREATE TABLE IF NOT EXISTS goals (
    session_id TEXT NOT NULL REFERENCES sessions(id),
    goal_id TEXT NOT NULL,
    rev INTEGER NOT NULL,
    state TEXT NOT NULL,
    spec TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    legacy INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, goal_id)
);
CREATE TABLE IF NOT EXISTS goal_events (
    session_id TEXT NOT NULL REFERENCES sessions(id),
    goal_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    event_id TEXT NOT NULL,
    rev INTEGER NOT NULL,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, goal_id, seq),
    UNIQUE (session_id, goal_id, event_id)
);
CREATE TABLE IF NOT EXISTS goal_requests (
    session_id TEXT NOT NULL REFERENCES sessions(id),
    goal_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    role TEXT NOT NULL,
    reserved_tokens INTEGER NOT NULL,
    state TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, goal_id, request_id)
);
";

/// Opaque session identifier, generated at [`SessionStore::create`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(String);

impl SessionId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Carry an id the caller read back as text.
    ///
    /// This does not validate anything: the store still refuses an id it never
    /// issued, so a caller may use it to look one up.
    #[must_use]
    pub fn from_text(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One persisted message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: i64,
    pub session_id: SessionId,
    pub role: String,
    pub content: String,
    /// The images the message carried, by digest. Empty for a text row.
    pub images: Vec<SavedImage>,
    pub created_at: i64,
}

/// One transcript row of a turn being saved as a whole.
#[derive(Debug, Clone)]
pub struct TurnRow<'a> {
    /// Who said it: `user`, `assistant`, `tool_call`, `tool_result`,
    /// `tool_error` or `error`.
    pub role: &'a str,
    /// What the row says.
    pub content: &'a str,
    /// Images the row carries; only a prompt row carries any.
    pub images: &'a [Image],
}

/// How one saved turn ended up on disk.
#[derive(Debug)]
pub enum SaveOutcome {
    /// Every row and the snapshot were committed together.
    Saved,
    /// Nothing was committed; the caller must keep the turn marked unsaved.
    Failed(SessionError),
}

impl SaveOutcome {
    /// Whether the turn is on disk.
    #[must_use]
    pub fn saved(&self) -> bool {
        matches!(self, Self::Saved)
    }

    /// The error a failed save stopped on.
    #[must_use]
    pub fn error(&self) -> Option<&SessionError> {
        match self {
            Self::Saved => None,
            Self::Failed(error) => Some(error),
        }
    }
}

/// One canonical journal event, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRecord {
    /// The sequence within the session; the record's stable identity.
    pub seq: i64,
    /// The turn the event belongs to, counted from one within a session.
    pub turn: i64,
    /// `turn_start`, `tool_start`, `tool_end` or `turn_end`.
    pub kind: String,
    /// Pairs a tool start with its end; `None` for turn events.
    pub call_id: Option<String>,
    /// Tool name, when the event names one.
    pub name: Option<String>,
    /// Bounded JSON payload.
    pub payload: String,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
}

/// The longest journal text the store keeps, in bytes.
///
/// A journal row is the durable record, not the screen's copy: enough to
/// reconstruct what the model saw, bounded so a runaway command cannot fill the
/// database. Larger text is clipped on a character boundary with a marker that
/// names how much was dropped.
pub const EVENT_TEXT_LIMIT: usize = 8 * 1024;

/// The longest before-image restore will keep, in bytes.
///
/// A file larger than this was not read whole into the edit journal; the record
/// says so and [`SessionStore::restore_edit`] refuses rather than truncating.
pub const RESTORE_TEXT_LIMIT: usize = 256 * 1024;

/// Clip `text` to [`EVENT_TEXT_LIMIT`] bytes, marking what was dropped.
#[must_use]
pub fn bounded_text(text: &str) -> String {
    if text.len() <= EVENT_TEXT_LIMIT {
        return text.to_owned();
    }
    let mut end = EVENT_TEXT_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let dropped = text.len() - end;
    format!("{}\n[truncated: {dropped} bytes]", &text[..end])
}

/// Lowercase hex SHA-256 of arbitrary bytes, the fingerprint edits record.
#[must_use]
pub fn digest(bytes: &[u8]) -> String {
    sha256(bytes)
}

/// One file a tool call changed, with the fingerprints on either side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditRecord {
    /// The tool call that made the change.
    pub call_id: String,
    /// Absolute path of the file as the tool addressed it.
    pub path: String,
    /// Digest before the change; `None` when the file did not exist.
    pub before_sha: Option<String>,
    /// Digest after the change; `None` when the change removed the file.
    pub after_sha: Option<String>,
    /// Whether the before-image is kept and can be restored.
    pub restorable: bool,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
}

/// What [`SessionStore::restore_edit`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreOutcome {
    /// The file matched the recorded after-state and the before-image is back.
    Restored,
    /// The file no longer matches what the tool left, so nothing was written.
    Conflict {
        /// Digest of what the file holds now; `None` when it is absent.
        current: Option<String>,
    },
    /// No before-image was kept (binary, too large, or unknown call).
    Unavailable,
}

/// One image a message carried, stored once in the media directory.
///
/// The row keeps this record rather than the bytes: two identical screenshots
/// share one file, and the database stays small. The file's name is the digest,
/// so a resumed session reads the same bytes back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedImage {
    /// The name the person's file had, for the chip.
    pub name: String,
    /// MIME type as both wire formats spell it.
    pub media_type: String,
    /// Pixel width, read from the header.
    pub width: u32,
    /// Pixel height, read from the header.
    pub height: u32,
    /// Lowercase hex SHA-256 of the bytes; also the file's stem.
    pub digest: String,
}

impl SavedImage {
    /// The file name under the media directory.
    #[must_use]
    pub fn file_name(&self) -> String {
        let extension = match self.media_type.as_str() {
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "png",
        };
        format!("{}.{extension}", self.digest)
    }
}

/// A draft the person parked, with the caret and attachments it had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftRecord {
    /// Row id, which removal and recall take.
    pub id: i64,
    /// The name the person gave it.
    pub name: String,
    /// The prompt text.
    pub text: String,
    /// Caret as a character index into `text`.
    pub cursor: usize,
    /// Images the draft carried, by digest.
    pub images: Vec<SavedImage>,
    /// When it was first parked.
    pub created_at: i64,
    /// When it was last parked over.
    pub updated_at: i64,
}

/// A saved exercise: an instruction and the command that checks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeRecord {
    /// Row id, which removal takes.
    pub id: i64,
    /// The name the person gave it.
    pub name: String,
    /// The editable prompt the recipe prefills.
    pub instruction: String,
    /// The command that verifies the result, when one was recorded.
    pub command: Option<String>,
    /// When it was first saved.
    pub created_at: i64,
    /// When it was last saved over.
    pub updated_at: i64,
}

/// A session as the `--resume` list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub id: SessionId,
    /// Message count, so the list can show an empty session for what it is.
    pub messages: i64,
    /// The first prompt the person typed, when the session has one.
    pub first_prompt: Option<String>,
    pub title: Option<String>,
    pub cwd: String,
    /// Whether the session was archived, which hides it from the lists a
    /// person picks a session to resume from.
    pub archived: bool,
    pub created_at: i64,
    /// The latest stored write to the session, in Unix seconds.
    ///
    /// The schema records no separate update column, so this is the newest of
    /// the session's `created_at` and its messages' `created_at`.
    pub updated_at: i64,
}

/// An open session database.
#[derive(Debug)]
pub struct SessionStore {
    connection: Connection,
    /// The file the store lives in, so the media directory can sit beside it.
    /// `None` for an in-memory database, which has no neighbour.
    path: Option<PathBuf>,
}

/// The columns every [`Summary`] query reads, in the order its mapper expects.
///
/// The first prompt is the oldest stored `user` message; the count includes
/// every role. Both subqueries read the existing `messages` table, so no
/// schema change is needed. The update time is the newest of the session's
/// creation and its latest message; `MAX` with two arguments is SQLite's
/// scalar maximum, not the aggregate. The archived flag is set when the
/// session carries an archival stamp.
const SUMMARY_COLUMNS: &str = "sessions.id, sessions.title, sessions.cwd, sessions.created_at,
     MAX(sessions.created_at,
         COALESCE((SELECT MAX(created_at) FROM messages
                   WHERE messages.session_id = sessions.id), sessions.created_at)),
     (SELECT COUNT(*) FROM messages WHERE messages.session_id = sessions.id),
     (SELECT content FROM messages
      WHERE messages.session_id = sessions.id AND messages.role = 'user'
      ORDER BY messages.id ASC LIMIT 1),
     (sessions.archived_at IS NOT NULL)";

fn read_recipe(row: &rusqlite::Row<'_>) -> rusqlite::Result<RecipeRecord> {
    Ok(RecipeRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        instruction: row.get(2)?,
        command: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
    })
}

fn read_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<Summary> {
    Ok(Summary {
        id: SessionId(row.get(0)?),
        title: row.get(1)?,
        cwd: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
        messages: row.get(5)?,
        first_prompt: row.get(6)?,
        archived: row.get(7)?,
    })
}

fn read_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventRecord> {
    Ok(EventRecord {
        seq: row.get(0)?,
        turn: row.get(1)?,
        kind: row.get(2)?,
        call_id: row.get(3)?,
        name: row.get(4)?,
        payload: row.get(5)?,
        created_at: row.get(6)?,
    })
}

impl SessionStore {
    /// Open or create the database at `path` and apply the schema.
    ///
    /// The parent directory must exist; creating it is the caller's job.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the file cannot be opened or the
    /// schema cannot be applied.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, SessionError> {
        let path = path.as_ref();
        let connection = Connection::open(path)?;
        // A transcript holds prompts, answers and tool output, so the file
        // must not be readable by another account on the machine.
        restrict_permissions(path)?;
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.execute_batch(SCHEMA)?;
        add_missing_title(&connection)?;
        add_missing_archived(&connection)?;
        add_missing_images(&connection)?;
        add_missing_goal_legacy(&connection)?;
        let path = (path.as_os_str() != ":memory:").then(|| path.to_path_buf());
        Ok(Self { connection, path })
    }

    /// Create a session rooted at `cwd` and return its id.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the insert fails, and
    /// [`SessionError::NonUtf8Path`] when `cwd` is not UTF-8.
    pub fn create(&self, cwd: impl AsRef<Path>) -> Result<SessionId, SessionError> {
        let cwd = cwd.as_ref().to_str().ok_or(SessionError::NonUtf8Path)?;
        let id = SessionId(self.next_id()?);
        self.connection.execute(
            "INSERT INTO sessions (id, created_at, title, cwd) VALUES (?1, ?2, NULL, ?3)",
            params![id.as_str(), now()?, cwd],
        )?;
        Ok(id)
    }

    /// The title a session carries, when it has one.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the query fails.
    pub fn title(&self, session: &SessionId) -> Result<Option<String>, SessionError> {
        self.ensure_session(session)?;
        let title = self.connection.query_row(
            "SELECT title FROM sessions WHERE id = ?1",
            params![session.as_str()],
            |row| row.get(0),
        )?;
        Ok(title)
    }

    /// Replace a session's title and return what was stored.
    ///
    /// The title is trimmed, and an empty one clears the column back to `NULL`.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the write fails.
    pub fn set_title(
        &self,
        session: &SessionId,
        title: Option<&str>,
    ) -> Result<Option<String>, SessionError> {
        self.ensure_session(session)?;
        let title = title
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(str::to_owned);
        self.connection.execute(
            "UPDATE sessions SET title = ?2 WHERE id = ?1",
            params![session.as_str(), title],
        )?;
        Ok(title)
    }

    /// Mark a session archived, or restore it, without touching its transcript.
    ///
    /// An archived session keeps its messages and stays readable; the flag is
    /// only what the resume lists filter on. Archiving an archived session
    /// refreshes the stamp, and restoring a live one is a no-op.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the write fails.
    pub fn set_archived(&self, session: &SessionId, archived: bool) -> Result<(), SessionError> {
        self.ensure_session(session)?;
        let stamp = if archived { Some(now()?) } else { None };
        self.connection.execute(
            "UPDATE sessions SET archived_at = ?2 WHERE id = ?1",
            params![session.as_str(), stamp],
        )?;
        Ok(())
    }

    /// Copy a session's messages into a new session and return the new id.
    ///
    /// The copy keeps the source's workspace, message order, roles, bodies and
    /// write times, so the transcript replays exactly as it was written. The
    /// fork is titled after the source with ` (fork)` appended, and an
    /// untitled source stays untitled. The source is not modified.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the copy fails.
    pub fn fork(&self, session: &SessionId) -> Result<SessionId, SessionError> {
        self.ensure_session(session)?;
        let id = SessionId(self.next_id()?);
        let title: Option<String> = self.connection.query_row(
            "SELECT title FROM sessions WHERE id = ?1",
            params![session.as_str()],
            |row| row.get(0),
        )?;
        let title = title
            .map(|title| title.trim().to_owned())
            .filter(|title| !title.is_empty())
            .map(|title| format!("{title} (fork)"));
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO sessions (id, created_at, title, cwd)
             SELECT ?1, ?2, ?3, cwd FROM sessions WHERE id = ?4",
            params![id.as_str(), now()?, title, session.as_str()],
        )?;
        transaction.execute(
            "INSERT INTO messages (session_id, role, content, images, created_at)
             SELECT ?1, role, content, images, created_at FROM messages
             WHERE session_id = ?2
             ORDER BY id ASC",
            params![id.as_str(), session.as_str()],
        )?;
        transaction.execute(
            "INSERT INTO events (session_id, seq, turn, kind, call_id, name, payload, created_at)
             SELECT ?1, seq, turn, kind, call_id, name, payload, created_at FROM events
             WHERE session_id = ?2 ORDER BY seq ASC",
            params![id.as_str(), session.as_str()],
        )?;
        transaction.execute(
            "INSERT INTO edits (session_id, call_id, path, before_sha, after_sha, before_text, restorable, created_at)
             SELECT ?1, call_id, path, before_sha, after_sha, before_text, restorable, created_at
             FROM edits WHERE session_id = ?2",
            params![id.as_str(), session.as_str()],
        )?;
        // The copied history's watermark names the source's message ids; the
        // copy renumbers its rows, so the snapshot covers them only when the
        // source had none after it. Otherwise the copy rebuilds from rows.
        transaction.execute(
            "INSERT INTO histories (session_id, payload, message_id, updated_at)
             SELECT ?1, h.payload,
                    (SELECT COALESCE(MAX(id), 0) FROM messages WHERE session_id = ?1),
                    h.updated_at
             FROM histories h
             WHERE h.session_id = ?2
               AND h.message_id >= (SELECT COALESCE(MAX(id), 0) FROM messages WHERE session_id = ?2)",
            params![id.as_str(), session.as_str()],
        )?;
        transaction.execute(
            "INSERT INTO session_views (session_id, payload, updated_at)
             SELECT ?1, payload, updated_at FROM session_views WHERE session_id = ?2",
            params![id.as_str(), session.as_str()],
        )?;
        transaction.commit()?;
        Ok(id)
    }

    /// Every session, newest first, archived ones included.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn list(&self) -> Result<Vec<Summary>, SessionError> {
        self.summaries("", &[])
    }

    /// Every live session, newest first; archived sessions are left out.
    ///
    /// This is the listing a person picks a session to resume from. Archiving
    /// hides a session from it without deleting anything, and [`find`] still
    /// reaches that session by id.
    ///
    /// [`find`]: SessionStore::find
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn list_active(&self) -> Result<Vec<Summary>, SessionError> {
        self.summaries("WHERE sessions.archived_at IS NULL", &[])
    }

    /// Every session rooted at `cwd`, newest first, archived ones included.
    ///
    /// The workspace key is the stored `cwd` text, the same equality
    /// [`SessionStore::latest_active`] resumes by, so a caller must not hash
    /// or otherwise normalise the path itself.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NonUtf8Path`] when `cwd` is not UTF-8, and
    /// [`SessionError::Sqlite`] when the query fails.
    pub fn list_for(&self, cwd: impl AsRef<Path>) -> Result<Vec<Summary>, SessionError> {
        let cwd = cwd.as_ref().to_str().ok_or(SessionError::NonUtf8Path)?;
        self.summaries("WHERE sessions.cwd = ?1", &[&cwd])
    }

    /// Every live session rooted at `cwd`, newest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NonUtf8Path`] when `cwd` is not UTF-8, and
    /// [`SessionError::Sqlite`] when the query fails.
    pub fn list_for_active(&self, cwd: impl AsRef<Path>) -> Result<Vec<Summary>, SessionError> {
        let cwd = cwd.as_ref().to_str().ok_or(SessionError::NonUtf8Path)?;
        self.summaries(
            "WHERE sessions.cwd = ?1 AND sessions.archived_at IS NULL",
            &[&cwd],
        )
    }

    /// One session by id, when it exists.
    ///
    /// An archived session is still found by its id, so an explicit resume or
    /// fork keeps working.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn find(&self, id: &str) -> Result<Option<Summary>, SessionError> {
        let summary = self
            .connection
            .query_row(
                &format!("SELECT {SUMMARY_COLUMNS} FROM sessions WHERE sessions.id = ?1"),
                params![id],
                read_summary,
            )
            .optional()?;
        Ok(summary)
    }

    /// The newest live session rooted at `cwd`, when there is one.
    ///
    /// An archived session is never the workspace's current session, so
    /// `--continue` and `--resume last` skip it and fall back to the newest
    /// one before it.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NonUtf8Path`] when `cwd` is not UTF-8, and
    /// [`SessionError::Sqlite`] when the query fails.
    pub fn latest_active(&self, cwd: impl AsRef<Path>) -> Result<Option<Summary>, SessionError> {
        let cwd = cwd.as_ref().to_str().ok_or(SessionError::NonUtf8Path)?;
        let summary = self
            .connection
            .query_row(
                &format!(
                    "SELECT {SUMMARY_COLUMNS}
                     FROM sessions WHERE sessions.cwd = ?1 AND sessions.archived_at IS NULL
                     ORDER BY sessions.created_at DESC, sessions.rowid DESC
                     LIMIT 1"
                ),
                params![cwd],
                read_summary,
            )
            .optional()?;
        Ok(summary)
    }

    fn summaries(
        &self,
        filter: &str,
        arguments: &[&dyn ToSql],
    ) -> Result<Vec<Summary>, SessionError> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {SUMMARY_COLUMNS}
             FROM sessions
             {filter}
             ORDER BY sessions.created_at DESC, sessions.rowid DESC",
        ))?;
        let rows = statement.query_map(arguments, read_summary)?;
        let mut summaries = Vec::new();
        for summary in rows {
            summaries.push(summary?);
        }
        Ok(summaries)
    }

    /// Append one message and return its id.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the insert fails.
    pub fn append(
        &self,
        session: &SessionId,
        role: &str,
        content: &str,
    ) -> Result<i64, SessionError> {
        self.append_with_images(session, role, content, &[])
    }

    /// Append one message that carries images and return its id.
    ///
    /// Each image is written once under its digest; a duplicate costs no second
    /// file, and the row records the digest rather than the bytes.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] or [`SessionError::Media`] when the
    /// write fails.
    pub fn append_with_images(
        &self,
        session: &SessionId,
        role: &str,
        content: &str,
        images: &[Image],
    ) -> Result<i64, SessionError> {
        self.ensure_session(session)?;
        let mut saved = Vec::with_capacity(images.len());
        for image in images {
            saved.push(self.put_media(image)?);
        }
        let record = images_json(&saved);
        self.connection.execute(
            "INSERT INTO messages (session_id, role, content, images, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![session.as_str(), role, content, record, now()?],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    /// Save one finished turn and its history snapshot, or nothing.
    ///
    /// The rows are the turn's transcript messages in order; the snapshot, when
    /// given, records the conversation payload the resume path rebuilds from,
    /// with its watermark naming the turn's last row. Everything commits in one
    /// transaction: a failure anywhere leaves the store exactly as it was, so a
    /// partial transcript can never read as a complete turn and a retry after
    /// the fault is cleared writes the record once.
    ///
    /// Media bytes are written to the media directory before the transaction
    /// opens; a media failure leaves no rows behind and nothing to undo.
    pub fn append_turn(
        &self,
        session: &SessionId,
        rows: &[TurnRow<'_>],
        snapshot: Option<&str>,
    ) -> SaveOutcome {
        if let Err(error) = self.ensure_session(session) {
            return SaveOutcome::Failed(error);
        }
        let mut saved_images = Vec::new();
        for row in rows {
            for image in row.images {
                match self.put_media(image) {
                    Ok(saved) => saved_images.push(saved),
                    Err(error) => return SaveOutcome::Failed(error),
                }
            }
        }
        let transaction = match self.connection.unchecked_transaction() {
            Ok(transaction) => transaction,
            Err(error) => return SaveOutcome::Failed(error.into()),
        };
        let mut images = saved_images.into_iter().peekable();
        let mut last_id = 0i64;
        for row in rows {
            let attached: Vec<SavedImage> = (&mut images).take(row.images.len()).collect();
            let record = images_json(&attached);
            let stamp = match now() {
                Ok(stamp) => stamp,
                Err(error) => return SaveOutcome::Failed(error),
            };
            if let Err(error) = transaction.execute(
                "INSERT INTO messages (session_id, role, content, images, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![session.as_str(), row.role, row.content, record, stamp],
            ) {
                return SaveOutcome::Failed(error.into());
            }
            last_id = transaction.last_insert_rowid();
        }
        if let Some(payload) = snapshot {
            let stamp = match now() {
                Ok(stamp) => stamp,
                Err(error) => return SaveOutcome::Failed(error),
            };
            if let Err(error) = transaction.execute(
                "INSERT INTO histories (session_id, payload, message_id, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(session_id) DO UPDATE SET
                    payload = excluded.payload,
                    message_id = excluded.message_id,
                    updated_at = excluded.updated_at",
                params![session.as_str(), payload, last_id, stamp],
            ) {
                return SaveOutcome::Failed(error.into());
            }
        }
        match transaction.commit() {
            Ok(()) => SaveOutcome::Saved,
            Err(error) => SaveOutcome::Failed(error.into()),
        }
    }

    /// Append one canonical journal event and return its sequence number.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the insert fails.
    pub fn append_event(
        &self,
        session: &SessionId,
        turn: u32,
        kind: &str,
        call_id: Option<&str>,
        name: Option<&str>,
        payload: &str,
    ) -> Result<i64, SessionError> {
        self.ensure_session(session)?;
        let turn = i64::from(turn);
        let seq: i64 = self.connection.query_row(
            "INSERT INTO events (session_id, seq, turn, kind, call_id, name, payload, created_at)
             SELECT ?1, COALESCE(MAX(seq), 0) + 1, ?2, ?3, ?4, ?5, ?6, ?7
             FROM events WHERE session_id = ?1
             RETURNING seq",
            params![session.as_str(), turn, kind, call_id, name, payload, now()?],
            |row| row.get(0),
        )?;
        Ok(seq)
    }

    /// Every journal event for a session, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn events(&self, session: &SessionId) -> Result<Vec<EventRecord>, SessionError> {
        let mut statement = self.connection.prepare(
            "SELECT seq, turn, kind, call_id, name, payload, created_at
             FROM events WHERE session_id = ?1 ORDER BY seq ASC",
        )?;
        let rows = statement.query_map(params![session.as_str()], read_event)?;
        let mut events = Vec::new();
        for event in rows {
            events.push(event?);
        }
        Ok(events)
    }

    /// Save the view a session should reopen with.
    ///
    /// This is display state — the selection, pin, inspector and scroll — not
    /// model history, so it lives in its own row instead of the journal. The
    /// payload is opaque to the store; the caller owns its version and shape.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the write fails.
    pub fn save_view(&self, session: &SessionId, payload: &str) -> Result<(), SessionError> {
        self.ensure_session(session)?;
        self.connection.execute(
            "INSERT INTO session_views (session_id, payload, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(session_id) DO UPDATE
             SET payload = excluded.payload, updated_at = excluded.updated_at",
            params![session.as_str(), payload, now()?],
        )?;
        Ok(())
    }

    /// The last saved view for a session, when one was saved.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn load_view(&self, session: &SessionId) -> Result<Option<String>, SessionError> {
        Ok(self
            .connection
            .query_row(
                "SELECT payload FROM session_views WHERE session_id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The turn number a new turn should take: one past the newest journaled.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn next_turn(&self, session: &SessionId) -> Result<u32, SessionError> {
        let next: i64 = self.connection.query_row(
            "SELECT COALESCE(MAX(turn), 0) + 1 FROM events WHERE session_id = ?1",
            params![session.as_str()],
            |row| row.get(0),
        )?;
        Ok(u32::try_from(next).unwrap_or(u32::MAX))
    }

    /// Tool calls in the newest turn that started but never reported an end.
    ///
    /// A row here means the process stopped mid-call: the outcome is unknown,
    /// and nothing may be replayed until a person decides what to do.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn unfinished_calls(&self, session: &SessionId) -> Result<Vec<EventRecord>, SessionError> {
        let mut statement = self.connection.prepare(
            "SELECT seq, turn, kind, call_id, name, payload, created_at
             FROM events
             WHERE session_id = ?1
               AND turn = (SELECT MAX(turn) FROM events WHERE session_id = ?1)
               AND kind = 'tool_start'
               AND call_id IS NOT NULL
               AND call_id NOT IN (
                   SELECT call_id FROM events
                   WHERE session_id = ?1 AND kind = 'tool_end' AND call_id IS NOT NULL
               )
             ORDER BY seq ASC",
        )?;
        let rows = statement.query_map(params![session.as_str()], read_event)?;
        let mut calls = Vec::new();
        for call in rows {
            calls.push(call?);
        }
        Ok(calls)
    }

    /// Tool calls in the newest turn when its provider result was never
    /// acknowledged.
    ///
    /// A turn that ended in `error` after at least one tool ran records
    /// `"delivery":"unknown"` in its `turn_end` payload. Returns the count of
    /// tool calls that already ran, so a resumed screen can say the effects
    /// may be on disk and were not replayed.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn unknown_delivery_tool_calls(
        &self,
        session: &SessionId,
    ) -> Result<Option<usize>, SessionError> {
        let payload: Option<String> = self
            .connection
            .query_row(
                "SELECT payload FROM events
                 WHERE session_id = ?1 AND kind = 'turn_end'
                 ORDER BY seq DESC LIMIT 1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(payload) = payload else {
            return Ok(None);
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload) else {
            return Ok(None);
        };
        if value.get("delivery").and_then(serde_json::Value::as_str) != Some("unknown") {
            return Ok(None);
        }
        let calls = value
            .get("tool_calls")
            .and_then(serde_json::Value::as_u64)
            .and_then(|calls| usize::try_from(calls).ok())
            .unwrap_or(0);
        Ok(Some(calls))
    }

    /// Record one file a tool call changed, with both fingerprints.
    ///
    /// The before-image is kept only when it is text and within
    /// [`RESTORE_TEXT_LIMIT`]; a binary or oversized file still records both
    /// digests, so a restore can say the exact state is unavailable rather than
    /// guess. `None` means the file did not exist on that side.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the write fails.
    pub fn record_edit(
        &self,
        session: &SessionId,
        call_id: &str,
        path: &str,
        before: Option<&[u8]>,
        after: Option<&[u8]>,
    ) -> Result<(), SessionError> {
        self.ensure_session(session)?;
        let before_sha = before.map(sha256);
        let after_sha = after.map(sha256);
        let before_text = before.and_then(|bytes| {
            if bytes.len() > RESTORE_TEXT_LIMIT {
                return None;
            }
            std::str::from_utf8(bytes).ok().map(str::to_owned)
        });
        let restorable = before.is_none() || before_text.is_some();
        self.connection.execute(
            "INSERT INTO edits (session_id, call_id, path, before_sha, after_sha,
                                before_text, restorable, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(session_id, call_id, path) DO UPDATE SET
                before_sha = excluded.before_sha,
                after_sha = excluded.after_sha,
                before_text = excluded.before_text,
                restorable = excluded.restorable",
            params![
                session.as_str(),
                call_id,
                path,
                before_sha,
                after_sha,
                before_text,
                i64::from(restorable),
                now()?
            ],
        )?;
        Ok(())
    }

    /// Record one edit whose fingerprints the tool already computed.
    ///
    /// [`SessionStore::record_edit`] hashes the bytes itself; this is the path
    /// for a tool that read the file at its write boundary and reports the
    /// digests rather than the bytes.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the write fails.
    #[allow(clippy::too_many_arguments)]
    pub fn record_edit_fingerprints(
        &self,
        session: &SessionId,
        call_id: &str,
        path: &str,
        before_sha: Option<&str>,
        after_sha: Option<&str>,
        before_text: Option<&str>,
        restorable: bool,
    ) -> Result<(), SessionError> {
        self.ensure_session(session)?;
        self.connection.execute(
            "INSERT INTO edits (session_id, call_id, path, before_sha, after_sha,
                                before_text, restorable, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(session_id, call_id, path) DO UPDATE SET
                before_sha = excluded.before_sha,
                after_sha = excluded.after_sha,
                before_text = excluded.before_text,
                restorable = excluded.restorable",
            params![
                session.as_str(),
                call_id,
                path,
                before_sha,
                after_sha,
                before_text,
                i64::from(restorable),
                now()?
            ],
        )?;
        Ok(())
    }

    /// Every edit recorded for a session, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn edits(&self, session: &SessionId) -> Result<Vec<EditRecord>, SessionError> {
        let mut statement = self.connection.prepare(
            "SELECT call_id, path, before_sha, after_sha, restorable, created_at
             FROM edits WHERE session_id = ?1 ORDER BY rowid ASC",
        )?;
        let rows = statement.query_map(params![session.as_str()], |row| {
            Ok(EditRecord {
                call_id: row.get(0)?,
                path: row.get(1)?,
                before_sha: row.get(2)?,
                after_sha: row.get(3)?,
                restorable: row.get::<_, i64>(4)? != 0,
                created_at: row.get(5)?,
            })
        })?;
        let mut edits = Vec::new();
        for edit in rows {
            edits.push(edit?);
        }
        Ok(edits)
    }

    /// Put one recorded edit back, but only if the file still matches what the
    /// tool left.
    ///
    /// A person's later change is never overwritten: if the current digest is
    /// not the recorded after-state, this returns
    /// [`RestoreOutcome::Conflict`] and writes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the record cannot be read, and
    /// [`SessionError::Edit`] when the file cannot be read or written.
    pub fn restore_edit(
        &self,
        session: &SessionId,
        call_id: &str,
        path: &str,
    ) -> Result<RestoreOutcome, SessionError> {
        type EditRow = (Option<String>, Option<String>, Option<String>, i64);
        let row: Option<EditRow> = self
            .connection
            .query_row(
                "SELECT before_sha, after_sha, before_text, restorable
                 FROM edits WHERE session_id = ?1 AND call_id = ?2 AND path = ?3",
                params![session.as_str(), call_id, path],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((before_sha, after_sha, before_text, restorable)) = row else {
            return Ok(RestoreOutcome::Unavailable);
        };
        if restorable == 0 {
            return Ok(RestoreOutcome::Unavailable);
        }
        let path = Path::new(path);
        let current = match std::fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(source) => {
                return Err(SessionError::Edit {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };
        let current_sha = current.as_deref().map(sha256);
        if current_sha != after_sha {
            return Ok(RestoreOutcome::Conflict {
                current: current_sha,
            });
        }
        if before_sha.is_none() {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(source) => {
                    return Err(SessionError::Edit {
                        path: path.to_path_buf(),
                        source,
                    });
                }
            }
            return Ok(RestoreOutcome::Restored);
        }
        let Some(text) = before_text else {
            return Ok(RestoreOutcome::Unavailable);
        };
        write_atomically(path, text.as_bytes())?;
        Ok(RestoreOutcome::Restored)
    }

    /// The directory images are kept in, beside the database file.
    #[must_use]
    pub fn media_dir(&self) -> Option<PathBuf> {
        self.path
            .as_ref()
            .and_then(|path| path.parent())
            .map(|parent| parent.join("media"))
    }

    /// Write one image under its digest, returning the record a row keeps.
    ///
    /// `create_new` makes a second identical image a no-op rather than a
    /// rewrite, so the file is never torn.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Media`] when the directory or the file cannot be
    /// written.
    pub fn put_media(&self, image: &Image) -> Result<SavedImage, SessionError> {
        let digest = sha256(&image.data);
        let saved = SavedImage {
            name: image.name.clone(),
            media_type: image.media_type.as_str().to_owned(),
            width: image.width,
            height: image.height,
            digest,
        };
        let Some(dir) = self.media_dir() else {
            return Ok(saved);
        };
        std::fs::create_dir_all(&dir).map_err(|source| SessionError::Media {
            path: dir.clone(),
            source,
        })?;
        let path = dir.join(saved.file_name());
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(&image.data)
                    .map_err(|source| SessionError::Media {
                        path: path.clone(),
                        source,
                    })?;
            }
            // Already stored under this digest: identical bytes, same file.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(source) => {
                return Err(SessionError::Media { path, source });
            }
        }
        Ok(saved)
    }

    /// Read one stored image back, when its file is still there.
    #[must_use]
    pub fn image(dir: &Path, saved: &SavedImage) -> Option<Image> {
        let data = std::fs::read(dir.join(saved.file_name())).ok()?;
        Image::from_bytes(saved.name.clone(), data).ok()
    }

    /// Keep the model's conversation for a session, replacing the last one.
    ///
    /// `payload` is opaque here; the agent crate writes and reads it. The
    /// snapshot covers every message row written so far, and a later resume
    /// rebuilds only the rows after it from their text.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the write fails.
    pub fn save_history(&self, session: &SessionId, payload: &str) -> Result<(), SessionError> {
        self.ensure_session(session)?;
        let watermark: i64 = self.connection.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM messages WHERE session_id = ?1",
            params![session.as_str()],
            |row| row.get(0),
        )?;
        self.connection.execute(
            "INSERT INTO histories (session_id, payload, message_id, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(session_id) DO UPDATE SET
                payload = excluded.payload,
                message_id = excluded.message_id,
                updated_at = excluded.updated_at",
            params![session.as_str(), payload, watermark, now()?],
        )?;
        Ok(())
    }

    /// The saved conversation and the last message row it covers, if any.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn history(&self, session: &SessionId) -> Result<Option<(String, i64)>, SessionError> {
        Ok(self
            .connection
            .query_row(
                "SELECT payload, message_id FROM histories WHERE session_id = ?1",
                params![session.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    /// Every message of a session, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the query fails.
    pub fn load(&self, session: &SessionId) -> Result<Vec<Message>, SessionError> {
        self.ensure_session(session)?;
        self.messages(session, None)
    }

    /// Park a draft under a name, replacing an earlier draft with that name.
    ///
    /// The images are written once under their digests, the same way a message
    /// stores them, so a recalled draft still finds its media after a restart.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NonUtf8Path`] when `cwd` cannot be stored, or
    /// [`SessionError::Sqlite`] / [`SessionError::Media`] when the write fails.
    pub fn park_draft(
        &self,
        cwd: &Path,
        name: &str,
        text: &str,
        cursor: usize,
        images: &[Image],
    ) -> Result<i64, SessionError> {
        let cwd = cwd.to_str().ok_or(SessionError::NonUtf8Path)?;
        let mut saved = Vec::with_capacity(images.len());
        for image in images {
            saved.push(self.put_media(image)?);
        }
        let record = images_json(&saved);
        let stamp = now()?;
        let existing: Option<i64> = self
            .connection
            .query_row(
                "SELECT id FROM drafts WHERE cwd = ?1 AND name = ?2",
                params![cwd, name],
                |row| row.get(0),
            )
            .optional()?;
        match existing {
            Some(id) => {
                self.connection.execute(
                    "UPDATE drafts SET text = ?1, cursor = ?2, images = ?3, updated_at = ?4
                     WHERE id = ?5",
                    params![text, cursor as i64, record, stamp, id],
                )?;
                Ok(id)
            }
            None => {
                self.connection.execute(
                    "INSERT INTO drafts (cwd, name, text, cursor, images, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                    params![cwd, name, text, cursor as i64, record, stamp],
                )?;
                Ok(self.connection.last_insert_rowid())
            }
        }
    }

    /// The drafts parked for a workspace, newest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NonUtf8Path`] when `cwd` cannot be matched, or
    /// [`SessionError::Sqlite`] when the query fails.
    pub fn drafts(&self, cwd: &Path) -> Result<Vec<DraftRecord>, SessionError> {
        let cwd = cwd.to_str().ok_or(SessionError::NonUtf8Path)?;
        let mut statement = self.connection.prepare(
            "SELECT id, name, text, cursor, images, created_at, updated_at
             FROM drafts WHERE cwd = ?1 ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = statement.query_map(params![cwd], |row| {
            let images: Option<String> = row.get(4)?;
            Ok(DraftRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                text: row.get(2)?,
                cursor: usize::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                images: images.as_deref().map(parse_images).unwrap_or_default(),
                created_at: row.get(5)?,
                updated_at: row.get(6)?,
            })
        })?;
        let mut drafts = Vec::new();
        for row in rows {
            drafts.push(row?);
        }
        Ok(drafts)
    }

    /// One draft by id, when it still exists.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn draft(&self, id: i64) -> Result<Option<DraftRecord>, SessionError> {
        let record = self
            .connection
            .query_row(
                "SELECT id, name, text, cursor, images, created_at, updated_at
                 FROM drafts WHERE id = ?1",
                params![id],
                |row| {
                    let images: Option<String> = row.get(4)?;
                    Ok(DraftRecord {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        text: row.get(2)?,
                        cursor: usize::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                        images: images.as_deref().map(parse_images).unwrap_or_default(),
                        created_at: row.get(5)?,
                        updated_at: row.get(6)?,
                    })
                },
            )
            .optional()?;
        Ok(record)
    }

    /// Remove a draft; `false` when no row had that id.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the delete fails.
    pub fn remove_draft(&self, id: i64) -> Result<bool, SessionError> {
        let removed = self
            .connection
            .execute("DELETE FROM drafts WHERE id = ?1", params![id])?;
        Ok(removed > 0)
    }

    /// Rename a parked draft, replacing a draft that already has that name.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the rename fails.
    pub fn rename_draft(&self, id: i64, name: &str) -> Result<bool, SessionError> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(false);
        }
        let transaction = self.connection.unchecked_transaction()?;
        let cwd: Option<String> = transaction
            .query_row("SELECT cwd FROM drafts WHERE id = ?1", params![id], |row| {
                row.get(0)
            })
            .optional()?;
        let Some(cwd) = cwd else {
            return Ok(false);
        };
        transaction.execute(
            "DELETE FROM drafts WHERE cwd = ?1 AND name = ?2 AND id <> ?3",
            params![cwd, name, id],
        )?;
        let stamp = now()?;
        transaction.execute(
            "UPDATE drafts SET name = ?1, updated_at = ?2 WHERE id = ?3",
            params![name, stamp, id],
        )?;
        transaction.commit()?;
        Ok(true)
    }

    /// Save a project exercise under a name, replacing one with that name.
    ///
    /// The recipe is display data keyed by the workspace root, like a parked
    /// draft: it never reaches the model and is never run by saving.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NonUtf8Path`] when `cwd` cannot be stored, and
    /// [`SessionError::Sqlite`] when the write fails.
    pub fn save_recipe(
        &self,
        cwd: &Path,
        name: &str,
        instruction: &str,
        command: Option<&str>,
    ) -> Result<i64, SessionError> {
        let cwd = cwd.to_str().ok_or(SessionError::NonUtf8Path)?;
        let stamp = now()?;
        self.connection.execute(
            "INSERT INTO recipes (cwd, name, instruction, command, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT(cwd, name) DO UPDATE
             SET instruction = excluded.instruction, command = excluded.command,
                 updated_at = excluded.updated_at",
            params![cwd, name, instruction, command, stamp],
        )?;
        Ok(self.connection.query_row(
            "SELECT id FROM recipes WHERE cwd = ?1 AND name = ?2",
            params![cwd, name],
            |row| row.get(0),
        )?)
    }

    /// Every recipe saved for a workspace, newest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NonUtf8Path`] when `cwd` cannot be read, and
    /// [`SessionError::Sqlite`] when the query fails.
    pub fn recipes(&self, cwd: &Path) -> Result<Vec<RecipeRecord>, SessionError> {
        let cwd = cwd.to_str().ok_or(SessionError::NonUtf8Path)?;
        let mut statement = self.connection.prepare(
            "SELECT id, name, instruction, command, created_at, updated_at
             FROM recipes WHERE cwd = ?1 ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = statement.query_map(params![cwd], read_recipe)?;
        let mut recipes = Vec::new();
        for row in rows {
            recipes.push(row?);
        }
        Ok(recipes)
    }

    /// One recipe by its exact name.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NonUtf8Path`] when `cwd` cannot be read, and
    /// [`SessionError::Sqlite`] when the query fails.
    pub fn recipe(&self, cwd: &Path, name: &str) -> Result<Option<RecipeRecord>, SessionError> {
        let cwd = cwd.to_str().ok_or(SessionError::NonUtf8Path)?;
        Ok(self
            .connection
            .query_row(
                "SELECT id, name, instruction, command, created_at, updated_at
                 FROM recipes WHERE cwd = ?1 AND name = ?2",
                params![cwd, name],
                read_recipe,
            )
            .optional()?)
    }

    /// Remove one recipe; `false` when no recipe had that name.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::NonUtf8Path`] when `cwd` cannot be read, and
    /// [`SessionError::Sqlite`] when the delete fails.
    pub fn delete_recipe(&self, cwd: &Path, name: &str) -> Result<bool, SessionError> {
        let cwd = cwd.to_str().ok_or(SessionError::NonUtf8Path)?;
        Ok(self.connection.execute(
            "DELETE FROM recipes WHERE cwd = ?1 AND name = ?2",
            params![cwd, name],
        )? > 0)
    }

    /// Record a checkpoint after the latest message and return its watermark.
    ///
    /// Re-using a label moves that checkpoint forward to the current end of the
    /// transcript, which is what a manual checkpoint should do.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, and [`SessionError::Sqlite`] when the write fails.
    pub fn checkpoint(&self, session: &SessionId, label: &str) -> Result<i64, SessionError> {
        self.ensure_session(session)?;
        let watermark: i64 = self.connection.query_row(
            "SELECT COALESCE(MAX(id), 0) FROM messages WHERE session_id = ?1",
            params![session.as_str()],
            |row| row.get(0),
        )?;
        self.connection.execute(
            "INSERT INTO checkpoints (session_id, label, message_id, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(session_id, label)
             DO UPDATE SET message_id = excluded.message_id, created_at = excluded.created_at",
            params![session.as_str(), label, watermark, now()?],
        )?;
        Ok(watermark)
    }

    /// Messages written up to a checkpoint, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, [`SessionError::UnknownCheckpoint`] for a label the session never
    /// recorded, and [`SessionError::Sqlite`] when the query fails.
    pub fn resume(&self, session: &SessionId, label: &str) -> Result<Vec<Message>, SessionError> {
        self.ensure_session(session)?;
        let watermark: Option<i64> = self
            .connection
            .query_row(
                "SELECT message_id FROM checkpoints WHERE session_id = ?1 AND label = ?2",
                params![session.as_str(), label],
                |row| row.get(0),
            )
            .optional()?;
        let watermark = watermark.ok_or_else(|| SessionError::UnknownCheckpoint {
            session: session.clone(),
            label: label.to_owned(),
        })?;
        self.messages(session, Some(watermark))
    }

    fn messages(
        &self,
        session: &SessionId,
        watermark: Option<i64>,
    ) -> Result<Vec<Message>, SessionError> {
        let mut statement = self.connection.prepare(
            "SELECT id, session_id, role, content, images, created_at
             FROM messages
             WHERE session_id = ?1 AND (?2 IS NULL OR id <= ?2)
             ORDER BY id ASC",
        )?;
        let rows = statement.query_map(params![session.as_str(), watermark], |row| {
            let images: Option<String> = row.get(4)?;
            Ok(Message {
                id: row.get(0)?,
                session_id: SessionId(row.get(1)?),
                role: row.get(2)?,
                content: row.get(3)?,
                images: images.as_deref().map(parse_images).unwrap_or_default(),
                created_at: row.get(5)?,
            })
        })?;
        let mut messages = Vec::new();
        for message in rows {
            messages.push(message?);
        }
        Ok(messages)
    }

    fn ensure_session(&self, session: &SessionId) -> Result<(), SessionError> {
        let known: Option<i64> = self
            .connection
            .query_row(
                "SELECT rowid FROM sessions WHERE id = ?1",
                params![session.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        known.map_or_else(
            || {
                Err(SessionError::UnknownSession {
                    id: session.clone(),
                })
            },
            |_| Ok(()),
        )
    }

    fn next_id(&self) -> Result<String, SessionError> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| SessionError::Clock)?
            .as_nanos();
        for attempt in 0..16_u32 {
            let id = format!("{nanos:032x}-{attempt:02x}");
            let taken: Option<i64> = self
                .connection
                .query_row(
                    "SELECT rowid FROM sessions WHERE id = ?1",
                    params![id.as_str()],
                    |row| row.get(0),
                )
                .optional()?;
            if taken.is_none() {
                return Ok(id);
            }
        }
        Err(SessionError::IdCollision)
    }
}

/// Add the `title` column to a database created before it was declared.
///
/// `CREATE TABLE IF NOT EXISTS` leaves an existing table alone, so a store
/// opened over an older file needs the column added explicitly.
fn add_missing_title(connection: &Connection) -> Result<(), SessionError> {
    let present: bool = connection.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'title'
         )",
        [],
        |row| row.get(0),
    )?;
    if !present {
        connection.execute("ALTER TABLE sessions ADD COLUMN title TEXT", [])?;
    }
    Ok(())
}

/// Add the `archived_at` column to a database created before it was declared.
///
/// The store shipped through 2.1.x without the column, so `CREATE TABLE IF NOT
/// EXISTS` leaves those files alone; the `ALTER` adds it in place and keeps
/// every row. It is re-runnable, because a store is opened on every command.
fn add_missing_archived(connection: &Connection) -> Result<(), SessionError> {
    let present: bool = connection.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'archived_at'
         )",
        [],
        |row| row.get(0),
    )?;
    if !present {
        connection.execute("ALTER TABLE sessions ADD COLUMN archived_at INTEGER", [])?;
    }
    Ok(())
}

/// Add the `images` column to a database created before it was declared.
///
/// A store opened over an older file keeps every row; its messages simply carry
/// no images, which reads back as an empty list.
fn add_missing_images(connection: &Connection) -> Result<(), SessionError> {
    let present: bool = connection.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM pragma_table_info('messages') WHERE name = 'images'
         )",
        [],
        |row| row.get(0),
    )?;
    if !present {
        connection.execute("ALTER TABLE messages ADD COLUMN images TEXT", [])?;
    }
    Ok(())
}

/// Mark goals in an older database as legacy history of uncertain mixing.
///
/// Earlier builds reused the id `g1` for every goal in a session, so a
/// database written before this column existed may hold events from two
/// goals under one id. The migration keeps the rows and flags them, so a
/// reader can show them as uncertain instead of trusting the mixture.
fn add_missing_goal_legacy(connection: &Connection) -> Result<(), SessionError> {
    let present: bool = connection.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM pragma_table_info('goals') WHERE name = 'legacy'
         )",
        [],
        |row| row.get(0),
    )?;
    if !present {
        connection.execute(
            "ALTER TABLE goals ADD COLUMN legacy INTEGER NOT NULL DEFAULT 1",
            [],
        )?;
    }
    Ok(())
}

/// The digest of an image, as the file stem a row points at.
fn sha256(data: &[u8]) -> String {
    use std::fmt::Write as _;

    let digest = Sha256::digest(data);
    let mut text = String::with_capacity(64);
    for byte in digest {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// The `images` column value for a row, or `None` when it carried none.
fn images_json(images: &[SavedImage]) -> Option<String> {
    if images.is_empty() {
        return None;
    }
    let values: Vec<serde_json::Value> = images
        .iter()
        .map(|image| {
            serde_json::json!({
                "name": image.name,
                "media_type": image.media_type,
                "width": image.width,
                "height": image.height,
                "digest": image.digest,
            })
        })
        .collect();
    Some(serde_json::Value::Array(values).to_string())
}

/// Read the `images` column back into saved records, dropping anything malformed.
fn parse_images(text: &str) -> Vec<SavedImage> {
    let Ok(serde_json::Value::Array(values)) = serde_json::from_str(text) else {
        return Vec::new();
    };
    values
        .iter()
        .filter_map(|value| {
            Some(SavedImage {
                name: value.get("name")?.as_str()?.to_owned(),
                media_type: value.get("media_type")?.as_str()?.to_owned(),
                width: u32::try_from(value.get("width")?.as_u64()?).ok()?,
                height: u32::try_from(value.get("height")?.as_u64()?).ok()?,
                digest: value.get("digest")?.as_str()?.to_owned(),
            })
        })
        .collect()
}

/// Replace a file's contents through a sibling temporary file and a rename.
///
/// A crash leaves either the old file or the new one, never a half-written
/// mix. The temporary name carries the process id so two writers cannot pick
/// the same sibling.
fn write_atomically(path: &Path, bytes: &[u8]) -> Result<(), SessionError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map_or_else(|| "restore".into(), |name| name.to_string_lossy());
    let temp = parent.join(format!(".{name}.niki-{}.tmp", std::process::id()));
    std::fs::write(&temp, bytes).map_err(|source| SessionError::Edit {
        path: path.to_path_buf(),
        source,
    })?;
    std::fs::rename(&temp, path).map_err(|source| {
        let _ = std::fs::remove_file(&temp);
        SessionError::Edit {
            path: path.to_path_buf(),
            source,
        }
    })?;
    Ok(())
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) -> Result<(), SessionError> {
    use std::os::unix::fs::PermissionsExt;

    if path.as_os_str() == ":memory:" {
        return Ok(());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|source| {
        SessionError::Permissions {
            path: path.to_path_buf(),
            source,
        }
    })
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> Result<(), SessionError> {
    Ok(())
}

fn now() -> Result<i64, SessionError> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| SessionError::Clock)?
        .as_secs();
    i64::try_from(seconds).map_err(|_| SessionError::Clock)
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("session store: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("unknown session: {id}")]
    UnknownSession { id: SessionId },
    #[error("session {session} has no checkpoint named `{label}`")]
    UnknownCheckpoint { session: SessionId, label: String },
    #[error("the working directory is not valid UTF-8")]
    NonUtf8Path,
    #[error("cannot restrict the permissions of {path}: {source}")]
    Permissions {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot write {path}: {source}")]
    Media {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot restore {path}: {source}")]
    Edit {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("the system clock is before the Unix epoch")]
    Clock,
    #[error("could not allocate a unique session id")]
    IdCollision,
    #[error("session store: the goal spec is unreadable: {0}")]
    GoalSpec(String),
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rusqlite::Connection;
    use tempfile::TempDir;

    use super::{SaveOutcome, SessionError, SessionStore, TurnRow};

    fn open(temp: &TempDir) -> SessionStore {
        SessionStore::open(temp.path().join("sessions.db")).expect("store")
    }

    fn contents(store: &SessionStore, session: &super::SessionId) -> Vec<(String, String, i64)> {
        store
            .load(session)
            .expect("load")
            .into_iter()
            .map(|message| (message.role, message.content, message.created_at))
            .collect()
    }

    /// Abort one message insert through the shared schema, the way a full
    /// disk or a schema fault stops a save midway.
    fn arm_turn_fault(path: &std::path::Path) {
        let raw = Connection::open(path).expect("raw connection");
        raw.execute(
            "CREATE TRIGGER turn_fault BEFORE INSERT ON messages
             WHEN NEW.role = 'fault'
             BEGIN SELECT RAISE(ABORT, 'synthetic turn fault'); END;",
            [],
        )
        .expect("trigger");
    }

    fn disarm_turn_fault(path: &std::path::Path) {
        let raw = Connection::open(path).expect("raw connection");
        raw.execute("DROP TRIGGER turn_fault", []).expect("drop");
    }

    #[test]
    fn a_turn_that_fails_halfway_saves_nothing_and_reports_itself_unsaved() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let cwd = temp.path().join("project");
        let session = store.create(&cwd).expect("create");
        arm_turn_fault(&temp.path().join("sessions.db"));
        let rows = [
            TurnRow {
                role: "user",
                content: "count the rows",
                images: &[],
            },
            TurnRow {
                role: "fault",
                content: "reading",
                images: &[],
            },
            TurnRow {
                role: "assistant",
                content: "still reading",
                images: &[],
            },
        ];

        let outcome = store.append_turn(&session, &rows, Some("the answer, with usage"));

        assert!(matches!(outcome, SaveOutcome::Failed(_)), "{outcome:?}");
        assert!(
            contents(&store, &session).is_empty(),
            "a failed turn save must not leave a partial transcript"
        );
        assert!(
            store.history(&session).expect("history").is_none(),
            "no snapshot may claim the failed turn"
        );
    }

    #[test]
    fn a_completed_turn_saves_every_row_and_the_snapshot_together() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let cwd = temp.path().join("project");
        let session = store.create(&cwd).expect("create");
        let rows = [
            TurnRow {
                role: "user",
                content: "hello",
                images: &[],
            },
            TurnRow {
                role: "assistant",
                content: "hi",
                images: &[],
            },
        ];

        let outcome = store.append_turn(&session, &rows, Some("conv payload"));

        assert!(matches!(outcome, SaveOutcome::Saved), "{outcome:?}");
        let saved = contents(&store, &session);
        assert_eq!(saved.len(), 2, "both rows landed");
        assert_eq!(saved[0].1, "hello");
        assert_eq!(saved[1].1, "hi");
        let (_payload, watermark) = store
            .history(&session)
            .expect("history")
            .expect("a saved turn has a snapshot");
        assert_eq!(
            watermark, 2,
            "the snapshot covers the turn's second message row"
        );
    }

    #[test]
    fn a_retry_after_a_failed_save_writes_exactly_one_record() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let cwd = temp.path().join("project");
        let session = store.create(&cwd).expect("create");
        let database = temp.path().join("sessions.db");
        arm_turn_fault(&database);
        let rows = [
            TurnRow {
                role: "user",
                content: "first",
                images: &[],
            },
            TurnRow {
                role: "fault",
                content: "answer",
                images: &[],
            },
        ];

        let broken = store.append_turn(&session, &rows, Some("payload"));
        assert!(matches!(broken, SaveOutcome::Failed(_)));
        disarm_turn_fault(&database);
        let retry_rows = [
            TurnRow {
                role: "user",
                content: "first",
                images: &[],
            },
            TurnRow {
                role: "assistant",
                content: "answer",
                images: &[],
            },
        ];
        let outcome = store.append_turn(&session, &retry_rows, Some("payload"));
        assert!(matches!(outcome, SaveOutcome::Saved));
        assert_eq!(
            contents(&store, &session).len(),
            2,
            "the retry writes one logical record, not two"
        );
    }

    #[test]
    fn fork_copies_the_transcript_and_leaves_the_source_untouched() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let cwd = temp.path().join("project");
        let source = store.create(&cwd).expect("create");
        store
            .set_title(&source, Some("port the parser"))
            .expect("title");
        store
            .append(&source, "user", "read lib.rs")
            .expect("append");
        store
            .append(&source, "assistant", "read it")
            .expect("append");
        store.append(&source, "tool", "3 lines").expect("append");
        let before = store.load(&source).expect("load");

        let forked = store.fork(&source).expect("fork");

        assert_ne!(forked, source, "the copy gets its own id");
        assert_eq!(
            store.load(&source).expect("load"),
            before,
            "the source transcript is not rewritten"
        );
        let copied = store.load(&forked).expect("load");
        assert_eq!(
            copied
                .iter()
                .map(|message| (message.role.as_str(), message.content.as_str()))
                .collect::<Vec<_>>(),
            [
                ("user", "read lib.rs"),
                ("assistant", "read it"),
                ("tool", "3 lines")
            ],
            "order, roles and bodies are kept"
        );
        assert!(
            copied.windows(2).all(|pair| pair[0].id < pair[1].id),
            "the copy keeps the write order"
        );
        assert_ne!(copied[0].id, before[0].id, "the copy has new message rows");
        assert!(copied.iter().all(|message| message.session_id == forked));
        assert_eq!(
            copied
                .iter()
                .map(|message| message.created_at)
                .collect::<Vec<_>>(),
            before
                .iter()
                .map(|message| message.created_at)
                .collect::<Vec<_>>(),
            "a copy keeps the recorded write times"
        );

        let summary = store.find(forked.as_str()).expect("find").expect("found");
        assert_eq!(summary.title.as_deref(), Some("port the parser (fork)"));
        assert_eq!(summary.cwd, cwd.to_string_lossy());
        assert_eq!(summary.messages, 3);
        assert!(!summary.archived);
        assert_eq!(store.list().expect("list").len(), 2);
    }

    #[test]
    fn a_fork_of_an_untitled_session_is_untitled() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let source = store.create(temp.path()).expect("create");

        let forked = store.fork(&source).expect("fork");

        assert_eq!(
            store.find(forked.as_str()).expect("find").unwrap().title,
            None
        );
        assert_eq!(store.list().expect("list").len(), 2);
    }

    #[test]
    fn a_whitespace_title_does_not_become_a_fork_title() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let source = store.create(temp.path()).expect("create");
        store.set_title(&source, Some("  ")).expect("title");

        let forked = store.fork(&source).expect("fork");

        assert_eq!(store.title(&forked).expect("title"), None);
    }

    #[test]
    fn a_fork_of_an_unknown_session_is_unknown() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);

        assert!(matches!(
            store.fork(&super::SessionId("absent".to_owned())),
            Err(SessionError::UnknownSession { .. })
        ));
        assert!(
            store.list().expect("list").is_empty(),
            "nothing was written"
        );
    }

    #[test]
    fn archiving_sets_the_summary_flag_and_restoring_clears_it() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let session = store.create(temp.path()).expect("create");
        store.append(&session, "user", "keep me").expect("append");

        store.set_archived(&session, true).expect("archive");
        let summary = store.find(session.as_str()).expect("find").unwrap();
        assert!(summary.archived);
        assert_eq!(summary.messages, 1, "the transcript is untouched");
        assert_eq!(store.load(&session).expect("load").len(), 1);

        store.set_archived(&session, false).expect("restore");
        assert!(
            !store
                .find(session.as_str())
                .expect("find")
                .unwrap()
                .archived
        );
    }

    #[test]
    fn archiving_an_unknown_session_is_unknown() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);

        assert!(matches!(
            store.set_archived(&super::SessionId("absent".to_owned()), true),
            Err(SessionError::UnknownSession { .. })
        ));
    }

    #[test]
    fn a_database_from_the_released_schema_gains_archived_at_without_losing_rows() {
        let temp = TempDir::new().expect("temp");
        let path: PathBuf = temp.path().join("sessions.db");
        // The schema the released 2.1.x binary wrote, before `archived_at`.
        {
            let connection = Connection::open(&path).expect("create the old store");
            connection
                .execute_batch(
                    "CREATE TABLE sessions (
                         id TEXT PRIMARY KEY,
                         created_at INTEGER NOT NULL,
                         title TEXT,
                         cwd TEXT NOT NULL
                     );
                     CREATE TABLE messages (
                         id INTEGER PRIMARY KEY AUTOINCREMENT,
                         session_id TEXT NOT NULL REFERENCES sessions(id),
                         role TEXT NOT NULL,
                         content TEXT NOT NULL,
                         created_at INTEGER NOT NULL
                     );
                     CREATE INDEX messages_session ON messages(session_id, id);
                     CREATE TABLE checkpoints (
                         session_id TEXT NOT NULL REFERENCES sessions(id),
                         label TEXT NOT NULL,
                         message_id INTEGER NOT NULL,
                         created_at INTEGER NOT NULL,
                         PRIMARY KEY (session_id, label)
                     );
                     INSERT INTO sessions (id, created_at, title, cwd)
                     VALUES ('2.1-session', 100, 'released', '/work');
                     INSERT INTO messages (session_id, role, content, created_at)
                     VALUES ('2.1-session', 'user', 'hello', 200),
                            ('2.1-session', 'assistant', 'hi', 300);",
                )
                .expect("seed the old store");
        }

        let store = SessionStore::open(&path).expect("migrate in place");
        let listed = store.list().expect("list");
        assert_eq!(listed.len(), 1, "no rows were lost");
        assert_eq!(listed[0].id.as_str(), "2.1-session");
        assert_eq!(listed[0].title.as_deref(), Some("released"));
        assert_eq!(listed[0].messages, 2);
        assert!(!listed[0].archived, "an old row starts live");
        assert_eq!(
            contents(&store, &listed[0].id),
            [
                ("user".to_owned(), "hello".to_owned(), 200),
                ("assistant".to_owned(), "hi".to_owned(), 300),
            ]
        );

        store.set_archived(&listed[0].id, true).expect("archive");
        drop(store);

        // Opening again runs the migration against a column that is there.
        let reopened = SessionStore::open(&path).expect("reopen");
        assert!(
            reopened
                .find("2.1-session")
                .expect("find")
                .unwrap()
                .archived
        );
        assert_eq!(contents(&reopened, &listed[0].id).len(), 2);
    }

    #[test]
    fn journal_events_get_sequence_numbers_and_pair_by_call_id() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let session = store.create(temp.path()).expect("create");

        assert_eq!(store.next_turn(&session).expect("turn"), 1);
        let first = store
            .append_event(&session, 1, "turn_start", None, None, r#"{"prompt":"hi"}"#)
            .expect("append");
        let start = store
            .append_event(
                &session,
                1,
                "tool_start",
                Some("1.1"),
                Some("shell"),
                r#"{"arguments":"{}"}"#,
            )
            .expect("append");
        assert_eq!((first, start), (1, 2), "seq counts within the session");
        assert_eq!(store.next_turn(&session).expect("turn"), 2);

        assert_eq!(
            store.unfinished_calls(&session).expect("unfinished").len(),
            1
        );
        store
            .append_event(
                &session,
                1,
                "tool_end",
                Some("1.1"),
                Some("shell"),
                r#"{"output":"ok","is_error":false}"#,
            )
            .expect("append");
        assert!(
            store
                .unfinished_calls(&session)
                .expect("unfinished")
                .is_empty(),
            "a paired call is not unfinished"
        );

        let events = store.events(&session).expect("events");
        assert_eq!(events.len(), 3);
        assert_eq!(events[1].kind, "tool_start");
        assert_eq!(events[1].call_id.as_deref(), Some("1.1"));
        assert_eq!(events[2].name.as_deref(), Some("shell"));
    }

    #[test]
    fn a_fork_copies_the_journal_and_keeps_its_own_sequence() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let session = store.create(temp.path()).expect("create");
        store
            .append_event(&session, 1, "turn_start", None, None, "{}")
            .expect("append");
        store
            .append_event(&session, 1, "tool_start", Some("1.1"), Some("shell"), "{}")
            .expect("append");

        let forked = store.fork(&session).expect("fork");

        let events = store.events(&forked).expect("events");
        assert_eq!(events.len(), 2, "the copy carries the journal");
        assert_eq!(events[0].seq, 1);
        assert_eq!(
            store.unfinished_calls(&forked).expect("unfinished").len(),
            1,
            "an unfinished call stays visible in the copy"
        );
        store
            .append_event(&forked, 2, "turn_start", None, None, "{}")
            .expect("append");
        assert_eq!(
            store.events(&session).expect("events").len(),
            2,
            "source untouched"
        );
        assert_eq!(store.events(&forked).expect("events").len(), 3);
    }

    #[test]
    fn a_saved_view_round_trips_and_the_fork_copies_it() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let session = store.create(temp.path()).expect("create");
        assert_eq!(
            store.load_view(&session).expect("load"),
            None,
            "nothing is remembered before a view is saved"
        );

        store
            .save_view(&session, r#"{"v":1,"file":2}"#)
            .expect("save");
        assert_eq!(
            store.load_view(&session).expect("load").as_deref(),
            Some(r#"{"v":1,"file":2}"#)
        );

        let forked = store.fork(&session).expect("fork");
        assert_eq!(
            store.load_view(&forked).expect("load").as_deref(),
            Some(r#"{"v":1,"file":2}"#),
            "the copy opens on the same selection"
        );

        store
            .save_view(&session, r#"{"v":1,"file":3}"#)
            .expect("save");
        assert_eq!(
            store.load_view(&forked).expect("load").as_deref(),
            Some(r#"{"v":1,"file":2}"#),
            "the source's later save does not move the copy"
        );
    }

    #[test]
    fn a_recipe_is_saved_listed_replaced_and_deleted() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let root = temp.path();
        assert!(store.recipes(root).expect("recipes").is_empty());

        let id = store
            .save_recipe(
                root,
                "shorter-error",
                "Rewrite this error for a first-time contributor.",
                Some("cargo test --workspace"),
            )
            .expect("save");
        let saved = store.recipe(root, "shorter-error").expect("recipe");
        assert_eq!(
            saved.as_ref().map(|recipe| recipe.id),
            Some(id),
            "the row keeps its id"
        );
        let saved = saved.expect("recipe");
        assert_eq!(
            saved.instruction,
            "Rewrite this error for a first-time contributor."
        );
        assert_eq!(saved.command.as_deref(), Some("cargo test --workspace"));

        let same = store
            .save_recipe(
                root,
                "shorter-error",
                "Lead with the recovery command.",
                None,
            )
            .expect("replace");
        assert_eq!(same, id, "the same name replaces in place");
        let rows = store.recipes(root).expect("recipes");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].instruction, "Lead with the recovery command.");
        assert_eq!(rows[0].command, None);

        assert!(store.delete_recipe(root, "shorter-error").expect("delete"));
        assert!(store.recipes(root).expect("recipes").is_empty());
        assert!(
            !store.delete_recipe(root, "shorter-error").expect("delete"),
            "deleting a missing recipe reports it"
        );
    }

    #[test]
    fn recipes_are_scoped_to_one_workspace() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let one = temp.path().join("one");
        let two = temp.path().join("two");
        store
            .save_recipe(&one, "exercise", "first", Some("one"))
            .expect("save");
        store
            .save_recipe(&two, "exercise", "second", Some("two"))
            .expect("save");
        assert_eq!(
            store
                .recipe(&one, "exercise")
                .expect("recipe")
                .expect("present")
                .instruction,
            "first"
        );
        assert_eq!(
            store
                .recipe(&two, "exercise")
                .expect("recipe")
                .expect("present")
                .instruction,
            "second"
        );
    }

    #[test]
    fn saving_a_view_for_an_unknown_session_is_refused() {
        let temp = TempDir::new().expect("temp");
        let store = open(&temp);
        let missing = super::SessionId("missing".to_owned());
        assert!(matches!(
            store.save_view(&missing, "{}"),
            Err(SessionError::UnknownSession { .. })
        ));
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;
    use tempfile::TempDir;

    pub(crate) fn png(width: u32, height: u32) -> Image {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        Image::from_bytes("shot.png", bytes).expect("a png header")
    }

    #[test]
    fn an_image_is_stored_once_and_the_row_keeps_its_digest() {
        let temp = TempDir::new().expect("temp");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("create");
        store
            .append_with_images(&session, "user", "look", &[png(2, 1)])
            .expect("append");

        let rows = store.load(&session).expect("load");
        assert_eq!(rows[0].images.len(), 1);
        assert_eq!(rows[0].images[0].width, 2);
        assert_eq!(rows[0].images[0].media_type, "image/png");

        let dir = store.media_dir().expect("media dir");
        assert_eq!(std::fs::read_dir(&dir).expect("read").count(), 1);

        // The same bytes again: a second row, but not a second file.
        store
            .append_with_images(&session, "user", "again", &[png(2, 1)])
            .expect("append");
        assert_eq!(std::fs::read_dir(&dir).expect("read").count(), 1);

        let saved = &rows[0].images[0];
        assert!(SessionStore::image(&dir, saved).is_some());
    }

    #[test]
    fn a_missing_media_file_survives_as_a_named_gap() {
        let temp = TempDir::new().expect("temp");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("create");
        store
            .append_with_images(&session, "user", "look", &[png(2, 1)])
            .expect("append");
        let dir = store.media_dir().expect("media dir");
        std::fs::remove_dir_all(&dir).expect("remove media");

        let rows = store.load(&session).expect("load");
        assert_eq!(rows[0].images.len(), 1, "the row still names it");
        assert!(SessionStore::image(&dir, &rows[0].images[0]).is_none());
    }

    #[test]
    fn a_text_row_records_no_images() {
        let temp = TempDir::new().expect("temp");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("create");
        store.append(&session, "user", "hello").expect("append");
        let rows = store.load(&session).expect("load");
        assert!(rows[0].images.is_empty());
    }

    #[test]
    fn a_fork_copies_every_image_reference() {
        let temp = TempDir::new().expect("temp");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let source = store.create(temp.path()).expect("create");
        for count in 0..=2 {
            let images: Vec<Image> = (0..count).map(|_| png(2, 1)).collect();
            store
                .append_with_images(&source, "user", &format!("row-{count}"), &images)
                .expect("append");
        }

        let forked = store.fork(&source).expect("fork");
        let counts = |id: &SessionId| {
            store
                .load(id)
                .expect("load")
                .iter()
                .map(|message| message.images.len())
                .collect::<Vec<_>>()
        };
        assert_eq!(counts(&source), [0, 1, 2]);
        assert_eq!(counts(&forked), [0, 1, 2], "the copy keeps every reference");

        let media = store.media_dir().expect("media dir");
        let copied = store.load(&forked).expect("load");
        assert!(
            SessionStore::image(&media, &copied[2].images[1]).is_some(),
            "both rows point at the same bytes under the digest"
        );
        assert_eq!(
            std::fs::read_dir(&media).expect("read").count(),
            1,
            "identical bytes are stored once"
        );
    }
}

#[cfg(test)]
mod edit_tests {
    use super::*;
    use tempfile::TempDir;

    fn store(temp: &TempDir) -> (SessionStore, SessionId) {
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("create");
        (store, session)
    }

    #[test]
    fn bounded_text_clips_on_a_character_boundary() {
        let short = "hello";
        assert_eq!(bounded_text(short), short);

        let long = "é".repeat(EVENT_TEXT_LIMIT);
        let clipped = bounded_text(&long);
        assert!(clipped.len() > EVENT_TEXT_LIMIT);
        assert!(clipped.contains("[truncated:"));
        assert!(std::str::from_utf8(clipped.as_bytes()).is_ok());
    }

    #[test]
    fn an_edit_restores_only_while_the_file_still_matches() {
        let temp = TempDir::new().expect("temp");
        let (store, session) = store(&temp);
        let path = temp.path().join("note.txt");
        std::fs::write(&path, "before").expect("write");
        let before = std::fs::read(&path).expect("read");
        std::fs::write(&path, "after").expect("write");
        let after = std::fs::read(&path).expect("read");
        store
            .record_edit(
                &session,
                "1.1",
                path.to_str().expect("utf8"),
                Some(&before),
                Some(&after),
            )
            .expect("record");

        assert_eq!(
            store
                .restore_edit(&session, "1.1", path.to_str().expect("utf8"))
                .expect("restore"),
            RestoreOutcome::Restored
        );
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "before");

        // A person's later edit is not overwritten.
        store
            .record_edit(
                &session,
                "1.2",
                path.to_str().expect("utf8"),
                Some(&before),
                Some(&after),
            )
            .expect("record");
        std::fs::write(&path, "human").expect("write");
        let outcome = store
            .restore_edit(&session, "1.2", path.to_str().expect("utf8"))
            .expect("restore");
        match outcome {
            RestoreOutcome::Conflict { current } => {
                assert_eq!(current, Some(digest(b"human")));
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "human");
    }

    #[test]
    fn a_created_file_restores_by_being_removed() {
        let temp = TempDir::new().expect("temp");
        let (store, session) = store(&temp);
        let path = temp.path().join("new.txt");
        std::fs::write(&path, "made").expect("write");
        let after = std::fs::read(&path).expect("read");
        store
            .record_edit(
                &session,
                "1.1",
                path.to_str().expect("utf8"),
                None,
                Some(&after),
            )
            .expect("record");

        assert_eq!(
            store
                .restore_edit(&session, "1.1", path.to_str().expect("utf8"))
                .expect("restore"),
            RestoreOutcome::Restored
        );
        assert!(!path.exists());
    }

    #[test]
    fn a_binary_before_image_is_recorded_but_not_restorable() {
        let temp = TempDir::new().expect("temp");
        let (store, session) = store(&temp);
        let path = temp.path().join("blob.bin");
        let before = [0xff, 0x00, 0xfe];
        let after = [0x01, 0x02];
        store
            .record_edit(
                &session,
                "1.1",
                path.to_str().expect("utf8"),
                Some(&before),
                Some(&after),
            )
            .expect("record");
        let edits = store.edits(&session).expect("edits");
        assert_eq!(edits.len(), 1);
        assert!(!edits[0].restorable);
        assert_eq!(
            store
                .restore_edit(&session, "1.1", path.to_str().expect("utf8"))
                .expect("restore"),
            RestoreOutcome::Unavailable
        );
    }

    #[test]
    fn a_fork_copies_the_edit_journal() {
        let temp = TempDir::new().expect("temp");
        let (store, session) = store(&temp);
        store
            .record_edit(&session, "1.1", "/tmp/note.txt", Some(b"a"), Some(b"b"))
            .expect("record");
        let forked = store.fork(&session).expect("fork");
        assert_eq!(store.edits(&forked).expect("edits").len(), 1);
        assert_eq!(store.edits(&session).expect("edits").len(), 1);
    }

    #[test]
    fn a_draft_keeps_its_caret_and_images_across_reopen() {
        let temp = TempDir::new().expect("temp");
        let path = temp.path().join("sessions.db");
        let store = SessionStore::open(&path).expect("store");
        let cwd = temp.path().join("project");
        std::fs::create_dir_all(&cwd).expect("cwd");
        let image = super::image_tests::png(2, 1);
        let id = store
            .park_draft(&cwd, "shorter error", "keep this", 4, &[image])
            .expect("park");
        let drafts = store.drafts(&cwd).expect("drafts");
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].name, "shorter error");
        assert_eq!(drafts[0].cursor, 4);
        assert_eq!(drafts[0].images.len(), 1);

        drop(store);
        let store = SessionStore::open(&path).expect("reopen");
        let drafts = store.drafts(&cwd).expect("drafts");
        assert_eq!(drafts[0].id, id);
        assert_eq!(drafts[0].text, "keep this");
        assert!(store.remove_draft(id).expect("remove"));
        assert!(store.drafts(&cwd).expect("drafts").is_empty());
        assert!(!store.remove_draft(id).expect("remove again"));
    }

    #[test]
    fn parking_the_same_name_replaces_the_older_draft() {
        let temp = TempDir::new().expect("temp");
        let (store, _session) = store(&temp);
        let cwd = temp.path().join("project");
        let first = store.park_draft(&cwd, "idea", "one", 0, &[]).expect("park");
        let second = store.park_draft(&cwd, "idea", "two", 3, &[]).expect("park");
        assert_eq!(first, second);
        let drafts = store.drafts(&cwd).expect("drafts");
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].text, "two");
    }

    #[test]
    fn renaming_takes_the_name_and_replaces_its_older_holder() {
        let temp = TempDir::new().expect("temp");
        let (store, _session) = store(&temp);
        let cwd = temp.path().join("project");
        let first = store.park_draft(&cwd, "idea", "one", 2, &[]).expect("park");
        store
            .park_draft(&cwd, "other", "two", 0, &[])
            .expect("park");
        assert!(store.rename_draft(first, "renamed").expect("rename"));
        let drafts = store.drafts(&cwd).expect("drafts");
        assert_eq!(drafts.len(), 2);
        assert!(drafts.iter().any(|draft| draft.name == "renamed"));
        assert!(
            store
                .rename_draft(first, "other")
                .expect("rename onto other")
        );
        let drafts = store.drafts(&cwd).expect("drafts");
        assert_eq!(drafts.len(), 1, "the name is the key");
        assert_eq!(drafts[0].id, first);
        assert_eq!(drafts[0].name, "other");
        assert_eq!(drafts[0].text, "one", "the renamed draft keeps its text");
    }

    #[test]
    fn drafts_are_scoped_to_their_workspace() {
        let temp = TempDir::new().expect("temp");
        let (store, _session) = store(&temp);
        store
            .park_draft(&temp.path().join("a"), "idea", "a", 0, &[])
            .expect("park a");
        store
            .park_draft(&temp.path().join("b"), "idea", "b", 0, &[])
            .expect("park b");
        let a = store.drafts(&temp.path().join("a")).expect("a");
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].text, "a");
    }
}
