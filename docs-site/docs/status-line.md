# Status line

The footer has two rows: the state line (model, mode, effort, branch, turn state,
directory) and the key hints with token counts. A program you configure can
draw those rows instead, so the footer can carry anything the session can
describe — a ticket number, the time, a CI status.

The built-in rows stay when no program is configured, so nothing changes for a
session that does not ask for this.

## Config

```toml
[status_line]
program = "/home/me/bin/niki-footer"
args = ["--short"]
```

The block lives in the file `--config` names, `$NIKI_HOME/config.toml` by
default. There is no project-level configuration for it: a program is only ever
started from your own file, so a repository you cloned cannot install one.

`args` are passed as separate arguments, never through a shell. A blank or
missing `program` draws the built-in footer.

## What the program sees

The program is started with the session JSON on its standard input, and
`COLUMNS` and `LINES` set to the terminal size. It prints the footer lines on its
standard output.

- One run per distinct state: the turn, the mode, the effort, the write switch,
  the queue, the model, the branch, the directory and the context reading.
- A run still in flight when a newer state arrives is killed, so the footer never
  shows output for a state the session has left.
- A run that takes longer than two seconds is killed and its output ignored.
- Nothing printed, or a non-zero exit, leaves the built-in footer in place.
- Output is drawn as plain text. Escape sequences and control characters are
  removed, so a script cannot move the cursor or set the window title through
  the footer.
- The first line replaces the state line; a second replaces the key hints. Extra
  lines are ignored, because the footer has two rows.
- A dialog covers the footer, so the program's lines are hidden while one is
  open.

## The JSON, schema 1

```json
{
  "schema": 1,
  "session": { "id": "9f2c1a7e4b" },
  "model": { "id": "groq:openai/gpt-oss-120b", "provider": "groq" },
  "workspace": { "cwd": "/home/dev/app", "git_branch": "main" },
  "mode": { "approval": "manual", "writes": "allow writes" },
  "effort": "high",
  "turn": { "state": "idle" },
  "queue": { "length": 0 },
  "context": { "window_size": 200000, "used_percentage": 41 },
  "version": "2.8.0"
}
```

| Field | Meaning |
| --- | --- |
| `schema` | Always `1`. A later schema adds fields; schema 1 fields keep their meaning. |
| `session.id` | The saved session's id. Absent when the session is not stored. |
| `model.id` | The model spec, `provider:model`. |
| `model.provider` | The part before the colon. Absent for a spec without one. |
| `workspace.cwd` | The directory the tools are rooted at. |
| `workspace.git_branch` | The checked-out branch. Absent outside a repository or on a detached head. |
| `mode.approval` | `manual`, `auto` or `yolo`. |
| `mode.writes` | `allow writes` or `read-only`, the `--read-only` switch. |
| `effort` | `low`, `medium` or `high`. Absent when the provider default applies. |
| `turn.state` | `idle`, `working`, `waiting for you`, `cancelled` or `failed`. |
| `queue.length` | Prompts typed while a turn ran and not yet sent. |
| `context.window_size` | The model's context window, when the session knows one. |
| `context.used_percentage` | How much of that window the conversation fills, rounded. |
| `version` | The Niki Agent version. |

A fact the session does not know is left out rather than sent as a null or a
zero, so `context` absent means "no reading yet", not "empty". A script should
read the fields it needs and keep its own default for the rest.

## Example

```sh
#!/bin/sh
# One line: the branch, then the context share.
json=$(cat)
branch=$(printf '%s' "$json" | sed -n 's/.*"git_branch":"\([^"]*\)".*/\1/p')
printf 'on %s' "${branch:-no branch}"
```

With `context.used_percentage` present, the same script can print `on main ·
ctx 41%`. Because the program runs on every state change and never blocks a
frame, it is a reasonable place for one cheap command; it is not a place for a
network call.
