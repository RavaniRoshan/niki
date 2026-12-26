# Page preview

`/preview <url>` reads a local page in a headless browser and reports what a
terminal can show: the title, the final URL, the visible headings, the visible
controls with their accessible names, and the console errors. It is for
checking a route you are developing without leaving the terminal.

```text
/preview http://127.0.0.1:3000/
preview: Sign in — http://127.0.0.1:3000/ · 3 headings, 7 controls, 0 console
errors · capture 1a233d49757-231585 · /preview attach puts this outline in the
draft
```

`/preview attach` writes the outline — URL, headings and control names — into
the draft at the caret. That second action is the only way page content reaches
the model; a capture alone changes no draft.

The same capture is available without the app:

```bash
niki preview http://127.0.0.1:3000/
niki preview http://127.0.0.1:3000/ --json
```

`--json` prints the versioned object: `protocol: 1`, `capture_id`, `title`,
`url`, `viewport`, `captured_at_ms`, `headings`, `controls`, `text`,
`console_errors` and `browser`.

## Screenshots and comparison

`/preview shot <url>` takes a PNG of the whole viewport; add
`--selector <css>` to capture exactly one element's box. The notice reports the
size, byte count and capture id, and the draft stays empty.

```text
/preview shot http://127.0.0.1:3000/ --selector "#checkout"
preview shot: 320x48 · 2,104 bytes · selector "#checkout" · capture ... ·
/preview attach-image adds it to the draft
```

`/preview attach-image` is the explicit action that adds the PNG to the draft as
an image chip. A shot taken before the last edit is marked `stale` when
attached; attaching still works. The notice says the endpoint decides whether it
accepts images — this build has no model-vision metadata and does not pretend to
know.

Take two shots and `/preview compare` reads them:

| State | Meaning |
| --- | --- |
| `identical` | Same dimensions and byte-identical PNGs |
| `differ` | Same dimensions, different bytes; the cause is not identified |
| `unmatched` | Different dimensions (or a file is not a PNG); capture both at one viewport |

The same actions work without the app:

```bash
niki preview http://127.0.0.1:3000/ --screenshot page.png
niki preview http://127.0.0.1:3000/ --screenshot box.png --selector "#box"
niki preview --compare before.png after.png
```

`--screenshot` prints the captured size and the path; `--json` reports
`protocol`, `capture_id`, `url`, `viewport`, `captured_at_ms`, `width`,
`height`, `area`, `bytes`, `path` and `browser` — not the image data. A selector
that matches nothing exits 1 and names the selector; `--selector` without
`--screenshot` is a usage error (exit 2).

## What starts, and when

Nothing starts until the command runs. Opening the app, opening Settings and
running a turn spawn no browser. A capture starts a Chromium-based browser
headless with a temporary profile in the system temp directory:

- It never uses your browser profile, cookies, extensions or saved passwords.
- The browser's own sandbox stays on. On Ubuntu 23.10+ and in most containers,
  Chromium cannot start it and reports "No usable sandbox"; that message is
  shown verbatim. `NIKI_PREVIEW_NO_SANDBOX=1` opts out of the sandbox for CI or
  a disposable container, keeping the temporary profile and cleanup. The
  repository's dedicated Linux sandbox job runs these tests with the sandbox
  enabled.
- The profile and the whole process group are removed when the capture ends,
  including on failure; a capture leaves no browser process behind.
- The page is read once at a fixed 1280×800 viewport. Dynamic fixtures are
  given a short settle after the load event, and the capture says when it was
  taken.

The browser is found in this order: `NIKI_CHROMIUM`, then `chromium`,
`chromium-browser`, `google-chrome`, `google-chrome-stable`, `chrome` or
`chrome-headless-shell` on `PATH`, then Playwright's downloaded Chromium under
`~/.cache/ms-playwright`. `niki preview` does not download one.

## Failures are local

Each failure is one error row that names the cause, and the rest of the app
keeps working:

| Situation | What you see |
| --- | --- |
| No browser found | `no Chromium-based browser found; set NIKI_CHROMIUM to its path`, exit 1 |
| A scheme other than `http`, `https`, `file` | The scheme is refused before a browser starts |
| The port is closed or the page fails to load | The navigation error the browser reported |
| The browser closes its pipe | A protocol error with the capture's failure, not a hang |
| The page is slow | The capture times out; the process group is still removed |
| A selector matches nothing | `selector "#x" matched no element`, exit 1 in the CLI |
| A region is empty or larger than 7680×4320 | The region is refused before capture |

Page text is untrusted data. It is shown as text, bounded, and never treated as
an instruction; only names and routes are copied to the draft.

## WSL, SSH and remote hosts

`localhost` inside the capture is the host running Niki, not the machine with
your browser window. Start the dev server on the same host, forward the port,
or run `niki preview` where the server runs. There is no browser handoff yet:
this inspector reads structure; it does not take screenshots, accept clicks or
open a window.

## Not included yet

A docked graphical browser and click-through hit testing are future work; this
inspector reads a page, takes a PNG and attaches it only when asked, and does
not accept clicks or open a window. Comparison is by size and bytes only: it
does not identify a pixel-level cause, and a dynamic fixture can differ between
two captures of the same route. On a terminal that cannot draw images the chip
stays text and the semantic outline remains the fallback.
