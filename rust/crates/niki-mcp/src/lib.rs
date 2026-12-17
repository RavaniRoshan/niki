//! MCP servers for the Rust client.
//!
//! A [`Server`] speaks JSON-RPC 2.0 to one configured server: `initialize`,
//! `tools/list`, then `tools/call`. Two transports exist, matching the shape
//! `[mcp_servers.<name>]` accepts:
//!
//! - stdio: the configured command is spawned and messages are line-delimited
//!   JSON on its stdin/stdout.
//! - HTTP: one POST per message. A JSON body is read directly; an SSE body is
//!   parsed for the response with the matching id. A legacy `sse` transport
//!   (a long-lived GET stream) is not implemented and is rejected at config
//!   load, so a server using it fails with a message rather than a hang.
//!
//! Every read is bounded by a timeout and a child that exits is reported as
//! [`McpError::Exited`]; neither can hang the turn (RULES.md 4).
//!
//! [`ToolBridge`] adapts each discovered tool to [`niki_tools::Tool`] under the
//! name `mcp__<server>__<tool>`, so the agent loop dispatches it exactly like a
//! built-in. A server's `readOnlyHint` decides whether the bridge asks the
//! approval policy first: a tool that does not make that claim is gated.

#![forbid(unsafe_code)]

mod error;
mod tool;
mod transport;
mod wire;

pub use error::McpError;
pub use niki_config::McpServer;
pub use tool::{CallResult, McpTool, ToolBridge, tool_name};
pub use transport::Transport;
pub use wire::{DEFAULT_STARTUP_TIMEOUT, DEFAULT_TIMEOUT, PROTOCOL_VERSION, Server};

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, RecvError, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::join_all;

/// Environment variable that overrides the startup budget, in whole seconds.
pub const STARTUP_TIMEOUT_ENV: &str = "NIKI_MCP_STARTUP_TIMEOUT_SECS";

/// Tools discovered across configured MCP servers.
///
/// A clone shares the same store, so a host can hand it to workers while a
/// background load fills it in server by server. [`ToolSet::snapshot`] returns
/// the tools ready at that moment, in configuration order.
#[derive(Clone, Default)]
pub struct ToolSet {
    order: Arc<Vec<String>>,
    by_server: Arc<Mutex<BTreeMap<String, Vec<ToolBridge>>>>,
}

impl ToolSet {
    fn new(servers: &BTreeMap<String, McpServer>) -> Self {
        Self {
            order: Arc::new(servers.keys().cloned().collect()),
            by_server: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// The tools from every server that has finished connecting.
    #[must_use]
    pub fn snapshot(&self) -> Vec<ToolBridge> {
        let by_server = self
            .by_server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.order
            .iter()
            .filter_map(|name| by_server.get(name))
            .flatten()
            .cloned()
            .collect()
    }

    fn store(&self, server: &str, tools: Vec<ToolBridge>) {
        self.by_server
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(server.to_owned(), tools);
    }
}

/// One server's outcome from a background load.
pub struct LoadUpdate {
    /// Server name from `[mcp_servers.<name>]`.
    pub server: String,
    /// Tools the server advertised; empty when it failed.
    pub tools: Vec<ToolBridge>,
    /// Why the server is unusable, when it is.
    pub error: Option<McpError>,
}

impl std::fmt::Debug for LoadUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadUpdate")
            .field("server", &self.server)
            .field("tools", &self.tools.len())
            .field("error", &self.error)
            .finish()
    }
}

/// A load started by [`start_load`], reporting each server as it settles.
///
/// The receiver ends once every configured server has answered or hit its
/// deadline. A slow server costs only its own wait: local tools and other
/// servers are never held behind it.
pub struct Loading {
    tools: ToolSet,
    updates: Receiver<LoadUpdate>,
}

impl Loading {
    /// The shared tool set this load fills in, ready to snapshot at any time.
    #[must_use]
    pub fn tools(&self) -> ToolSet {
        self.tools.clone()
    }

    /// Wait for the next server update, blocking the calling thread.
    ///
    /// Returns an error once every server has settled.
    ///
    /// # Errors
    ///
    /// Returns [`RecvError`] when no server remains to report.
    pub fn recv(&self) -> Result<LoadUpdate, RecvError> {
        self.updates.recv()
    }

    /// Take every update that has arrived without waiting.
    pub fn drain(&self) -> Vec<LoadUpdate> {
        let mut updates = Vec::new();
        while let Ok(update) = self.try_recv() {
            updates.push(update);
        }
        updates
    }

    /// Take one update if one has arrived.
    ///
    /// # Errors
    ///
    /// Returns [`TryRecvError::Empty`] when no server has reported yet, or
    /// [`TryRecvError::Disconnected`] when the load has finished.
    pub fn try_recv(&self) -> Result<LoadUpdate, TryRecvError> {
        self.updates.try_recv()
    }
}

/// Start connecting every configured server on `runtime` and report each as
/// it settles.
///
/// Each server runs on its own task with its own startup budget, so a silent
/// or slow server never delays the host's local work, another server or a
/// cancellation. The returned [`Loading`] receives one [`LoadUpdate`] per
/// configured server in arrival order.
#[must_use]
pub fn start_load(
    servers: &BTreeMap<String, McpServer>,
    startup: Duration,
    runtime: &tokio::runtime::Handle,
) -> Loading {
    let tools = ToolSet::new(servers);
    let (sender, updates) = mpsc::channel();
    for (name, server) in servers {
        let name = name.clone();
        let server = server.clone();
        let sender = sender.clone();
        let tools = tools.clone();
        runtime.spawn(async move {
            let transport = Transport::from(&server.transport);
            let (startup_budget, request) = budgets(&server, startup);
            let update =
                match Server::connect_startup_with(&name, transport, startup_budget, request).await
                {
                    Ok(connected) => {
                        let bridges = Arc::new(connected).bridges();
                        tools.store(&name, bridges.clone());
                        LoadUpdate {
                            server: name,
                            tools: bridges,
                            error: None,
                        }
                    }
                    Err(error) => LoadUpdate {
                        server: name,
                        tools: Vec::new(),
                        error: Some(error),
                    },
                };
            let _ = sender.send(update);
        });
    }
    Loading { tools, updates }
}

/// Connect every configured server and return the tools it advertised.
///
/// Servers are connected concurrently, so one that never answers its handshake
/// costs its startup budget and no more; the others are not held behind it. A
/// server that fails to connect or list its tools does not hide its siblings:
/// its error is returned beside the tools that loaded, in configuration order.
pub async fn load(servers: &BTreeMap<String, McpServer>) -> (Vec<ToolBridge>, Vec<McpError>) {
    load_with(servers, startup_timeout()).await
}

/// [`load`] with an explicit startup budget, for a host or a test.
///
/// A server that configures `timeout` uses it for both its handshake and every
/// later request, replacing the startup budget passed here; a server without
/// one keeps `startup` for the handshake and [`DEFAULT_TIMEOUT`] per request.
pub async fn load_with(
    servers: &BTreeMap<String, McpServer>,
    startup: Duration,
) -> (Vec<ToolBridge>, Vec<McpError>) {
    let connecting = servers.iter().map(|(name, server)| {
        let name = name.clone();
        let transport = Transport::from(&server.transport);
        let (startup, request) = budgets(server, startup);
        async move { Server::connect_startup_with(&name, transport, startup, request).await }
    });
    let mut tools = Vec::new();
    let mut errors = Vec::new();
    for result in join_all(connecting).await {
        match result {
            Ok(server) => tools.extend(Arc::new(server).bridges()),
            Err(error) => errors.push(error),
        }
    }
    (tools, errors)
}

/// The handshake and per-request budgets for one server.
///
/// A configured `timeout` replaces both. Without one the handshake keeps the
/// global startup budget — `NIKI_MCP_STARTUP_TIMEOUT_SECS` or
/// [`DEFAULT_STARTUP_TIMEOUT`] — and each request keeps [`DEFAULT_TIMEOUT`].
fn budgets(server: &McpServer, startup: Duration) -> (Duration, Duration) {
    server
        .timeout
        .map_or((startup, DEFAULT_TIMEOUT), |timeout| (timeout, timeout))
}

/// The startup budget the environment asks for, or the default.
///
/// A value that is not a positive whole number of seconds is ignored rather
/// than making every server fail immediately.
#[must_use]
pub fn startup_timeout() -> Duration {
    startup_timeout_from(std::env::var(STARTUP_TIMEOUT_ENV).ok().as_deref())
}

fn startup_timeout_from(raw: Option<&str>) -> Duration {
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map_or(DEFAULT_STARTUP_TIMEOUT, Duration::from_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(timeout: Option<Duration>) -> McpServer {
        McpServer {
            transport: niki_config::McpTransport::Http {
                url: "https://example.com/mcp".to_owned(),
                headers: BTreeMap::new(),
            },
            timeout,
        }
    }

    #[test]
    fn the_startup_budget_is_ten_seconds_unless_the_environment_names_another() {
        assert_eq!(startup_timeout_from(None), Duration::from_secs(10));
        assert_eq!(startup_timeout_from(Some("")), Duration::from_secs(10));
        assert_eq!(startup_timeout_from(Some("soon")), Duration::from_secs(10));
        assert_eq!(startup_timeout_from(Some("0")), Duration::from_secs(10));
        assert_eq!(startup_timeout_from(Some(" 3 ")), Duration::from_secs(3));
    }

    #[test]
    fn a_per_server_timeout_replaces_both_budgets() {
        assert_eq!(
            budgets(
                &server(Some(Duration::from_secs(3))),
                Duration::from_secs(10)
            ),
            (Duration::from_secs(3), Duration::from_secs(3))
        );
    }

    #[test]
    fn without_a_per_server_timeout_the_environment_and_request_defaults_apply() {
        let from_env = startup_timeout_from(Some("7"));
        assert_eq!(
            budgets(&server(None), from_env),
            (Duration::from_secs(7), DEFAULT_TIMEOUT)
        );
        assert_eq!(
            budgets(&server(None), startup_timeout_from(None)).0,
            DEFAULT_STARTUP_TIMEOUT
        );
    }
}
