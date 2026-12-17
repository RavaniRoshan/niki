import React, { useEffect, useState } from 'react';
import { GridBand, prefersReducedMotion } from '../../../shared';
import { Collapse, Stage, Window, type Act } from '../kit';
import '../stage-showcase.css';

/**
 * A moving product shot: one turn taken in the real interface, from the typed
 * prompt to the closing line.
 *
 * Beats: the prompt is typed, the turn starts, a read lands, the edit waits on
 * the approval card, the card is answered, the shell call runs, and the turn
 * closes with one line. The loop resets with no seam, because the last beat
 * clears what the first beat needs clear.
 */

type RowKind = 'user' | 'say' | 'tool' | 'ok' | 'summary';

const PHASE_GLYPHS = ['·', '✢', '✳', '✶', '✻', '✽', '✻', '✶', '✳', '✢'];

type Row = {
  id: number;
  kind: RowKind;
  /** The tool name or the left column; empty for prose rows. */
  lead?: string;
  text: string;
  /** A tool row's trailing state. */
  status?: 'run' | 'done';
};

type S = {
  typed: string;
  rows: Row[];
  /** The approval card the turn is waiting on. */
  card: { show: boolean; command: string; line: string };
  /** The composer's placeholder is replaced once the first prompt is sent. */
  started: boolean;
  /** The busy row reads from here once a turn is open. */
  busy: boolean;
  /** The short live phrase beside the phased star. */
  activity: string;
  /** Which option the cursor last pressed, so the card can flash it. */
  press: 'once' | 'session' | 'refuse' | null;
  elapsed: string;
  tokens: string;
};

const FIRST_PROMPT = 'make the active nav link underline, then run the header tests';

const PROMPT_ROW: Row = {
  id: 1,
  kind: 'user',
  text: FIRST_PROMPT,
};

const READ_ROW: Row = {
  id: 2,
  kind: 'tool',
  lead: 'read_file',
  text: 'src/components/header.tsx',
  status: 'run',
};

const READ_DONE: Row = {
  ...READ_ROW,
  kind: 'ok',
  text: 'import { navItems } from "./nav-items"',
  status: 'done',
};

const SAY_ROW: Row = {
  id: 6,
  kind: 'say',
  text: 'The nav is built from navItems; the active item carries no class of its own.',
};

const EDIT_ROW: Row = {
  id: 3,
  kind: 'tool',
  lead: 'edit_file',
  text: 'src/components/header.tsx',
  status: 'run',
};

const EDIT_DONE: Row = {
  ...EDIT_ROW,
  kind: 'ok',
  text: '1 replacement in src/components/header.tsx',
  status: 'done',
};

const SHELL_ROW: Row = {
  id: 4,
  kind: 'tool',
  lead: 'shell',
  text: 'npm test -- header',
  status: 'run',
};

const SHELL_DONE: Row = {
  ...SHELL_ROW,
  kind: 'ok',
  text: '3 passed in 1.8s',
  status: 'done',
};

const SUMMARY: Row = {
  id: 5,
  kind: 'summary',
  text: 'done · 4s · 1.2k out · 1 file changed · 3 tool calls',
};

const initial: S = {
  typed: '',
  rows: [],
  card: { show: false, command: '', line: '' },
  started: false,
  busy: false,
  activity: 'Thinking',
  press: null,
  elapsed: '0s',
  tokens: '0',
};

/** The still frame: the card waiting, everything before it already landed. */
const POSTER: S = {
  typed: '',
  rows: [PROMPT_ROW, READ_DONE, SAY_ROW, EDIT_ROW],
  card: {
    show: true,
    command: 'edit_file src/components/header.tsx',
    line: 'outside the workspace root, so the policy asks first',
  },
  started: true,
  busy: false,
  activity: 'Thinking',
  press: null,
  elapsed: '3s',
  tokens: '860',
};

async function script(a: Act<S>) {
  await a.wait(500);

  // 1. Type the prompt
  await a.move('composer');
  await a.wait(220);
  await a.click();
  await a.type('typed', FIRST_PROMPT, { interval: 16 });
  await a.wait(360);

  // 2. Send it: the prompt becomes a row, the turn opens
  await a.key('enter');
  await a.set({
    typed: '',
    started: true,
    busy: true,
    activity: 'Thinking',
    rows: [PROMPT_ROW],
    elapsed: '1s',
    tokens: '120',
  });
  await a.wait(520);

  // 3. A read lands
  await a.set({
    rows: [PROMPT_ROW, READ_ROW],
    activity: 'Reading header.tsx',
    elapsed: '1s',
    tokens: '240',
  });
  await a.wait(520);
  await a.set({
    rows: [PROMPT_ROW, READ_DONE, SAY_ROW],
    activity: 'Writing response',
    elapsed: '2s',
    tokens: '310',
  });
  await a.wait(700);

  // 4. The edit asks first: the busy row yields to the approval card
  await a.set({
    rows: [PROMPT_ROW, READ_DONE, SAY_ROW, EDIT_ROW],
    busy: false,
    elapsed: '3s',
    tokens: '860',
    card: {
      show: true,
      command: 'edit_file src/components/header.tsx',
      line: 'outside the workspace root, so the policy asks first',
    },
  });
  await a.wait(1100);

  // 5. Answer it
  await a.move('allow-once');
  await a.wait(260);
  await a.click();
  await a.set({ press: 'once', card: { ...initial.card } });
  await a.wait(240);
  await a.set({
    press: null,
    busy: true,
    activity: 'Editing header.tsx',
    rows: [PROMPT_ROW, READ_DONE, SAY_ROW, EDIT_DONE],
    elapsed: '3s',
    tokens: '940',
  });
  await a.wait(420);

  // 6. The tests run
  await a.set({
    rows: [PROMPT_ROW, READ_DONE, SAY_ROW, EDIT_DONE, SHELL_ROW],
    activity: 'Running tests',
    elapsed: '4s',
    tokens: '1.1k',
  });
  await a.wait(700);
  await a.set({
    rows: [PROMPT_ROW, READ_DONE, SAY_ROW, EDIT_DONE, SHELL_DONE],
    activity: 'Writing response',
    elapsed: '4s',
    tokens: '1.2k',
  });
  await a.wait(420);

  // 7. The turn closes in one line
  await a.set({
    rows: [PROMPT_ROW, READ_DONE, SAY_ROW, EDIT_DONE, SHELL_DONE, SUMMARY],
    busy: false,
  });
  await a.move('rest');
  await a.wait(2600);

  // 8. Reset with nothing on screen to explain it
  await a.snap(initial);
  await a.wait(320);
}

function glyph(row: Row) {
  if (row.kind === 'user') return '›';
  if (row.kind === 'say') return ' ';
  if (row.kind === 'ok') return '✓';
  if (row.kind === 'summary') return ' ';
  return '⚙';
}

function BusyRow({ activity, elapsed }: { activity: string; elapsed: string }) {
  const [frame, setFrame] = useState(0);
  const reduced = prefersReducedMotion();

  useEffect(() => {
    if (reduced) return;
    const timer = window.setInterval(() => {
      setFrame((prev) => (prev + 1) % PHASE_GLYPHS.length);
    }, 100);
    return () => window.clearInterval(timer);
  }, [reduced]);

  return (
    <div className="ss-niki-busy">
      <span className="ss-niki-busy__glyph" aria-hidden="true">
        {reduced ? '✻' : PHASE_GLYPHS[frame]}
      </span>
      <span>{activity}</span>
      <span className="ss-niki-busy__meta">({elapsed} · esc to interrupt)</span>
    </div>
  );
}

function RowLine({ row }: { row: Row }) {
  if (row.kind === 'summary') {
    return <div className="ss-niki-row ss-niki-row--summary">{row.text}</div>;
  }
  if (row.kind === 'say') {
    return <div className="ss-niki-row ss-niki-row--say">{row.text}</div>;
  }
  return (
    <div className="ss-niki-row" data-kind={row.kind}>
      <span className="ss-niki-row__glyph" aria-hidden="true">
        {glyph(row)}
      </span>
      {row.lead ? (
        <span className="ss-niki-row__lead">{row.lead}</span>
      ) : (
        <span className="ss-niki-row__glyph ss-niki-row__glyph--pad" aria-hidden="true" />
      )}
      <span className="ss-niki-row__text">{row.text}</span>
    </div>
  );
}

export function StageLoopSection() {
  return (
    <GridBand
      id="stage-loop"
      ariaLabel="One turn, start to finish"
      dataTestId="stage-loop"
      innerClassName="bg-background"
    >
      <div className="px-4 sm:px-6 lg:px-8 py-14 sm:py-16 lg:py-20">
        <header className="max-w-[1040px]">
          <div className="font-tech text-[11.5px] font-medium tracking-[0.08em] uppercase text-chart-1 dark:text-chart-2">
            ◇ One turn, start to finish
          </div>
          <h2 className="mt-4 font-display text-[28px] sm:text-[34px] lg:text-[40px] leading-[1.08] text-foreground max-w-[720px]">
            Read, ask, change, prove.
          </h2>
          <p className="mt-4 max-w-[512px] text-[14.5px] sm:text-[15.5px] leading-[1.6] text-muted-foreground">
            A prompt goes in. The agent reads before it writes, stops at the approval card when a
            write leaves the workspace, then runs the tests it just made fail. The turn closes with
            one line you can read without scrolling.
          </p>
        </header>

        <figure className="mt-10 sm:mt-12">
          <Stage
            width={880}
            height={530}
            compact={{ below: 680, width: 392, height: 500 }}
            initial={initial}
            poster={POSTER}
            script={script}
            theme="dark"
            accent="#9ec8f8"
            cursor={{ at: { wide: { x: 690, y: 300 }, compact: { x: 300, y: 300 } } }}
            tokens={{
              '--ss-term-bg': '#0b0e15',
              '--ss-font': 'inherit',
              '--ss-mono': 'var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace)',
              '--ss-radius-window': '3px',
              '--ss-radius-md': '3px',
              '--ss-radius-sm': '2px',
            }}
            className="ss-niki-stage"
          >
            {(s, _rect, layout) => {
              const title = s.card.show
                ? '● app — needs you'
                : s.busy
                  ? 'app — working'
                  : 'app — idle';
              const turnState = s.card.show
                ? ' · waiting for you'
                : s.busy
                  ? ''
                  : ' · idle';
              const stateLine =
                layout === 'compact'
                  ? 'groq:openai/gpt-oss-120b · manual · effort high'
                  : `groq:openai/gpt-oss-120b · manual · effort high · main${turnState} · ~/projects/app`;
              const hints =
                layout === 'compact'
                  ? '/ commands · f1 keys'
                  : '/ commands · f1 keys · f5 workspace · ctrl+t transcript · ctrl+d quit';
              return (
              <Window chrome="terminal" title={title} className="ss-niki-win">
                <div className="ss-niki" data-layout={layout}>
                  <div className="ss-niki__body">
                    <div className="ss-niki__welcome" data-on={!s.started}>
                      <span className="ss-niki__welcome-title">niki</span>
                      <span className="ss-niki__welcome-meta">
                        {layout === 'compact'
                          ? 'groq:openai/gpt-oss-120b · manual'
                          : 'groq:openai/gpt-oss-120b · manual · effort high'}
                      </span>
                    </div>

                    <div className="ss-niki__rows">
                      {s.rows.map((row) => (
                        <Collapse key={row.id} open reveal="clip">
                          <RowLine row={row} />
                        </Collapse>
                      ))}
                    </div>

                    <Collapse open={s.card.show} reveal="clip" solid>
                      <div className="ss-niki-card">
                        <div className="ss-niki-card__title">Approve a write</div>
                        <div className="ss-niki-card__cmd">{s.card.command}</div>
                        <div className="ss-niki-card__why">{s.card.line}</div>
                        <div className="ss-niki-card__opts">
                          <div
                            className="ss-niki-card__opt is-focus"
                            data-press={s.press === 'once'}
                            data-target="allow-once"
                            data-cursor="hand"
                          >
                            Allow this once
                          </div>
                          <div
                            className="ss-niki-card__opt"
                            data-press={s.press === 'session'}
                            data-target="allow-session"
                            data-cursor="hand"
                          >
                            Allow for this session
                          </div>
                          <div
                            className="ss-niki-card__opt"
                            data-press={s.press === 'refuse'}
                            data-target="refuse"
                            data-cursor="hand"
                          >
                            Refuse it
                          </div>
                        </div>
                        <div className="ss-niki-card__keys">
                          y/a allow once · s allow session · d/n/esc refuse
                        </div>
                      </div>
                    </Collapse>

                    <Collapse open={s.busy} reveal="clip">
                      <BusyRow activity={s.activity} elapsed={s.elapsed} />
                    </Collapse>
                  </div>

                  <div className="ss-niki__composer" data-target="composer" data-cursor="ibeam">
                    <span className="ss-niki__caret" aria-hidden="true">
                      ›
                    </span>
                    {s.typed ? (
                      <span className="ss-niki__typed">
                        {s.typed}
                        <span className="ss-niki__block" aria-hidden="true" />
                      </span>
                    ) : (
                      <span className="ss-niki__hint">Ask Niki to do anything</span>
                    )}
                  </div>

                  <div className="ss-niki__footer">
                    <div className="ss-niki__footer-row">
                      <span>{stateLine}</span>
                    </div>
                    <div className="ss-niki__footer-row">
                      <span>{hints}</span>
                      <span className="ss-niki__footer-right">ctx 12% · 1,200 tok</span>
                    </div>
                  </div>

                  <span
                    data-target="rest"
                    aria-hidden="true"
                    style={{ position: 'absolute', left: '62%', top: '78%' }}
                  />
                </div>
              </Window>
              );
            }}
          </Stage>

          <figcaption className="mt-5 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <p className="text-[13px] leading-[1.55] text-muted-foreground max-w-[560px]">
              The card, the busy row and the closing line are the strings the client prints,
              scripted so one loop carries the whole turn. No keys are hidden: every answer on that
              card is one keystroke.
            </p>
            <ul className="flex flex-wrap gap-x-4 gap-y-1.5 font-tech text-[11px] uppercase tracking-[0.06em] text-muted-foreground">
              <li>read before write</li>
              <li aria-hidden="true">·</li>
              <li>approval names the target</li>
              <li aria-hidden="true">·</li>
              <li>one line closes the turn</li>
            </ul>
          </figcaption>
        </figure>
      </div>
    </GridBand>
  );
}
