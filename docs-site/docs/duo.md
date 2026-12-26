---
title: Niki Duo (beta)
---

# Niki Duo (beta)

Niki Duo is the goal-driven work surface in the 2.11 source tree (version
`2.11.0-beta.1`, not yet tagged as a GitHub release): a bounded goal that keeps
itself moving (`/goal`), and an experimental pair of lanes (`/duo`) that puts a
read-only planner beside the coder.

This page describes what the source tree actually does. With `[duo].enabled = true` in
`config.toml`, `/duo <outcome>` starts a second, read-only planner worker
beside the coder; both workers draw from one shared token ledger, the optional
decision router is called for bounded low-risk judgments when
`[duo.decision].enabled = true`, and `/duo pause`, `/duo resume` and
`/duo recap` work on the live pair. With `[duo].enabled = false` (the default),
the same command runs the goal in the coder lane alone and says so in the
warning.

## What is in 2.11.0-beta.1

| Surface | Status in the 2.11.0-beta.1 source tree (unreleased) |
| --- | --- |
| `/goal <outcome>` | Runs in the app: parses criteria, reports `unmet:`, continues on its own, stops after two failed turns, persists in the session store |
| `/duo <outcome>` | Control surface: shows the experimental warning with the token allowance, starts the goal with the planner lane enabled, reports status, and handles `sleep`, `wake`, `pause`, `resume`, `stop`, `solo`, `recap` and `answer` |
| `@planner` / `@coder` | Composer prefix selects the target and keeps a separate draft per target; `Alt+X` or `/duo target coder\|planner` switches the active recipient; a message for a sleeping or unavailable planner stays in the composer with a notice |
| Planner worker | A separate read-only worker runs planner turns when `[duo].enabled = true`: its own history and model, the evidence tool registry, sleep/wake state, typed peer messages and decisions |
| `[duo]` bounds | Enforced by one shared admission ledger for the coder, planner, retries and router calls: every request reserves before it is sent and settles reported usage; missing usage keeps the reservation and is shown as uncertain |
| `[duo.decision]` router | Off by default; when enabled with a validated model, the supervisor routes bounded low-risk judgments (such as deduplicating planner findings) through the validated, cached router inside the shared allowance and falls back on refusal or failure |

`/duo` is enabled per session by typing `/duo <outcome>`; `[duo].enabled` is
`false` by default and does not start anything on its own.

## Goals: `/goal <outcome>`

A goal is an outcome plus a short list of criteria:

```text
/goal make the parser reject duplicate keys
C1: a duplicate key test exists and passes
C2: the error message names the duplicate key
C3: cargo test passes
```

Lines shaped `C1: what must be true` become criteria; the remaining text is the
outcome. Starting a goal sends the first turn immediately.

- The session prompt asks the model to end every turn with one line:
  `unmet: C1, C2` for what is still missing, or `unmet: none` when every
  criterion holds with evidence. A missing or unparseable line counts as every
  criterion unmet.
- Only one valid final `unmet:` marker for the current revision counts. A bare
  marker, unknown or duplicate IDs, a quoted or fenced marker, and a stale
  reply leave the open criteria open; when no valid marker is present, every
  criterion stays open.
- A failed shell check, or a passing check made stale by a later edit in the
  same turn, overrides a self-reported `unmet: none` and keeps the goal open.
  The recap says whether the turn was verified by a fresh check, failed or
  stale, or only the model's report.
- While criteria are unmet, the session starts the next turn itself from a
  fresh continuation prompt. The finite brakes stop at two consecutive failed
  turns, one retry after an incomplete turn, two consecutive turns with no
  progress, or twelve turns overall. A cancel stops the goal for good.
- `/goal` alone lists the criteria, marks each `unmet` or `reported met`, and
  names the evidence state of the last turn.
- `/goal stop` closes the active goal; its record stays on disk.
- The goal and its event log are stored in the session SQLite database beside
  the transcript, so a restart can read the active goal back. Each goal gets
  its own id and revision history, and a running row recovered after a crash
  waits for a person instead of restarting paid work.
- A goal turn writes a token reservation before its request is dispatched; a
  failed reservation write blocks dispatch and is shown as a notice.

Without criteria the command explains the finish-line syntax and does not start
a goal.

## The Duo terminal

`/duo <outcome>` takes the same criteria syntax as `/goal`. It shows an
experimental warning first, then starts the goal with the planner lane enabled.
With `[duo].enabled = true` the warning names the live planner and both workers
start:

```text
Duo is experimental. Two lanes can use substantially more tokens: the planner
reads project context in parallel with the coder, under the same providers.
This run has a 100000-token allowance, including up to 25000 for planning.
Online research is off. Billing can differ from these estimates.
```

With `[duo].enabled = false` the warning adds that the live planner worker is
off in this session and the goal runs in the coder lane alone.

The two numbers come from `[duo].max_total_tokens` and
`[duo].max_planner_tokens`, and `[duo].verification_reserve` keeps capacity for
final checks and the joint report. The shared ledger enforces them at every
request: the coder and planner reserve estimated input plus maximum output
before sending, settle reported usage afterwards, stop dispatching when the
allowance or the planner share is exhausted, and keep the verification reserve
reachable only by a verification role. A request whose provider reports no
usage keeps its full reservation as conservative spend, and `/duo recap` shows
the uncertainty.

| Command | Effect |
| --- | --- |
| `/duo` | Shows real lane state (unavailable with no goal, asleep with its reason, working, idle or failed) and the active goal with its unmet count |
| `/duo <outcome>` | Warns, then starts the goal with the planner lane enabled; starts the live planner when `[duo].enabled = true` |
| `/duo sleep` | Puts the planner to sleep until an explicit `/duo wake`; stops a planner turn in flight and drops queued planner prompts |
| `/duo wake` | Wakes the planner; reattaches or restarts the planner worker and sends a fresh planning prompt when a goal is active |
| `/duo pause`, `/duo resume` | With the live worker, pause stops new planner work and keeps queued work dropped until resume; resume wakes the planner and sends a fresh planning prompt |
| `/duo stop`, `/duo solo` | Stops the planner and closes the goal |
| `/duo recap` | A local, model-free summary of the goal, decisions and their sources, last check and evidence, actual spend with uncertainty, and unfinished planner state |
| `/duo answer <id>` | Records your answer to a decision so a later peer proposal cannot replace your choice |

### Composer targets

A leading `@planner` or `@coder` selects the target lane. The token is parsed
only at the start of the message; the same text later in the message, or an
email address, stays ordinary text.

- `@coder <text>` strips the token and sends the message to the coder lane.
- `@planner <text>` strips the token and routes it to the live planner worker.
  When the planner is asleep or unavailable, the composer answers with a notice
  and keeps the unsent text; it never sends the note to the coder lane.
- `Alt+X` (the `target` action) or `/duo target coder|planner` switches the
  active recipient without losing either draft. The composer rule ends with the
  active `@coder` or `@planner` marker at every width.
- Each target keeps its own draft and cursor across switches and resizes.

While a turn is running, `Alt+Enter` or `Ctrl+Enter` steers the active
recipient. Where the terminal consumes those chords, `/steer <text>` is the
discoverable fallback; `/steer @planner <text>` steers the planner lane when it
is awake.

## Planner role and decisions

The planner role is read-only by construction:

- Its tool registry contains the evidence tools only: `read_file`, `list_dir`,
  `grep` and `glob`.
- Every other tool — `write_file`, `edit_file`, `shell`, `task`, `tasks`,
  `web_fetch`, `web_search`, `request_user_input` and the rest — is refused by
  name at dispatch.
- The role runs in its own mode and cannot be widened by model output or
  session state.

Decisions carry a class and an authorized default:

| Class | On silence |
| --- | --- |
| `routine`, `meaningful`, `architecture` | The reversible default may apply and is recorded with source `auto_default` |
| `authority` | Never executes without a real answer; a notice with the rationale and change window publishes before the first affected commitment |

A decision notice publishes before the step that depends on it, naming the
decision id, title, rationale, default line and change window. An answered
decision never uses the default, and a late peer proposal cannot replace the
person's choice. Decision sources are `user`, `repository_contract` and
`auto_default`.

Peer messages travel as typed, attributed envelopes — `work.propose`, `peer.ask`,
`peer.reply`, `decision.notice` and `evidence.add` — delivered once per event id
and rendered at the recipient's next request boundary as a marked block, never
as a user turn. The planner sleeps after two empty planning turns, wakes once on
fresh relevant evidence, and a manual sleep persists until an explicit wake. A
sleeping lane makes zero model calls by state.

## Decision models: `[duo.decision]`

An optional small model can handle bounded routine judgments, off by default.

```toml
[duo]
enabled = true

[duo.decision]
enabled = true
model = "openai:gpt-5-mini"
allowed_tasks = ["deduplicate", "rank_evidence", "classify_question", "route"]
```

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Whether routine judgments may be routed to the small model |
| `model` | unset | Model reference; required when routing is enabled and validated against the active configuration |
| `allowed_tasks` | all four tasks | Bounded task names routing may handle |
| `max_input_tokens` | `1500` | Largest sanitized input, in estimated tokens |
| `max_output_tokens` | `160` | Largest structured reply, in estimated tokens |
| `timeout_ms` | `1500` | Per-call timeout |
| `max_calls_per_goal` | `12` | Decision requests allowed per goal |
| `max_total_tokens` | `5000` | Tokens reserved inside the shared allowance |

A disabled route needs no model reference and makes zero helper calls. Enabling
it without a model, naming an unknown model, or using an invalid value is
refused when the config is read, with an error naming the field.

The router is stateless and tool-free: it sends only sanitized candidate, label
and evidence ids, validates every structured reply against the request
(rejecting unknown ids, ungrounded evidence, extra instructions, stale revisions
and oversized output), caches by task, input digest, model and policy revision,
charges calls to the initiating role inside its own allowance, and never routes
authorization decisions. On abstention, invalid output, a timeout or two
consecutive failures it disables routing and returns control to the peer. When
enabled, the supervisor calls it for low-risk tasks such as deduplicating two
or more planner findings; the result is advisory, no message is dropped, and no
permission or mode changes. Every routed call is admitted through the shared
Duo budget and settles its usage once.

The `[duo]` table also sets the models and bounds:

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Whether configuration permits starting the live planner worker |
| `coder_model` | `"inherit"` | Model spec for the coder, or `"inherit"` |
| `planner_model` | `"inherit"` | Model spec for the planner, or `"inherit"` |
| `max_total_tokens` | `100000` | Combined token allowance for the run |
| `max_planner_tokens` | `25000` | The planner's share of the combined allowance |
| `verification_reserve` | `10000` | Capacity kept for final checks and the joint report |

## See also

- [Permissions](/permissions) — guarded Auto, the allow-list and the workspace
  boundary.
- [Beta builds](/beta) — installing a release and known gaps.
- [Changelog](/changelog) — what is in 2.11.0-beta.1 and earlier releases.
