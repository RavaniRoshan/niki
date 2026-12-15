//! A `task` tool that hands one self-contained job to a child agent.
//!
//! The child runs its own turn loop over a registry derived from the session's,
//! without [`TOOL_NAME`] itself, and the parent receives only the answer and a
//! one-line summary. The child shares the parent's [`CancelHandle`], starts
//! with an empty history, and stops after a bounded number of model turns. A
//! child that cannot be built or loses its provider is a [`ToolError`] the
//! model can read.
//!
//! A child reports to hooks under the parent's session id, with an `agent_id`
//! derived from the parent call (`task-<call id>`, or `tasks-<call id>-<n>` for
//! the n-th job of a graph) and that call's id as `parent_tool_use_id`.

#![forbid(unsafe_code)]

mod graph;

pub use graph::{
    GRAPH_TOOL_NAME, GraphTool, MAX_CONCURRENT, MAX_NODES, Node, NodeStatus, parse_nodes, waves,
};

use std::env;
use std::sync::Arc;

use niki_agent::{Agent, CancelHandle, RunOutcome};
use niki_provider::StopKind;
use niki_tools::{CallOrigin, Registry, Tool, ToolContext, ToolError, ToolOutput};
use serde_json::{Value, json};

/// The name the model calls and the name a child never sees.
pub const TOOL_NAME: &str = "task";

/// Model turns a child may take unless the environment overrides it.
pub const DEFAULT_STEP_BUDGET: u32 = 20;

/// Environment variable that overrides [`DEFAULT_STEP_BUDGET`].
pub const STEP_BUDGET_ENV: &str = "NIKI_SUBAGENT_MAX_STEPS";

type ToolSource = Arc<dyn Fn() -> Registry + Send + Sync>;
type ChildFactory = Arc<dyn Fn(Registry, u32) -> Result<Agent, String> + Send + Sync>;

/// The `task` tool: one child agent per call, one prompt, the answer back.
///
/// Cloning is cheap and shares the tool source, the child factory and the
/// cancel handle, which is what lets one call run several children.
#[derive(Clone)]
pub struct SubagentTool {
    tools: ToolSource,
    factory: ChildFactory,
    cancel: CancelHandle,
    step_budget: u32,
}

impl SubagentTool {
    /// Build the tool.
    ///
    /// `tools` builds the child's registry from the session's tools; [`TOOL_NAME`]
    /// is removed from it, so a child cannot delegate again. `factory` builds the
    /// child from that registry and the step budget it may use.
    #[must_use]
    pub fn new<T, F>(tools: T, factory: F) -> Self
    where
        T: Fn() -> Registry + Send + Sync + 'static,
        F: Fn(Registry, u32) -> Result<Agent, String> + Send + Sync + 'static,
    {
        Self {
            tools: Arc::new(tools),
            factory: Arc::new(factory),
            cancel: CancelHandle::new(),
            step_budget: step_budget_from(env::var(STEP_BUDGET_ENV).ok().as_deref()),
        }
    }

    /// Share the session's cancel handle, so Ctrl-C stops the child too.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancelHandle) -> Self {
        self.cancel = cancel;
        self
    }

    /// Replace the model turns a child may take.
    #[must_use]
    pub fn with_step_budget(mut self, steps: u32) -> Self {
        self.step_budget = steps;
        self
    }

    /// The handle a graph scheduler watches while children run.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        self.cancel.clone()
    }

    /// Build a child from the session's tools, dropping every name in `names`.
    ///
    /// The child starts with an empty history and shares the parent's cancel
    /// handle, exactly as a `task` child does.
    ///
    /// # Errors
    ///
    /// Returns the factory's message when the child cannot be built.
    pub fn child_without(&self, names: &[&str]) -> Result<Agent, String> {
        let mut tools = (self.tools)();
        for name in names {
            tools.remove(name);
        }
        (self.factory)(tools, self.step_budget).map(|agent| {
            agent
                .with_history(Vec::new())
                .with_cancel(self.cancel.clone())
        })
    }

    /// Build a child as [`Self::child_without`] does, for the call `call`.
    ///
    /// With a call, the child reports to hooks under the call's session id,
    /// as `agent_id`, and with the call's id as its `parent_tool_use_id`.
    ///
    /// # Errors
    ///
    /// Returns the factory's message when the child cannot be built.
    pub fn child_for(
        &self,
        names: &[&str],
        call: Option<&CallOrigin>,
        agent_id: &str,
    ) -> Result<Agent, String> {
        let mut agent = self.child_without(names)?;
        if let Some(call) = call {
            if let Some(session) = &call.session_id {
                agent = agent.with_session_id(session.clone());
            }
            agent = agent.with_parent(agent_id, call.id.clone());
        }
        Ok(agent)
    }
}

/// The `agent_id` of the child a `task` call starts.
#[must_use]
pub fn task_agent_id(call_id: &str) -> String {
    format!("task-{call_id}")
}

/// The `agent_id` of the `number`-th (1-based) job a `tasks` call starts.
#[must_use]
pub fn graph_agent_id(call_id: &str, number: usize) -> String {
    format!("tasks-{call_id}-{number}")
}

impl Tool for SubagentTool {
    fn name(&self) -> &str {
        TOOL_NAME
    }

    fn description(&self) -> &str {
        "Delegate one self-contained job to a child agent and return its answer; \
         the child's exploration stays out of this conversation."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "description": {
                    "type": "string",
                    "description": "A 3-6 word label for the job."
                },
                "prompt": {
                    "type": "string",
                    "description": "The complete, self-contained instruction for the child; \
                                    it cannot see this conversation."
                }
            },
            "required": ["description", "prompt"],
            "additionalProperties": false
        })
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        if !args.is_object() {
            return Err(ToolError::InvalidArguments(
                "tool arguments must be a JSON object".to_owned(),
            ));
        }
        let description = required(&args, "description")?.trim().to_owned();
        let prompt = required(&args, "prompt")?;

        let agent_id = ctx
            .call
            .as_ref()
            .map(|call| task_agent_id(&call.id))
            .unwrap_or_default();
        let mut agent = self
            .child_for(&[TOOL_NAME], ctx.call.as_ref(), &agent_id)
            .map_err(ToolError::Subagent)?;

        let outcome = agent
            .run(prompt, &mut |_| {})
            .await
            .map_err(|error| ToolError::Subagent(error.to_string()))?;
        Ok(ToolOutput::new(render(
            &description,
            self.step_budget,
            &outcome,
        )))
    }
}

fn required<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    let Some(value) = args.get(key) else {
        return Err(ToolError::InvalidArguments(format!(
            "missing required argument `{key}`"
        )));
    };
    let Some(text) = value.as_str() else {
        return Err(ToolError::InvalidArguments(format!(
            "`{key}` must be a string"
        )));
    };
    if text.trim().is_empty() {
        return Err(ToolError::InvalidArguments(format!(
            "`{key}` must not be empty"
        )));
    }
    Ok(text)
}

fn render(description: &str, step_budget: u32, outcome: &RunOutcome) -> String {
    let mut text = String::new();
    let answer = outcome.text.trim();
    if !answer.is_empty() {
        text.push_str(answer);
        text.push_str("\n\n");
    }
    text.push_str(&format!(
        "subagent: {description} — {} steps, {} tool calls",
        outcome.steps, outcome.tool_calls
    ));
    match outcome.stop.kind() {
        StopKind::Cancelled => {
            text.push_str("; cancelled before it finished");
        }
        StopKind::StepLimit => {
            text.push_str(&format!("; the step budget of {step_budget} ran out"));
        }
        _ => {}
    }
    text
}

fn step_budget_from(raw: Option<&str>) -> u32 {
    raw.and_then(|value| value.trim().parse().ok())
        .filter(|steps| *steps > 0)
        .unwrap_or(DEFAULT_STEP_BUDGET)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_step_budget_reads_a_positive_integer_and_otherwise_defaults() {
        assert_eq!(step_budget_from(None), DEFAULT_STEP_BUDGET);
        assert_eq!(step_budget_from(Some("5")), 5);
        assert_eq!(step_budget_from(Some(" 7 ")), 7);
        assert_eq!(step_budget_from(Some("0")), DEFAULT_STEP_BUDGET);
        assert_eq!(step_budget_from(Some("many")), DEFAULT_STEP_BUDGET);
    }
}
