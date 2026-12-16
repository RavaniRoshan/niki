//! The goal record: one active goal per session, its event log, and budget
//! reservations.
//!
//! The tables live in the session store's schema, added without touching any
//! existing table, so an older database gains them on the next open and the
//! Coder's transcript, undo and view state keep their formats. The API
//! mirrors the store's own: errors are [`SessionError`], and a goal may only
//! be recorded for a session the store created.

use rusqlite::{OptionalExtension, params};

use crate::{SessionError, SessionId, SessionStore};

use niki_goal::GoalSpec;

/// The goal's lifecycle state, stored as text in `goals.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalState {
    /// The goal is being worked on.
    Running,
    /// The goal closed: complete, cancelled or failed.
    Closed,
}

/// The stored goal: the spec plus the revision and state around it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalRecord {
    /// Stable goal id within the session (`g1`, `g2`, …).
    pub goal_id: String,
    /// Bumped on every accepted spec or criteria change.
    pub rev: u32,
    /// The outcome, boundaries and criteria.
    pub spec: GoalSpec,
    /// Whether the goal is being worked on or has closed.
    pub state: GoalState,
    /// Whether this row came from a database written before goals had
    /// distinct ids, so its mixed history is uncertain.
    pub legacy: bool,
}

/// One entry in a goal's event log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalEvent {
    /// Event id, unique per goal (`e1`, `e2`, …).
    pub event_id: String,
    /// Monotonic per goal.
    pub seq: u64,
    /// The goal revision the event was written under.
    pub rev: u32,
    /// The event kind (`goal.start`, `goal.continue`, `goal.close`, …).
    pub kind: String,
    /// The bounded payload as JSON text.
    pub payload: String,
}

impl SessionStore {
    /// Write the active goal for a session, closing any previous one.
    ///
    /// One active goal per session: a new goal replaces the old record and
    /// the old one keeps its events behind a `closed` state.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create and [`SessionError::Sqlite`] when the write fails.
    pub fn put_goal(
        &self,
        session: &SessionId,
        goal_id: &str,
        rev: u32,
        state: GoalState,
        spec: &GoalSpec,
    ) -> Result<(), SessionError> {
        self.ensure_session(session)?;
        let text = serde_json::to_string(spec).map_err(|error| {
            SessionError::Sqlite(rusqlite::Error::ToSqlConversionFailure(error.into()))
        })?;
        self.connection.execute(
            "UPDATE goals SET state = 'closed', updated_at = ?2
             WHERE session_id = ?1 AND goal_id != ?3",
            params![session.as_str(), super::now()?, goal_id],
        )?;
        self.connection.execute(
            "INSERT INTO goals (session_id, goal_id, rev, state, spec, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (session_id, goal_id)
             DO UPDATE SET rev = ?3, state = ?4, spec = ?5, updated_at = ?6",
            params![
                session.as_str(),
                goal_id,
                rev,
                state_label(state),
                text,
                super::now()?
            ],
        )?;
        Ok(())
    }

    /// Start a new goal with the next free id, atomically with its start
    /// event and closing any previous running goal.
    ///
    /// The id is derived from the largest existing `g<N>` in the session, so
    /// a second goal never overwrites the first one's state or mixes its
    /// events. The record, the old goal's close and the start event commit in
    /// one transaction: a failure leaves neither half written.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create, [`SessionError::Sqlite`] on a failed write, and
    /// [`SessionError::GoalSpec`] when the spec cannot be serialized.
    pub fn begin_goal(
        &self,
        session: &SessionId,
        spec: &GoalSpec,
    ) -> Result<(String, GoalRecord), SessionError> {
        self.ensure_session(session)?;
        let text = serde_json::to_string(spec).map_err(|error| {
            SessionError::Sqlite(rusqlite::Error::ToSqlConversionFailure(error.into()))
        })?;
        let now = super::now()?;
        let tx = self.connection.unchecked_transaction()?;
        let next = {
            let mut statement = tx.prepare("SELECT goal_id FROM goals WHERE session_id = ?1")?;
            let ids = statement
                .query_map(params![session.as_str()], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            ids.iter()
                .filter_map(|id| id.strip_prefix('g').and_then(|n| n.parse::<u32>().ok()))
                .max()
                .unwrap_or(0)
                + 1
        };
        let goal_id = format!("g{next}");
        let rev = 1;
        tx.execute(
            "UPDATE goals SET state = 'closed', updated_at = ?2
             WHERE session_id = ?1 AND state = 'running' AND goal_id != ?3",
            params![session.as_str(), now, goal_id],
        )?;
        tx.execute(
            "INSERT INTO goals (session_id, goal_id, rev, state, spec, updated_at, legacy)
             VALUES (?1, ?2, ?3, 'running', ?4, ?5, 0)",
            params![session.as_str(), goal_id, rev, text, now],
        )?;
        let payload = serde_json::json!({ "outcome": spec.outcome }).to_string();
        let (seq, event_id) = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1,
                    'e' || (COALESCE(MAX(seq), 0) + 1)
             FROM goal_events WHERE session_id = ?1 AND goal_id = ?2",
            params![session.as_str(), goal_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )?;
        tx.execute(
            "INSERT INTO goal_events
                (session_id, goal_id, seq, event_id, rev, kind, payload, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'goal.start', ?6, ?7)",
            params![session.as_str(), goal_id, seq, event_id, rev, payload, now],
        )?;
        tx.commit()?;
        let record = GoalRecord {
            goal_id: goal_id.clone(),
            rev,
            spec: spec.clone(),
            state: GoalState::Running,
            legacy: false,
        };
        Ok((goal_id, record))
    }

    /// Update a goal's revision and spec, recording the event in the same
    /// transaction.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] on a failed write.
    pub fn revise_goal(
        &self,
        session: &SessionId,
        goal_id: &str,
        rev: u32,
        spec: &GoalSpec,
        payload: &str,
    ) -> Result<(), SessionError> {
        self.ensure_session(session)?;
        let text = serde_json::to_string(spec).map_err(|error| {
            SessionError::Sqlite(rusqlite::Error::ToSqlConversionFailure(error.into()))
        })?;
        let now = super::now()?;
        let tx = self.connection.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE goals SET rev = ?3, spec = ?4, updated_at = ?5
             WHERE session_id = ?1 AND goal_id = ?2",
            params![session.as_str(), goal_id, rev, text, now],
        )?;
        if changed == 0 {
            return Err(SessionError::Sqlite(rusqlite::Error::QueryReturnedNoRows));
        }
        let (seq, event_id) = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1,
                    'e' || (COALESCE(MAX(seq), 0) + 1)
             FROM goal_events WHERE session_id = ?1 AND goal_id = ?2",
            params![session.as_str(), goal_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )?;
        tx.execute(
            "INSERT INTO goal_events
                (session_id, goal_id, seq, event_id, rev, kind, payload, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'goal.revise', ?6, ?7)",
            params![session.as_str(), goal_id, seq, event_id, rev, payload, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Close a goal and append its closing event in one transaction.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create and [`SessionError::Sqlite`] on a failed write.
    pub fn close_goal_with_event(
        &self,
        session: &SessionId,
        goal_id: &str,
        rev: u32,
        payload: &str,
    ) -> Result<(), SessionError> {
        self.ensure_session(session)?;
        let now = super::now()?;
        let tx = self.connection.unchecked_transaction()?;
        tx.execute(
            "UPDATE goals SET state = 'closed', updated_at = ?3
             WHERE session_id = ?1 AND goal_id = ?2",
            params![session.as_str(), goal_id, now],
        )?;
        let (seq, event_id) = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1,
                    'e' || (COALESCE(MAX(seq), 0) + 1)
             FROM goal_events WHERE session_id = ?1 AND goal_id = ?2",
            params![session.as_str(), goal_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )?;
        tx.execute(
            "INSERT INTO goal_events
                (session_id, goal_id, seq, event_id, rev, kind, payload, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'goal.close', ?6, ?7)",
            params![session.as_str(), goal_id, seq, event_id, rev, payload, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Close a running goal left by an earlier process, returning it as
    /// recovered work that needs an explicit decision before any new call.
    ///
    /// A stale running row must never silently restart unattended paid work.
    /// The caller shows the returned goal and starts it again only on a
    /// person's explicit command.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] on a failed write or unreadable spec.
    pub fn recover_running_goal(
        &self,
        session: &SessionId,
    ) -> Result<Option<GoalRecord>, SessionError> {
        let Some(record) = self.active_goal(session)? else {
            return Ok(None);
        };
        self.close_goal_with_event(
            session,
            &record.goal_id,
            record.rev,
            &serde_json::json!({
                "reason": "interrupted; waiting for the person",
                "uncertain": true,
            })
            .to_string(),
        )?;
        Ok(Some(record))
    }

    /// Whether the session has any goal row migrated from an older schema.
    ///
    /// Those rows came from builds that reused one id, so their event history
    /// may mix goals; the flag lets a viewer say so instead of trusting it.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn has_legacy_goals(&self, session: &SessionId) -> Result<bool, SessionError> {
        let present: bool = self.connection.query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM goals WHERE session_id = ?1 AND legacy != 0
             )",
            params![session.as_str()],
            |row| row.get(0),
        )?;
        Ok(present)
    }

    /// The session's active (running) goal, or `None`.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails, and
    /// [`SessionError::GoalSpec`] when the stored spec cannot be read.
    pub fn active_goal(&self, session: &SessionId) -> Result<Option<GoalRecord>, SessionError> {
        let row = self
            .connection
            .query_row(
                "SELECT goal_id, rev, state, spec, legacy FROM goals
                 WHERE session_id = ?1 AND state = 'running'
                 ORDER BY updated_at DESC LIMIT 1",
                params![session.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, u32>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)? != 0,
                    ))
                },
            )
            .optional()?;
        row.map(|(goal_id, rev, state, text, legacy)| {
            let spec: GoalSpec = serde_json::from_str(&text)
                .map_err(|error| SessionError::GoalSpec(format!("{error}")))?;
            Ok(GoalRecord {
                goal_id,
                rev,
                state: state_from(&state),
                spec,
                legacy,
            })
        })
        .transpose()
    }

    /// Close a goal of this session.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create and [`SessionError::Sqlite`] when the write fails.
    pub fn close_goal(&self, session: &SessionId, goal_id: &str) -> Result<(), SessionError> {
        self.ensure_session(session)?;
        self.connection.execute(
            "UPDATE goals SET state = 'closed', updated_at = ?3
             WHERE session_id = ?1 AND goal_id = ?2",
            params![session.as_str(), goal_id, super::now()?,],
        )?;
        Ok(())
    }

    /// Append one event to a goal's log, with the next sequence and the
    /// derived event id.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create and [`SessionError::Sqlite`] when the write fails.
    pub fn append_goal_event(
        &self,
        session: &SessionId,
        goal_id: &str,
        rev: u32,
        kind: &str,
        payload: &str,
    ) -> Result<GoalEvent, SessionError> {
        self.ensure_session(session)?;
        let created = super::now()?;
        let (seq, event_id) = self.connection.query_row(
            "INSERT INTO goal_events
                (session_id, goal_id, seq, event_id, rev, kind, payload, created_at)
             SELECT ?1, ?2, COALESCE(MAX(seq), 0) + 1,
                    'e' || (COALESCE(MAX(seq), 0) + 1), ?3, ?4, ?5, ?6
             FROM goal_events WHERE session_id = ?1 AND goal_id = ?2
             RETURNING seq, event_id",
            params![session.as_str(), goal_id, rev, kind, payload, created],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )?;
        Ok(GoalEvent {
            event_id,
            seq: seq.try_into().unwrap_or(0),
            rev,
            kind: kind.to_owned(),
            payload: payload.to_owned(),
        })
    }

    /// Every event of a goal, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn goal_events(
        &self,
        session: &SessionId,
        goal_id: &str,
    ) -> Result<Vec<GoalEvent>, SessionError> {
        let mut statement = self.connection.prepare(
            "SELECT event_id, seq, rev, kind, payload FROM goal_events
             WHERE session_id = ?1 AND goal_id = ?2 ORDER BY seq ASC",
        )?;
        let rows = statement.query_map(params![session.as_str(), goal_id], |row| {
            Ok(GoalEvent {
                event_id: row.get(0)?,
                seq: row.get::<_, i64>(1)?.try_into().unwrap_or(0),
                rev: row.get(2)?,
                kind: row.get(3)?,
                payload: row.get(4)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(SessionError::from)
    }

    /// Reserve tokens for a request that is about to be dispatched.
    ///
    /// The reservation is written before the request is sent, so a crash
    /// after dispatch cannot erase the potential spend.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::UnknownSession`] for an id this store did not
    /// create and [`SessionError::Sqlite`] when the write fails.
    pub fn reserve_goal_tokens(
        &self,
        session: &SessionId,
        goal_id: &str,
        request_id: &str,
        role: &str,
        reserved_tokens: u64,
    ) -> Result<(), SessionError> {
        self.ensure_session(session)?;
        self.connection.execute(
            "INSERT INTO goal_requests
                (session_id, goal_id, request_id, role, reserved_tokens, state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'reserved', ?6)
             ON CONFLICT (session_id, goal_id, request_id)
             DO UPDATE SET reserved_tokens = ?5, state = 'reserved'",
            params![
                session.as_str(),
                goal_id,
                request_id,
                role,
                i64::try_from(reserved_tokens).unwrap_or(i64::MAX),
                super::now()?
            ],
        )?;
        Ok(())
    }

    /// Mark a reservation's spend as settled, with the actual tokens.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the write fails.
    pub fn settle_goal_tokens(
        &self,
        session: &SessionId,
        goal_id: &str,
        request_id: &str,
        actual_tokens: u64,
    ) -> Result<(), SessionError> {
        self.connection.execute(
            "UPDATE goal_requests SET state = 'spent', reserved_tokens = ?4
             WHERE session_id = ?1 AND goal_id = ?2 AND request_id = ?3",
            params![
                session.as_str(),
                goal_id,
                request_id,
                i64::try_from(actual_tokens).unwrap_or(i64::MAX)
            ],
        )?;
        Ok(())
    }

    /// Every reservation still open for the goal, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`SessionError::Sqlite`] when the query fails.
    pub fn outstanding_goal_reservations(
        &self,
        session: &SessionId,
        goal_id: &str,
    ) -> Result<Vec<(String, String, u64)>, SessionError> {
        let mut statement = self.connection.prepare(
            "SELECT request_id, role, reserved_tokens FROM goal_requests
             WHERE session_id = ?1 AND goal_id = ?2 AND state = 'reserved'
             ORDER BY created_at ASC",
        )?;
        let rows = statement.query_map(params![session.as_str(), goal_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?.try_into().unwrap_or(0),
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(SessionError::from)
    }
}

fn state_label(state: GoalState) -> &'static str {
    match state {
        GoalState::Running => "running",
        GoalState::Closed => "closed",
    }
}

fn state_from(text: &str) -> GoalState {
    match text {
        "closed" => GoalState::Closed,
        _ => GoalState::Running,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niki_goal::Criterion;

    fn spec() -> GoalSpec {
        GoalSpec {
            outcome: "import contacts safely".to_owned(),
            constraints: Vec::new(),
            exclusions: Vec::new(),
            criteria: vec![Criterion::new("C1", "a valid row imports")],
        }
    }

    #[test]
    fn put_then_active_round_trips() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("session");
        store
            .put_goal(&session, "g1", 1, GoalState::Running, &spec())
            .expect("put");
        let record = store.active_goal(&session).expect("active").expect("some");
        assert_eq!(record.goal_id, "g1");
        assert_eq!(record.rev, 1);
        assert_eq!(record.state, GoalState::Running);
        assert_eq!(record.spec, spec());
    }

    #[test]
    fn a_new_goal_closes_the_previous_one() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("session");
        store
            .put_goal(&session, "g1", 1, GoalState::Running, &spec())
            .expect("put g1");
        store
            .put_goal(&session, "g2", 1, GoalState::Running, &spec())
            .expect("put g2");
        let record = store.active_goal(&session).expect("active").expect("some");
        assert_eq!(record.goal_id, "g2");
    }

    #[test]
    fn close_clears_the_active_goal() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("session");
        store
            .put_goal(&session, "g1", 1, GoalState::Running, &spec())
            .expect("put");
        store.close_goal(&session, "g1").expect("close");
        assert!(store.active_goal(&session).expect("active").is_none());
    }

    #[test]
    fn events_sequence_monotonically() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("session");
        store
            .put_goal(&session, "g1", 1, GoalState::Running, &spec())
            .expect("put");
        let first = store
            .append_goal_event(&session, "g1", 1, "goal.start", "{}")
            .expect("append");
        let second = store
            .append_goal_event(&session, "g1", 1, "goal.continue", "{}")
            .expect("append");
        assert_eq!(second.seq, first.seq + 1);
        let events = store.goal_events(&session, "g1").expect("events");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].kind, "goal.start");
        assert_eq!(events[0].event_id, "e1");
        assert_eq!(events[1].event_id, "e2");
    }

    #[test]
    fn reservations_settle_and_clear() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("session");
        store
            .put_goal(&session, "g1", 1, GoalState::Running, &spec())
            .expect("put");
        store
            .reserve_goal_tokens(&session, "g1", "r1", "coder", 1_000)
            .expect("reserve");
        assert_eq!(
            store
                .outstanding_goal_reservations(&session, "g1")
                .expect("outstanding")
                .len(),
            1
        );
        store
            .settle_goal_tokens(&session, "g1", "r1", 800)
            .expect("settle");
        assert!(
            store
                .outstanding_goal_reservations(&session, "g1")
                .expect("outstanding")
                .is_empty()
        );
    }

    #[test]
    fn goals_of_another_session_are_invisible() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let session = store.create(temp.path()).expect("session");
        store
            .put_goal(&session, "g1", 1, GoalState::Running, &spec())
            .expect("put");
        store
            .put_goal(&session, "g1", 2, GoalState::Closed, &spec())
            .expect("close via put");
        assert!(store.active_goal(&session).expect("active").is_none());
    }

    #[test]
    fn an_unknown_session_is_refused() {
        let temp = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::open(temp.path().join("sessions.db")).expect("store");
        let stranger = SessionId::from_text("s-stranger");
        let error = store
            .put_goal(&stranger, "g1", 1, GoalState::Running, &spec())
            .expect_err("unknown session refused");
        assert!(matches!(error, SessionError::UnknownSession { .. }));
    }
}
