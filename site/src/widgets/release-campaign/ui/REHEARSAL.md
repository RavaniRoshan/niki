# Rehearsal: Niki Duo release-campaign still

Gold: `static-card` (kept the cropped product window on a flush plate, one gutter, bleed off two edges, real words on the focal surface, status colors only on status; changed the light storefront and bars for the site's obsidian terminal plate with a full `/duo` goal-loop transcript).

Beats: none — a still. The frame carries one loop: `/duo` opens a goal with two criteria, the turn closes at `unmet: C2`, `/goal` shows the roster with `(reported met)` and `(unmet)`, and the busy row shows the next turn already working on its own.

Captured: wide 500×400 at desktop (1440/1280, grid cell `lg:col-span-5`), compact 358×330 at 390 (and 1024 where the cell is 357 wide), `theme="dark"`, site palette tokens, reduced motion not applicable (no motion). Site spot checks at 1440, 1280, 1024, 768, 640, 390 with no horizontal overflow.

Gate: `rehearsal passed (necessary, not sufficient: references/verify.md and the fresh eye in review.md still stand)` — wide still and `--width 390` compact still, both `film: no-issues-detected; still capture only, motion was not judged`.

Film:
- Wide still, first take → `no-issues-detected` → frame read: window cropped right/bottom, footer clear of the crop, roster status colors read at a glance; kept.
- Compact still, first take → `framing: real words span "done · 6s · 720 out " are cut by the crop` and `framing: real words span .duo-strong "goal g1: make the pa" are cut by the crop` → compact is a second composition: dropped the summary row (wide keeps it) and set compact type to 11px; re-filmed.
- Compact still, second take → gate green → frame read showed a void under the roster above the busy row (`empty pane:` by eye) → restored the two assistant lines (`Added the duplicate-key test.` / `unmet: C2`) into the compact turn, no width overflow; re-filmed, gate green, frame reads full; kept.
- Site integration → cropped stage frames at 390 and 1440 read: 1:1 compact at 390 (font 11px), wide 1:1 at 1440, window logo/title and footer inset clear of the crop.

Review: Fresh-eye subagent could not start in this session (subagent failed before reading files), so this pass was reviewed against `references/review.md` and `references/verify.md` by the builder. Ranked findings on the frames: (1) compact void under roster — fixed as above; (2) wide vs `static-card`: the gold spends most of the frame on one focal object while the first compact take left dead space — fixed; (3) window title centered in the full cropped window sits right of the visible crop's center — left as the kit's chrome does; the title is a quiet label and reads whole. Re-checked: nothing readable is cut by the crop, one gutter (24px wide / 16px compact) top-left, bleed on right and bottom, footer sits 6–8px above the crop line, no words wrapped, no type under 10px at 390 (11px rows, 10px footer, 1:1 scale).

Assumptions: the stage uses the site's existing stageshow kit (`site/src/widgets/stage-showcase/kit`) rather than a second copy; the compact breakpoint is `below: 430` of the cell width; the site's mono stack (`--font-mono`) is used inside the terminal; invisible bottom padding models the window continuing past the crop.

Unresolved: none.

Not checked: motion and loop seam (still by design), hover/focus/keyboard behaviour (static illustration), non-Chromium engines, and an independent second reviewer's pass (subagent unavailable in this environment).
