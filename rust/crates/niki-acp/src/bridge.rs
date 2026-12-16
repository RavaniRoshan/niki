//! The turn loop's events, as `session/update` notifications and stored rows.
//!
//! Nothing here re-implements the loop: the agent runs as it does for the
//! headless and full-screen entry points, and this maps what it reports onto
//! the protocol's session updates. Rows are written with the same roles the
//! full-screen app uses, so either surface can replay the other's transcript.

use std::sync::{Arc, Mutex, PoisonError};

use niki_agent::AgentEvent;
use niki_session::{SessionId, SessionStore};
use serde_json::json;

use crate::protocol;
use crate::rpc::Connection;
use crate::session::SessionHandle;

/// Maps one running turn onto notifications and the session store.
pub(crate) struct Emitter {
    session_id: String,
    store_id: Option<SessionId>,
    store: Option<Arc<Mutex<SessionStore>>>,
    connection: Connection,
    control: Arc<crate::session::Control>,
    text: String,
    warned: bool,
    /// The journal turn number, once the prompt has been journaled.
    journal_turn: u32,
    /// How many tool calls this turn has journaled.
    journal_calls: u32,
    /// Call ids whose start was journaled and whose end has not arrived.
    journal_pending: Vec<String>,
    /// Whether the turn has a journal row; without a store it has none.
    journal_started: bool,
    /// Steps and tool calls reported by an unknown-delivery event this turn.
    delivery_unknown: Option<(u32, usize)>,
}

impl Emitter {
    pub(crate) fn new(
        session: &SessionHandle,
        connection: Connection,
        store: Option<Arc<Mutex<SessionStore>>>,
    ) -> Self {
        Self {
            session_id: session.id.clone(),
            store_id: session.store_id.clone(),
            store,
            connection,
            control: Arc::clone(&session.control),
            text: String::new(),
            warned: false,
            journal_turn: 1,
            journal_calls: 0,
            journal_pending: Vec::new(),
            journal_started: false,
            delivery_unknown: None,
        }
    }

    /// Record the turn's intent before the first event arrives.
    pub(crate) fn begin_journal(&mut self, prompt: &str, images: usize) {
        let payload = json!({
            "prompt": niki_session::bounded_text(prompt),
            "images": images,
        });
        let result = {
            let (Some(store), Some(session)) = (&self.store, &self.store_id) else {
                return;
            };
            let store = store.lock().unwrap_or_else(PoisonError::into_inner);
            let turn = store.next_turn(session).unwrap_or(1);
            let result = store.append_event(
                session,
                turn,
                "turn_start",
                None,
                None,
                &payload.to_string(),
            );
            (turn, result)
        };
        self.journal_turn = result.0;
        match result.1 {
            Ok(_) => self.journal_started = true,
            Err(error) => self.warn_journal(&error.to_string()),
        }
    }

    fn warn_journal(&mut self, message: &str) {
        if !self.warned {
            self.warned = true;
            eprintln!("niki: warning: the turn journal is not being written: {message}");
        }
    }

    fn journal_event(
        &mut self,
        kind: &str,
        call_id: Option<&str>,
        name: Option<&str>,
        payload: serde_json::Value,
    ) {
        if !self.journal_started {
            return;
        }
        let (Some(store), Some(session)) = (&self.store, &self.store_id) else {
            return;
        };
        let result = store
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .append_event(
                session,
                self.journal_turn,
                kind,
                call_id,
                name,
                &payload.to_string(),
            );
        if let Err(error) = result {
            self.warn_journal(&error.to_string());
        }
    }

    pub(crate) fn on_event(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::Text(delta) => {
                self.text.push_str(delta);
                self.notify(protocol::message_chunk("agent_message_chunk", delta, None));
            }
            AgentEvent::ToolStart { name, arguments } => {
                self.flush_text();
                if self.journal_started {
                    self.journal_calls += 1;
                    let call_id = format!("{}.{}", self.journal_turn, self.journal_calls);
                    self.journal_pending.push(call_id.clone());
                    let payload = json!({
                        "arguments": niki_session::bounded_text(arguments),
                    });
                    self.journal_event("tool_start", Some(&call_id), Some(name), payload);
                }
                let call = self.control.begin_call(name, arguments);
                let args = protocol::arguments_value(arguments);
                let presentation = protocol::present(name, &args);
                self.notify(protocol::tool_call_start(
                    &call.id,
                    &presentation,
                    protocol::raw_input(&args),
                ));
                self.persist("tool_call", &format!("{name}\n{arguments}"));
                if protocol::TODO_TOOLS.contains(&name.as_str())
                    && let Some(update) = protocol::plan_update(&args)
                {
                    self.notify(update);
                }
            }
            AgentEvent::ToolEnd {
                name,
                output,
                is_error,
                execution,
            } => {
                if let Some(call_id) = self.journal_pending.pop() {
                    let execution = execution.as_ref().map(|outcome| {
                        json!({
                            "exit_code": outcome.exit_code,
                            "duration_ms": outcome.duration_ms,
                            "stdout_bytes": outcome.stdout_bytes,
                            "stderr_bytes": outcome.stderr_bytes,
                            "stdout_truncated": outcome.stdout_truncated,
                            "stderr_truncated": outcome.stderr_truncated,
                        })
                    });
                    let payload = json!({
                        "output": niki_session::bounded_text(output),
                        "is_error": is_error,
                        "execution": execution,
                    });
                    self.journal_event("tool_end", Some(&call_id), Some(name), payload);
                }
                if let Some(call) = self.control.end_call(name) {
                    let status = if *is_error { "failed" } else { "completed" };
                    // An edit already showed its diff in the start update; the
                    // reference server leaves its completion content empty too.
                    let content = (name != "edit_file").then_some(output.as_str());
                    self.notify(protocol::tool_call_update(&call.id, status, content));
                }
                let role = if *is_error {
                    "tool_error"
                } else {
                    "tool_result"
                };
                self.persist(role, &format!("{name}\n{output}"));
            }
            AgentEvent::Mutation(mutation) => {
                let (Some(store), Some(session), Some(call_id)) =
                    (&self.store, &self.store_id, self.journal_pending.last())
                else {
                    return;
                };
                let path = mutation.path.to_string_lossy();
                let result = store
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .record_edit_fingerprints(
                        session,
                        call_id,
                        &path,
                        mutation.before_sha.as_deref(),
                        mutation.after_sha.as_deref(),
                        mutation.before_text.as_deref(),
                        mutation.restorable,
                    );
                if let Err(error) = result {
                    self.warn_journal(&error.to_string());
                }
            }
            AgentEvent::Notice(text) => {
                // A hook warning or `systemMessage` is for the person, not the
                // transcript: show it, but do not store it.
                self.flush_text();
                let text = niki_exec::redact_secrets(text);
                self.notify(protocol::message_chunk("agent_message_chunk", &text, None));
            }
            AgentEvent::UnknownDelivery {
                steps,
                tool_calls,
                reason,
            } => {
                self.flush_text();
                self.delivery_unknown = Some((*steps, *tool_calls));
                self.journal_event(
                    "delivery_unknown",
                    None,
                    None,
                    json!({
                        "steps": steps,
                        "tool_calls": tool_calls,
                        "reason": reason,
                    }),
                );
                let message = niki_agent::unknown_delivery_message(*tool_calls, reason);
                self.persist("error", &message);
                self.notify(protocol::message_chunk(
                    "agent_message_chunk",
                    &message,
                    None,
                ));
            }
            AgentEvent::Cancelled | AgentEvent::StepLimit { .. } => self.flush_text(),
            AgentEvent::Usage(_) => {}
        }
    }

    /// Close the turn: keep the last assistant text, if any.
    pub(crate) fn finish(&mut self, reason: &str) {
        self.flush_text();
        for call_id in std::mem::take(&mut self.journal_pending) {
            self.journal_event("tool_end", Some(&call_id), None, json!({"cancelled": true}));
        }
        let unknown = self.delivery_unknown.take();
        let steps = unknown.map_or(0, |(steps, _)| steps);
        let tool_calls = unknown.map_or(
            usize::try_from(self.journal_calls).unwrap_or(usize::MAX),
            |(_, calls)| calls,
        );
        let mut payload = json!({
            "reason": reason,
            "steps": steps,
            "tool_calls": tool_calls,
        });
        if unknown.is_some() {
            payload["delivery"] = json!("unknown");
        }
        self.journal_event("turn_end", None, None, payload);
    }

    /// Record a turn that ended in an error.
    pub(crate) fn fail(&mut self, message: &str) {
        self.flush_text();
        let message = niki_exec::redact_secrets(message);
        self.persist("error", &message);
    }

    fn notify(&self, update: serde_json::Value) {
        self.connection.notify(
            "session/update",
            json!({ "sessionId": self.session_id, "update": update }),
        );
    }

    fn flush_text(&mut self) {
        if self.text.trim().is_empty() {
            self.text.clear();
            return;
        }
        let text = std::mem::take(&mut self.text);
        self.persist("assistant", &text);
    }

    fn persist(&mut self, role: &str, content: &str) {
        let (Some(store), Some(session)) = (&self.store, &self.store_id) else {
            return;
        };
        let result = store
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .append(session, role, content);
        if let Err(error) = result
            && !self.warned
        {
            self.warned = true;
            // stderr, never stdout: the protocol owns stdout.
            eprintln!("niki: warning: the session was not saved: {error}");
        }
    }
}
