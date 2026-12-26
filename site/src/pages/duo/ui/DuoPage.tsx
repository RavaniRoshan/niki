import React from 'react';
import {
  ArrowUpRight,
  BookOpen,
  Braces,
  Check,
  Download,
  Eye,
  Gauge,
  MessageSquare,
  ShieldCheck,
  Terminal,
} from 'lucide-react';
import {
  BTN,
  CopyButton,
  SectionEyebrow,
} from '../../../shared';
import { PUBLISHED_VERSION, VERSION } from '../../../shared/version';
import { ReleaseCampaignStage } from '../../../widgets/release-campaign/ui/ReleaseCampaignStage';
import { PageShell } from '../../../widgets/page-shell';

const DOCS_URL = 'https://niki-docs.vercel.app';
const GITHUB_URL = 'https://github.com/RavaniRoshan/niki';
const RELEASE_NOTES_URL = '/changelog#v2-11-0-beta-1';

const BUILD_SOURCE = `git clone ${GITHUB_URL}.git && cd niki/rust && cargo build --release -p niki --bin niki`;

const HERO_FACTS = [
  {
    label: 'Start',
    value: '/duo <outcome>',
    note: 'Names its token allowance before the first turn.',
  },
  {
    label: 'Planner',
    value: 'Read-only',
    note: 'Four evidence tools; sleeps when idle.',
  },
  {
    label: 'Allowance',
    value: '100,000 tok',
    note: '25,000 planning share · defaults.',
  },
  {
    label: 'Approvals',
    value: 'Guarded Auto',
    note: 'Authority decisions never default.',
  },
];

const GOAL_STEPS = [
  {
    number: '01',
    title: 'Write the finish line',
    body: 'Type /duo with the same criteria syntax as /goal. Text lines shaped C1: what must be true become the criteria; the rest is the outcome. The first turn starts immediately.',
    snippet: ['› /duo make the parser reject duplicate keys', '  C1: duplicate key test passes', '  C2: cargo test passes'],
  },
  {
    number: '02',
    title: 'Report what is missing',
    body: 'The session prompt asks the model to close every turn with one unmet: line — the criteria still missing, or unmet: none when every one holds with evidence. A missing or unparseable line counts as every criterion unmet.',
    snippet: ['unmet: C2', 'unmet: none'],
  },
  {
    number: '03',
    title: 'Keep turning on its own',
    body: 'While criteria are unmet, the session starts the next turn from a fresh continuation prompt. Two failed turns in a row stop the loop, and a cancel stops the goal for good.',
    snippet: ['✻ Running tests (4s · esc to interrupt)'],
  },
  {
    number: '04',
    title: 'Survive a restart',
    body: 'The goal and its event log live in SQLite beside the transcript, so a restart reads the active goal back. /goal prints each criterion’s state; /goal stop closes the goal and keeps its record on disk.',
    snippet: ['- goal g1: make the parser reject duplicate keys', '  C1: duplicate key test passes (reported met)'],
  },
];

const COMMANDS = [
  { cmd: '/duo', effect: 'Shows the planner state — asleep with its reason, or awake — and the active goal with its unmet count.' },
  { cmd: '/duo <outcome>', effect: 'Warns with the configured allowance, then starts a goal with the planner lane enabled.' },
  { cmd: '/duo sleep', effect: 'Puts the planner to sleep until an explicit /duo wake.' },
  { cmd: '/duo wake', effect: 'Wakes the planner; a sleeping lane makes zero model calls by state.' },
  { cmd: '/duo pause', effect: 'Pauses the live planner worker; needs [duo].enabled = true, otherwise answers with a notice.' },
  { cmd: '/duo resume', effect: 'Resumes a paused planner worker and says so; needs the live worker.' },
  { cmd: '/duo recap', effect: 'Prints a local return summary of the active goal and lane state.' },
  { cmd: '/duo stop', effect: 'Stops the planner and closes the active goal.' },
  { cmd: '/duo solo', effect: 'Stops the planner and closes the goal, leaving a solo session.' },
];

const DUO_WARNING =
  'Duo is experimental. Two agents can use substantially more tokens: the planner reads project context and works ahead while the coder runs, under the same providers. This run has a 100000-token allowance, including up to 25000 for planning. Online research is off. Billing can differ from these estimates.';

const GUARDRAILS = [
  {
    icon: Gauge,
    title: 'A visible allowance',
    body: 'A Duo run is bounded by default at 100,000 tokens total, with up to 25,000 for planning and a 10,000 verification reserve. The /duo warning prints your configured numbers before the first turn, and online research is off.',
  },
  {
    icon: Eye,
    title: 'Read-only planner',
    body: 'The planner role registers read_file, list_dir, grep and glob and nothing else. Every write, shell, task, web or input tool is refused by name at dispatch.',
  },
  {
    icon: ShieldCheck,
    title: 'Authority never defaults',
    body: 'Routine, meaningful and architecture decisions may apply a reversible default recorded as auto_default. Authority decisions never execute without a real answer; a notice carries the rationale, default line and change window.',
  },
  {
    icon: Braces,
    title: 'A small router, off by default',
    body: 'Enable [duo.decision] to route bounded judgments — deduplicate, rank_evidence, classify_question, route — to a stateless, tool-free model with validated replies, caching and safe fallback.',
  },
];

const BETA_SHIPPED = [
  {
    title: '/goal <outcome>',
    body: 'Runs in the app: parses criteria, reports unmet:, continues on its own, stops after two failed turns and persists in the session store.',
  },
  {
    title: '/duo <outcome>',
    body: 'The control surface: experimental warning with the allowance, planner lane state, status, and sleep, wake, stop and solo.',
  },
  {
    title: '@planner / @coder',
    body: 'Composer targets parsed only at the start of a message, with a separate draft and cursor per lane.',
  },
  {
    title: 'Planner worker + policy',
    body: 'With [duo].enabled = true, a read-only planner worker runs beside the coder under one shared token ledger, with decision classes, typed peer messages and sleep/wake state. Default false runs the coder lane alone.',
  },
  {
    title: '[duo.decision] router',
    body: 'Policy, structured-output validation, cache, usage accounting and fallback for bounded judgments. Off by default; auth decisions never route.',
  },
  {
    title: 'The rest of 2.11',
    body: 'Guarded Auto as the default approval mode across entry points, and the workspace review upgrades — resizable panes, dock, split diffs, /side sessions.',
  },
];

const FAQ = [
  {
    q: 'Is Duo opt-in?',
    a: 'Yes. /duo starts only when you type /duo <outcome> in a session. [duo].enabled is false by default and starts nothing on its own.',
  },
  {
    q: 'Does a goal survive a restart?',
    a: 'Yes. The goal and its event log are stored in the session SQLite database beside the transcript, so a restart can read the active goal back.',
  },
  {
    q: 'Can each lane use a different model?',
    a: '[duo] accepts coder_model and planner_model, each defaulting to inherit. It also holds max_total_tokens, max_planner_tokens and verification_reserve.',
  },
  {
    q: 'Can the planner edit files or run shell commands?',
    a: 'No. It sees evidence tools only: read_file, list_dir, grep and glob. Everything else is refused by name at dispatch, and the role cannot be widened by model output or session state.',
  },
];

function Card({ children, className = '' }: { children: React.ReactNode; className?: string }) {
  return <div className={`border border-grid bg-card/25 ${className}`}>{children}</div>;
}

function SectionIntro({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <div className="border-b border-grid p-6 sm:p-8 lg:p-10">
      <h2 className="max-w-[24ch] font-display text-[28px] font-semibold leading-[1.08] tracking-[-0.03em] text-foreground sm:text-[34px] lg:text-[40px] [text-wrap:balance]">
        {title}
      </h2>
      <p className="mt-4 max-w-[64ch] text-[14.5px] leading-[1.65] text-muted-foreground sm:text-[15px]">
        {children}
      </p>
    </div>
  );
}

export function DuoPage() {
  return (
    <PageShell
      title="Niki Duo (source beta)"
      description={`Niki Duo ${VERSION} (unreleased source): goals that keep moving until their criteria hold, with an experimental read-only planning lane, typed peer messages and a visible token allowance.`}
    >
      <div className="mx-auto w-full max-w-[1100px] px-5 py-8 md:px-8 md:py-12">
        <Card>
          <SectionEyebrow
            index="NEW"
            label="Niki Duo · source beta"
            rightMeta={`source v${VERSION} · UNRELEASED`}
          />

          <div className="grid grid-cols-1 divide-y divide-grid lg:grid-cols-2 lg:divide-x lg:divide-y-0">
            <div className="flex flex-col justify-center p-6 sm:p-8 lg:p-10">
              <p className="font-tech text-[11px] uppercase tracking-[0.2em] text-chart-1 dark:text-chart-2">
                Goals + planning lane
              </p>
              <h1 className="mt-4 max-w-[14ch] font-display text-[38px] font-semibold leading-[1.04] tracking-[-0.035em] text-foreground sm:text-[48px] lg:text-[56px] [text-wrap:balance]">
                Two lanes. One terminal. One finish line.
              </h1>
              <p className="mt-5 max-w-[56ch] text-[15px] leading-[1.65] text-muted-foreground">
                Niki Duo is the experimental work surface in the 2.11 source tree. Start a goal with criteria
                and let the session keep starting turns on its own until every one holds.
                Switch on the experimental planning lane for a read-only second brain beside
                the coder — always behind a visible token allowance.
              </p>
              <div className="mt-7 flex flex-wrap items-center gap-2.5">
                <a href="/download" className={`${BTN.base} ${BTN.primary}`}>
                  <Download className="w-4 h-4" aria-hidden="true" />
                  Download stable v{PUBLISHED_VERSION}
                </a>
                <a href={`${DOCS_URL}/duo`} className={`${BTN.base} ${BTN.secondary}`}>
                  Read the Duo guide
                  <ArrowUpRight className="w-3.5 h-3.5" aria-hidden="true" />
                </a>
                <a href={RELEASE_NOTES_URL} className={`${BTN.base} ${BTN.ghost}`}>
                  What changed in 2.11
                </a>
              </div>
              <p className="mt-5 font-tech text-[11px] uppercase tracking-[0.08em] text-muted-foreground">
                Opt-in per session · /duo &lt;outcome&gt; · online research off
              </p>
            </div>

            <div className="flex items-center bg-background/40 p-2 sm:p-4 lg:p-5">
              <ReleaseCampaignStage />
            </div>
          </div>

          <dl className="grid grid-cols-1 divide-y divide-grid border-t border-grid sm:grid-cols-2 sm:divide-x lg:grid-cols-4 lg:divide-y-0">
            {HERO_FACTS.map((fact) => (
              <div key={fact.label} className="p-4 sm:p-5">
                <dt className="font-tech text-[10.5px] uppercase tracking-[0.16em] text-muted-foreground">
                  {fact.label}
                </dt>
                <dd className="mt-2 font-tech text-[13.5px] font-medium text-foreground">
                  {fact.value}
                </dd>
                <dd className="mt-1 text-[12px] leading-relaxed text-muted-foreground">
                  {fact.note}
                </dd>
              </div>
            ))}
          </dl>
        </Card>

        <section id="lanes" className="mt-10 scroll-mt-32 md:mt-14" aria-label="The two lanes">
          <Card>
            <SectionEyebrow
              index="01"
              label="The two lanes"
              rightMeta="READ-ONLY PLANNER · ACTING CODER"
            />
            <SectionIntro title="A planner that can read. A coder that can act. One policy between them.">
              Duo splits the work without handing either lane the other lane’s keys. The
              planner investigates ahead with evidence tools only; the coder keeps the
              terminal and the write path. Typed peer envelopes carry proposals, questions,
              replies, notices and evidence to the next request boundary.
            </SectionIntro>

            <div className="grid grid-cols-1 divide-y divide-grid lg:grid-cols-12 lg:divide-x lg:divide-y-0">
              <article className="p-6 lg:col-span-4 lg:p-8">
                <div className="flex items-center gap-2.5">
                  <Eye className="w-4 h-4 text-chart-1 dark:text-chart-2" aria-hidden="true" />
                  <h3 className="font-tech text-[13px] font-medium tracking-[0.02em] text-foreground">
                    Planner
                  </h3>
                  <span className="ml-auto font-tech text-[10px] uppercase tracking-[0.14em] text-chart-1 dark:text-chart-2">
                    read-only
                  </span>
                </div>
                <p className="mt-3 text-[13.5px] leading-relaxed text-muted-foreground">
                  Reads project context and works ahead while the coder runs, under the same
                  providers.
                </p>
                <div className="mt-4 border-t border-grid pt-4">
                  <p className="font-tech text-[10.5px] uppercase tracking-[0.14em] text-muted-foreground">
                    Its entire tool registry
                  </p>
                  <div className="mt-2 flex flex-wrap gap-1.5">
                    {['read_file', 'list_dir', 'grep', 'glob'].map((tool) => (
                      <code
                        key={tool}
                        className="rounded-[2px] border border-grid bg-background/70 px-1.5 py-0.5 font-mono text-[11px] text-foreground"
                      >
                        {tool}
                      </code>
                    ))}
                  </div>
                  <p className="mt-3 text-[12.5px] leading-relaxed text-muted-foreground">
                    Every other tool — write, edit, shell, task, web, input — is refused by
                    name at dispatch. The role runs in its own mode and cannot be widened by
                    model output or session state.
                  </p>
                </div>
                <p className="mt-4 border-t border-grid pt-4 text-[12px] leading-relaxed text-muted-foreground">
                  Sleeps after two idle turns. A manual sleep persists until an explicit
                  <code className="mx-1 font-mono text-[11px] text-foreground">/duo wake</code>
                  ; a sleeping lane makes zero model calls by state.
                </p>
              </article>

              <article className="bg-background/45 p-6 lg:col-span-4 lg:p-8">
                <div className="flex items-center gap-2.5">
                  <MessageSquare className="w-4 h-4 text-chart-1 dark:text-chart-2" aria-hidden="true" />
                  <h3 className="font-tech text-[13px] font-medium tracking-[0.02em] text-foreground">
                    The channel
                  </h3>
                  <span className="ml-auto font-tech text-[10px] uppercase tracking-[0.14em] text-muted-foreground">
                    typed envelopes
                  </span>
                </div>
                <p className="mt-3 text-[13.5px] leading-relaxed text-muted-foreground">
                  Peer messages travel as typed, attributed envelopes — delivered once per
                  event id and rendered at the recipient’s next request boundary as a marked
                  block, never as a user turn.
                </p>
                <ul className="mt-4 divide-y divide-grid border-y border-grid">
                  {[
                    ['work.propose', 'a proposed piece of work'],
                    ['peer.ask / peer.reply', 'a question and its answer'],
                    ['decision.notice', 'decision id, title, rationale, default line and change window'],
                    ['evidence.add', 'evidence attached to the shared record'],
                  ].map(([name, desc]) => (
                    <li key={name} className="py-2.5">
                      <code className="font-mono text-[11.5px] text-foreground">{name}</code>
                      <p className="mt-0.5 text-[12px] leading-relaxed text-muted-foreground">
                        {desc}
                      </p>
                    </li>
                  ))}
                </ul>
              </article>

              <article className="p-6 lg:col-span-4 lg:p-8">
                <div className="flex items-center gap-2.5">
                  <Terminal className="w-4 h-4 text-chart-1 dark:text-chart-2" aria-hidden="true" />
                  <h3 className="font-tech text-[13px] font-medium tracking-[0.02em] text-foreground">
                    Coder
                  </h3>
                  <span className="ml-auto font-tech text-[10px] uppercase tracking-[0.14em] text-muted-foreground">
                    acts
                  </span>
                </div>
                <p className="mt-3 text-[13.5px] leading-relaxed text-muted-foreground">
                  Keeps the terminal, the file tools and the write path — through the same
                  approval policy as a solo session, with guarded Auto as the default mode.
                </p>
                <div className="mt-4 border-t border-grid pt-4">
                  <p className="font-tech text-[10.5px] uppercase tracking-[0.14em] text-muted-foreground">
                    Decision classes
                  </p>
                  <div className="mt-2 divide-y divide-grid border-y border-grid text-[12.5px]">
                    <div className="flex gap-3 py-2.5">
                      <code className="shrink-0 font-mono text-[11px] text-foreground">
                        routine
                      </code>
                      <span className="text-muted-foreground">
                        meaningful, architecture — a reversible default may apply, recorded
                        as auto_default.
                      </span>
                    </div>
                    <div className="flex gap-3 py-2.5">
                      <code className="shrink-0 font-mono text-[11px] text-chart-1 dark:text-chart-2">
                        authority
                      </code>
                      <span className="text-muted-foreground">
                        never executes without a real answer; a notice publishes before the
                        first affected commitment.
                      </span>
                    </div>
                  </div>
                </div>
                <p className="mt-4 border-t border-grid pt-4 text-[12px] leading-relaxed text-muted-foreground">
                  Lead with
                  <code className="mx-1 font-mono text-[11px] text-foreground">@coder</code>
                  or
                  <code className="mx-1 font-mono text-[11px] text-foreground">@planner</code>
                  to pick a lane; each target keeps its own draft and cursor.
                </p>
              </article>
            </div>
          </Card>
        </section>

        <section id="goal-loop" className="mt-10 scroll-mt-32 md:mt-14" aria-label="The goal loop">
          <Card>
            <SectionEyebrow
              index="02"
              label="The goal loop"
              rightMeta="EVERY TURN ENDS WITH UNMET:"
            />
            <SectionIntro title="Type the finish line. The loop does the rest.">
              Niki Duo builds on the same goal engine as /goal. Criteria are prose; the proof
              is evidence the model reports each turn. A goal keeps its own state, so a
              dropped connection or a closed terminal does not lose the finish line.
            </SectionIntro>

            <div className="grid grid-cols-1 divide-y divide-grid md:grid-cols-2 md:divide-x xl:grid-cols-4 xl:divide-y-0">
              {GOAL_STEPS.map((step) => (
                <article key={step.number} className="flex flex-col p-5 sm:p-6">
                  <span className="font-tech text-[11px] font-medium tracking-[0.16em] text-chart-1 dark:text-chart-2">
                    {step.number}
                  </span>
                  <h3 className="mt-2.5 font-display text-[19px] font-semibold leading-[1.2] tracking-[-0.02em] text-foreground">
                    {step.title}
                  </h3>
                  <p className="mt-2.5 text-[13px] leading-relaxed text-muted-foreground">
                    {step.body}
                  </p>
                  <div className="mt-auto pt-5">
                    <div className="space-y-0.5 border border-grid bg-[#06070a] px-3 py-2.5 font-mono text-[10.5px] leading-[1.55] text-[#9eb0c7] shadow-[inset_0_0_0_1px_rgba(40,46,70,0.55)]">
                      {step.snippet.map((line, index) => (
                        <div
                          key={index}
                          className={
                            line.startsWith('›') ||
                            line.startsWith('-') ||
                            line.startsWith('✻')
                              ? 'text-[#eef4fa]'
                              : 'pl-[2ch]'
                          }
                        >
                          {line.startsWith('›') || line.startsWith('-') || line.startsWith('✻') ? (
                            <>
                              <span className="text-[#9ec8f8]">{line.slice(0, 1)}</span>
                              {line.slice(1)}
                            </>
                          ) : (
                            line
                          )}
                        </div>
                      ))}
                    </div>
                  </div>
                </article>
              ))}
            </div>
          </Card>
        </section>

        <section id="control-surface" className="mt-10 scroll-mt-32 md:mt-14" aria-label="Control surface">
          <Card>
            <SectionEyebrow
              index="03"
              label="Control surface"
              rightMeta="/DUO · @PLANNER · @CODER"
            />
            <div className="grid grid-cols-1 divide-y divide-grid lg:grid-cols-12 lg:divide-x lg:divide-y-0">
              <div className="p-6 sm:p-8 lg:col-span-5 lg:p-10">
                <h2 className="max-w-[16ch] font-display text-[28px] font-semibold leading-[1.08] tracking-[-0.03em] text-foreground sm:text-[34px]">
                  Steer the lanes from the composer.
                </h2>
                <p className="mt-4 text-[14.5px] leading-[1.65] text-muted-foreground">
                  A leading @planner or @coder selects the target lane. The token is parsed
                  only at the start of the message; the same text later, or an email address,
                  stays ordinary text. Each target keeps its own draft and cursor across
                  switches and resizes.
                </p>
                <ul className="mt-5 space-y-3 text-[13px] leading-relaxed text-muted-foreground">
                  <li className="flex gap-2.5">
                    <Check className="mt-0.5 w-3.5 h-3.5 shrink-0 text-chart-1 dark:text-chart-2" aria-hidden="true" />
                    <span>
                      <code className="font-mono text-[12px] text-foreground">@coder &lt;text&gt;</code>{' '}
                      strips the token and sends the message to the coder lane.
                    </span>
                  </li>
                  <li className="flex gap-2.5">
                    <Check className="mt-0.5 w-3.5 h-3.5 shrink-0 text-chart-1 dark:text-chart-2" aria-hidden="true" />
                    <span>
                      <code className="font-mono text-[12px] text-foreground">@planner &lt;text&gt;</code>{' '}
                      strips the token and routes to the planner; while the second worker is
                      not running, the composer answers with a notice and does not send the
                      text as a coder turn.
                    </span>
                  </li>
                  <li className="flex gap-2.5">
                    <Check className="mt-0.5 w-3.5 h-3.5 shrink-0 text-chart-1 dark:text-chart-2" aria-hidden="true" />
                    <span>
                      <code className="font-mono text-[12px] text-foreground">/duo pause</code> and{' '}
                      <code className="font-mono text-[12px] text-foreground">/duo resume</code>{' '}
                      control the live planner worker; without{' '}
                      <code className="font-mono text-[12px] text-foreground">[duo].enabled = true</code>{' '}
                      they answer with a notice saying the planner worker is not running.
                    </span>
                  </li>
                </ul>

                <div className="mt-6 border border-grid bg-[#06070a] p-4 font-mono text-[11.5px] leading-[1.6] text-[#9eb0c7] shadow-[inset_0_0_0_1px_#282e46]">
                  <div className="text-[#eef4fa]">
                    <span className="text-[#9ec8f8]">›</span> /duo
                  </div>
                  <p className="mt-2 text-[#c6d2e2]">{DUO_WARNING}</p>
                  <p className="mt-2 text-[#6f819c]">
                    — the warning before your first Duo turn, with default bounds
                  </p>
                </div>
              </div>

              <div className="p-6 sm:p-8 lg:col-span-7 lg:p-10">
                <p className="font-tech text-[11px] uppercase tracking-[0.16em] text-muted-foreground">
                  The /duo commands
                </p>
                <div className="mt-4 divide-y divide-grid border-y border-grid">
                  {COMMANDS.map((row) => (
                    <div key={row.cmd} className="grid grid-cols-1 gap-1 py-3 sm:grid-cols-[160px_1fr] sm:gap-4">
                      <code className="font-mono text-[12px] text-foreground">{row.cmd}</code>
                      <p className="text-[13px] leading-relaxed text-muted-foreground">{row.effect}</p>
                    </div>
                  ))}
                </div>
                <p className="mt-4 text-[12px] leading-relaxed text-muted-foreground">
                  <code className="font-mono text-[11px] text-foreground">/duo</code> alone
                  prints the planner state, like{' '}
                  <code className="font-mono text-[11px] text-foreground">planner: awake and investigating</code>, and the
                  active goal with its unmet count.
                </p>
              </div>
            </div>
          </Card>
        </section>

        <section id="build" className="mt-10 scroll-mt-32 md:mt-14" aria-label="Built for long jobs">
          <Card>
            <SectionEyebrow
              index="04"
              label="Built for long jobs"
              rightMeta="BOUNDED · READ-ONLY · EXPLICIT"
            />
            <SectionIntro title="Bounded by design, not by trust.">
              Two agents can spend more tokens than one. Duo makes the bounds visible before
              the first turn and keeps the planner away from your files by construction.
            </SectionIntro>

            <div className="grid grid-cols-1 divide-y divide-grid sm:grid-cols-2 sm:divide-x lg:grid-cols-4 lg:divide-y-0">
              {GUARDRAILS.map((item) => {
                const Icon = item.icon;
                return (
                  <article key={item.title} className="p-5 sm:p-6">
                    <Icon className="w-4 h-4 text-chart-1 dark:text-chart-2" aria-hidden="true" />
                    <h3 className="mt-3 font-tech text-[13px] font-medium tracking-[0.01em] text-foreground">
                      {item.title}
                    </h3>
                    <p className="mt-2 text-[12.5px] leading-relaxed text-muted-foreground">
                      {item.body}
                    </p>
                  </article>
                );
              })}
            </div>
          </Card>
        </section>

        <section id="beta" className="mt-10 scroll-mt-32 md:mt-14" aria-label="What is in the beta">
          <Card>
            <SectionEyebrow
              index="05"
              label="In this source tree"
              rightMeta={`source v${VERSION} · HONEST SCOPE`}
            />
            <div className="grid grid-cols-1 divide-y divide-grid lg:grid-cols-12 lg:divide-x lg:divide-y-0">
              <div className="p-6 sm:p-8 lg:col-span-7 lg:p-10">
                <h2 className="max-w-[22ch] font-display text-[28px] font-semibold leading-[1.08] tracking-[-0.03em] text-foreground sm:text-[34px]">
                  What is working today.
                </h2>
                <p className="mt-3 max-w-[58ch] text-[14px] leading-relaxed text-muted-foreground">
                  Niki Duo is in the 2.11.0-beta.1 source tree with the goal loop, the control
                  surface and the opt-in planner worker. No GitHub pre-release is tagged yet; the
                  newest published release is v{PUBLISHED_VERSION}.
                </p>
                <ul className="mt-6 divide-y divide-grid border-y border-grid">
                  {BETA_SHIPPED.map((item) => (
                    <li key={item.title} className="flex gap-3 py-3.5">
                      <Check className="mt-0.5 w-4 h-4 shrink-0 text-chart-1 dark:text-chart-2" aria-hidden="true" />
                      <div className="min-w-0">
                        <h3 className="font-tech text-[12.5px] font-medium text-foreground">{item.title}</h3>
                        <p className="mt-1 text-[12.5px] leading-relaxed text-muted-foreground">{item.body}</p>
                      </div>
                    </li>
                  ))}
                </ul>
              </div>

              <div className="flex flex-col p-6 sm:p-8 lg:col-span-5 lg:p-10">
                <div className="flex items-center gap-2">
                  <span className="rounded-[2px] border border-grid-strong px-1.5 py-0.5 font-tech text-[10px] uppercase tracking-[0.14em] text-chart-1 dark:text-chart-2">
                    Opt-in
                  </span>
                  <span className="font-tech text-[10.5px] uppercase tracking-[0.14em] text-muted-foreground">
                    [duo].enabled
                  </span>
                </div>
                <h2 className="mt-4 font-display text-[26px] font-semibold leading-[1.12] tracking-[-0.025em] text-foreground sm:text-[30px]">
                  The planner worker is opt-in.
                </h2>
                <p className="mt-3 text-[13.5px] leading-relaxed text-muted-foreground">
                  With <code className="font-mono text-[11px] text-foreground">[duo].enabled = true</code>{' '}
                  in <code className="font-mono text-[11px] text-foreground">config.toml</code>, /duo
                  starts a second, read-only planner worker beside the coder; both draw from one
                  shared token ledger. The default is false, so /duo runs the goal in the coder lane
                  alone and its warning says so.
                </p>
                <ul className="mt-4 space-y-2 text-[12.5px] leading-relaxed text-muted-foreground">
                  <li className="border-t border-grid pt-2.5">
                    The planner registers <code className="font-mono text-[11px] text-foreground">read_file</code>,{' '}
                    <code className="font-mono text-[11px] text-foreground">list_dir</code>,{' '}
                    <code className="font-mono text-[11px] text-foreground">grep</code> and{' '}
                    <code className="font-mono text-[11px] text-foreground">glob</code>; writes, shell,
                    task, web and input tools are refused at dispatch.
                  </li>
                  <li className="border-t border-grid pt-2.5">
                    Admissions are enforced by one shared ledger for the coder, planner, retries and
                    router calls; a missing usage report keeps the reservation and is shown as
                    uncertain.
                  </li>
                  <li className="border-t border-grid pt-2.5">
                    The <code className="font-mono text-[11px] text-foreground">[duo.decision]</code> router is
                    off by default, needs a validated model reference, and never changes a
                    permission or mode.
                  </li>
                </ul>
                <div className="mt-6 flex flex-wrap gap-2">
                  <a href={`${DOCS_URL}/duo`} className={`${BTN.base} ${BTN.secondary}`}>
                    Read the Duo guide
                    <ArrowUpRight className="w-3.5 h-3.5" aria-hidden="true" />
                  </a>
                  <a href={`${DOCS_URL}/beta`} className={`${BTN.base} ${BTN.ghost}`}>
                    Beta builds
                  </a>
                </div>
              </div>
            </div>
          </Card>
        </section>

        <section id="questions" className="mt-10 scroll-mt-32 md:mt-14" aria-label="Questions">
          <Card>
            <SectionEyebrow index="06" label="Questions" rightMeta="DUO · GOALS · BOUNDS" />
            <div className="grid grid-cols-1 divide-y divide-grid md:grid-cols-2 md:divide-x">
              {FAQ.map((item) => (
                <article key={item.q} className="p-5 sm:p-6">
                  <h2 className="font-tech text-[13px] font-medium tracking-[0.01em] text-foreground">
                    {item.q}
                  </h2>
                  <p className="mt-2 text-[12.5px] leading-relaxed text-muted-foreground">{item.a}</p>
                </article>
              ))}
            </div>
          </Card>
        </section>

        <section id="start" className="mt-10 scroll-mt-32 md:mt-14" aria-label="Get started">
          <Card className="overflow-hidden border-grid-strong bg-background/60">
            <SectionEyebrow
              index="GET STARTED"
              label="Build the source tree"
              rightMeta={`source v${VERSION}`}
            />
            <div className="grid grid-cols-1 divide-y divide-grid lg:grid-cols-12 lg:divide-x lg:divide-y-0">
              <div className="p-6 sm:p-8 lg:col-span-7 lg:p-10">
                <h2 className="max-w-[16ch] font-display text-[30px] font-semibold leading-[1.06] tracking-[-0.03em] text-foreground sm:text-[38px] [text-wrap:balance]">
                  Give it a goal. Watch it finish.
                </h2>
                <p className="mt-4 max-w-[56ch] text-[14px] leading-relaxed text-muted-foreground">
                  No beta pre-release is tagged yet. Build the 2.11.0-beta.1 source tree (Rust 1.89
                  or newer), run niki in your repository, and type
                  <code className="mx-1 font-mono text-[12px] text-foreground">/duo &lt;outcome&gt;</code>
                  with criteria your tests can prove. Stable v{PUBLISHED_VERSION} stays available on
                  the download page.
                </p>
                <div className="mt-6 flex flex-wrap items-center gap-2.5">
                  <a href="/download" className={`${BTN.base} ${BTN.primary}`}>
                    <Download className="w-4 h-4" aria-hidden="true" />
                    Download stable v{PUBLISHED_VERSION}
                  </a>
                  <a href={GITHUB_URL} className={`${BTN.base} ${BTN.secondary}`} rel="noreferrer">
                    GitHub
                    <ArrowUpRight className="w-3.5 h-3.5" aria-hidden="true" />
                  </a>
                  <a href="/changelog" className={`${BTN.base} ${BTN.ghost}`}>
                    Changelog
                  </a>
                </div>
              </div>

              <div className="flex flex-col justify-center p-6 sm:p-8 lg:col-span-5 lg:p-10">
                <p className="font-tech text-[10.5px] uppercase tracking-[0.16em] text-muted-foreground">
                  Build from source · Rust 1.89+
                </p>
                <div className="mt-3 flex items-start gap-2 border border-grid bg-background/70 p-3">
                  <code className="min-w-0 flex-1 break-words font-mono text-[11px] leading-[1.6] text-foreground">
                    {BUILD_SOURCE}
                  </code>
                  <CopyButton value={BUILD_SOURCE} label="Copy" />
                </div>
                <p className="mt-3 text-[12px] leading-relaxed text-muted-foreground">
                  The binary lands at <code className="font-mono text-[11px] text-foreground">rust/target/release/niki</code>.
                  Set <code className="font-mono text-[11px] text-foreground">[duo].enabled = true</code> in
                  config.toml for the live planner worker, or install stable v{PUBLISHED_VERSION} from the{' '}
                  <a href="/download" className="underline decoration-grid-strong underline-offset-2 hover:text-foreground">
                    download page
                  </a>
                  .
                </p>
                <div className="mt-5 flex items-center gap-2 border-t border-grid pt-4 text-[12px] text-muted-foreground">
                  <BookOpen className="w-3.5 h-3.5 shrink-0 text-chart-1 dark:text-chart-2" aria-hidden="true" />
                  <span>
                    New to the commands? Start with the{' '}
                    <a
                      href={`${DOCS_URL}/duo`}
                      className="text-foreground underline decoration-grid-strong underline-offset-2"
                    >
                      Duo guide
                    </a>
                    .
                  </span>
                </div>
              </div>
            </div>
          </Card>
        </section>

        <p className="mt-6 text-center font-tech text-[10.5px] uppercase tracking-[0.16em] text-muted-foreground">
          Niki Duo is experimental source-tree software · one binary, no runtime · no account, no telemetry
        </p>
      </div>
    </PageShell>
  );
}
