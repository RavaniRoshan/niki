import React from 'react';
import { GridBand, TerminalTitleBar } from '../../../shared';

/**
 * Faux product shot: the terminal at the moment an approval is waiting.
 *
 * Every string in the window is a format the real TUI prints — the state line,
 * the accounting line, the key hints, the one-line turn summary, the tool rows,
 * and the approval card's exact wording from `niki-tui-modals`. The window is
 * cropped, not animated: one still, no state, nothing to hydrate.
 */

const INK = {
  window: '#0d1018',
  bar: '#0c0e14',
  edge: '#2a314a',
  body: '#eef4fa',
  muted: '#9eb0c7',
  accent: '#9ec8f8',
} as const;

type RowTone = 'user' | 'assistant' | 'tool' | 'ok' | 'summary';

const TRANSCRIPT: { tone: RowTone; text: string; wideOnly?: boolean }[] = [
  { tone: 'user', text: 'add the upload flow to the header', wideOnly: true },
  {
    tone: 'assistant',
    wideOnly: true,
    text: 'The header only renders a link. I read it, found the upload widget, and added a button that opens the picker.',
  },
  { tone: 'tool', text: 'read_file {"path":"src/components/header.tsx"}', wideOnly: true },
  { tone: 'ok', text: "read_file import { Upload } from './upload';", wideOnly: true },
  {
    tone: 'tool',
    text: 'edit_file {"path":"src/components/header.tsx","old":"<a href=\\"/upload\\">Upload</a>","new":"<UploadButton />"}',
    wideOnly: true,
  },
  { tone: 'ok', text: 'edit_file edited src/components/header.tsx: 1 replacement', wideOnly: true },
  { tone: 'summary', text: 'done · 6s · 1.4k out · 1 file changed · 3 tool calls' },
  { tone: 'user', text: 'run the header tests' },
  { tone: 'tool', text: 'shell {"command":"npm test -- header"}' },
];

const GLYPH: Record<RowTone, string> = {
  user: '›',
  assistant: '⏺',
  tool: '⚙',
  ok: '✓',
  summary: '',
};

function Row({ tone, text, wideOnly }: { tone: RowTone; text: string; wideOnly?: boolean }) {
  // The narrow screen keeps the closing summary, the new request and the
  // pending call; the steps that produced the change are the crop.
  const layout = wideOnly ? 'hidden sm:flex gap-2.5' : 'flex gap-2.5';
  if (tone === 'summary') {
    return <div style={{ color: INK.muted }}>{text}</div>;
  }
  const glyphColor = tone === 'user' || tone === 'ok' ? INK.accent : INK.muted;
  const textColor = tone === 'tool' ? INK.muted : INK.body;
  return (
    <div className={layout}>
      <span aria-hidden="true" className="shrink-0 w-3.5" style={{ color: glyphColor }}>
        {GLYPH[tone]}
      </span>
      <span className="min-w-0 break-words" style={{ color: textColor }}>
        {text}
      </span>
    </div>
  );
}

function ApprovalCard() {
  return (
    <div
      className="relative w-[min(520px,94%)] rounded-[2px] border px-4 pt-4 pb-3.5 shadow-[0_18px_46px_rgba(0,0,0,0.7)]"
      style={{ borderColor: INK.accent, backgroundColor: INK.window }}
    >
      <span
        className="absolute -top-[9px] left-3 px-1.5 text-[11px] leading-[16px]"
        style={{ backgroundColor: INK.window, color: INK.accent }}
      >
        Approve a command
      </span>
      <div className="text-[13px] leading-[1.6]" style={{ color: INK.accent }}>
        npm test -- header
      </div>
      <div className="mt-2.5 text-[12.5px] leading-[1.5]" style={{ color: INK.muted }}>
        the policy in manual mode needs your answer before it runs
      </div>
      <div className="mt-2.5 space-y-0.5 text-[13px] leading-[1.6]">
        <div style={{ color: INK.accent }}>&gt; Allow this once</div>
        <div style={{ color: INK.body }}>&nbsp;&nbsp;&nbsp;Allow for this session</div>
        <div style={{ color: INK.body }}>&nbsp;&nbsp;&nbsp;Refuse it</div>
      </div>
      <div className="mt-2.5 text-[11.5px] leading-[1.5]" style={{ color: INK.muted }}>
        y/a allow once | s allow session | d/n/escape refuse
      </div>
    </div>
  );
}

export function FeatureShowcaseSection() {
  return (
    <GridBand
      id="showcase"
      ariaLabel="The terminal at an approval"
      dataTestId="feature-showcase"
      innerClassName="bg-background"
    >
      <div className="px-4 sm:px-6 lg:px-8 py-14 sm:py-16 lg:py-20">
        <header className="max-w-[1040px]">
          <div className="font-tech text-[11.5px] font-medium tracking-[0.08em] uppercase text-chart-1 dark:text-chart-2">
            ◇ In the terminal, unedited
          </div>
          <h2 className="mt-4 font-display text-[28px] sm:text-[34px] lg:text-[40px] leading-[1.08] text-foreground max-w-[720px]">
            Nothing changes until you say yes.
          </h2>
          <p className="mt-4 max-w-[512px] text-[14.5px] sm:text-[15.5px] leading-[1.6] text-muted-foreground">
            The agent reads, edits, and runs — but a command the policy does not permit waits on a
            card that names exactly what would run. Every turn then closes with one line you can
            read at a glance.
          </p>
        </header>

        <figure className="mt-10 sm:mt-12">
          <div
            className="relative overflow-hidden rounded-[2px] border border-grid-strong bg-[#06070a]"
            data-testid="showcase-stage"
          >
            <div
              className="relative ml-2 sm:ml-4 lg:ml-6 -mr-[9%] mt-6 sm:mt-8 flex flex-col rounded-tl-[2px] border-t border-l shadow-[-14px_22px_54px_rgba(0,0,0,0.78)]"
              style={{ borderColor: INK.edge, backgroundColor: INK.window }}
            >
              <div className="bg-[#0c0e14] pr-[9%]">
                <TerminalTitleBar
                  title="niki · ~/projects/app"
                  rightLabel="manual · groq:openai/gpt-oss-120b"
                  borderColor={INK.edge}
                  bgColor={INK.bar}
                  textColor={INK.muted}
                />
              </div>

              {/* Body: the transcript, then the approval card the turn is
                  waiting on. Nothing is cropped, so nothing is hidden. */}
              <div className="px-4 sm:px-7 pt-4 pb-6">
                <div
                  aria-hidden="true"
                  className="space-y-2.5 font-tech text-[12px] sm:text-[13.5px] leading-[1.55] select-none"
                >
                  {TRANSCRIPT.map((row) => (
                    <Row key={row.text} tone={row.tone} text={row.text} wideOnly={row.wideOnly} />
                  ))}
                </div>
                <div className="mt-5 flex justify-center">
                  <ApprovalCard />
                </div>
              </div>

              <div className="font-tech text-[11.5px] sm:text-[13px] select-none">
                <div className="px-4 sm:px-7" style={{ borderTop: `1px solid ${INK.edge}` }}>
                  <div className="py-1.5 flex gap-2.5">
                    <span style={{ color: INK.accent }}>›</span>
                    <span style={{ color: INK.muted }}>Ask Niki to do anything</span>
                  </div>
                </div>
                <div
                  className="pr-[9%] px-4 sm:px-7 py-2 space-y-1"
                  style={{ borderTop: `1px solid ${INK.edge}`, color: INK.muted }}
                >
                  <div className="truncate">
                    <span className="hidden sm:inline">groq:openai/gpt-oss-120b · </span>
                    manual · effort high ·<span className="hidden sm:inline"> niki-agent ·</span>{' '}
                    waiting for you · ~/projects/app
                  </div>
                  <div className="flex items-baseline justify-between gap-4">
                    <span className="truncate">
                      / commands · f1 keys · f5 workspace · ctrl+t transcript · ctrl+d quit
                    </span>
                    <span className="shrink-0 tabular-nums">ctx 12% · 1,400 tok</span>
                  </div>
                </div>
              </div>
            </div>
          </div>

          <figcaption className="mt-5 flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <p className="text-[13px] leading-[1.55] text-muted-foreground max-w-[560px]">
              A still of the real interface: the approval card is the policy doing its job, and the
              line above it is how the previous turn reported itself.
            </p>
            <ul className="flex flex-wrap gap-x-4 gap-y-1.5 font-tech text-[11px] uppercase tracking-[0.06em] text-muted-foreground">
              <li>approval before it runs</li>
              <li aria-hidden="true">·</li>
              <li>one-line turn summary</li>
              <li aria-hidden="true">·</li>
              <li>footer you can script</li>
            </ul>
          </figcaption>
        </figure>
      </div>
    </GridBand>
  );
}
