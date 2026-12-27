import React from 'react';
import { ArrowUpRight, Flag, GitCompare, ShieldCheck, Terminal } from 'lucide-react';
import { BTN, GridBand, SectionEyebrow } from '../../../shared';
import { ReleaseCampaignStage } from './ReleaseCampaignStage';
import { VERSION } from '../../../shared/version';

const DOCS_URL = 'https://niki-docs.vercel.app';

const RELEASE_CARDS = [
  {
    icon: Flag,
    tag: 'SOURCE',
    title: 'A goal that finishes itself',
    body: 'Type /goal with criteria lines shaped C1: what must be true. Every turn ends with an unmet: line, and the session starts the next turn on its own until each criterion holds. Two failed turns stop the loop, and the goal survives a restart.',
  },
  {
    icon: ShieldCheck,
    tag: 'DEFAULT',
    title: 'Guarded Auto on by default',
    body: 'Allow-listed commands, workspace file edits and simple classified local cargo checks run without a prompt; everything else asks. Configured and project policy layers can only narrow the mode, never lift it.',
  },
  {
    icon: Terminal,
    tag: 'BETA',
    title: 'Niki Duo control surface',
    body: 'The experimental /duo pair brings a read-only planner lane, classified decisions with authorized defaults, typed peer messages and @planner / @coder targets with separate drafts. Set [duo].enabled = true to start the live planner worker; the default runs the goal in the coder lane alone.',
  },
  {
    icon: GitCompare,
    tag: 'WORKSPACE',
    title: 'Review upgrades',
    body: 'Resizable panes and an activity dock, inspector tabs with split diffs and in-place search, concurrent /side sessions, clickable transcript paths, in-memory recall and niki mcp add/list/remove.',
  },
];

export function ReleaseCampaignSection() {
  return (
    <GridBand
      id="duo"
      ariaLabel="Niki Duo beta campaign"
      dataTestId="release-campaign-section"
      className="scroll-mt-[112px]"
    >
      <SectionEyebrow
        index="NEW"
        label="Niki Duo · beta"
        rightMeta={`v${VERSION} · PRE-RELEASE`}
      />

      <div className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-grid border-b border-grid">
        <div className="lg:col-span-7 px-5 sm:px-8 lg:px-10 py-10 lg:py-14">
          <p className="font-tech text-[11px] uppercase tracking-[0.2em] text-chart-1 dark:text-chart-2">
            Beta pre-release
          </p>
          <h2 className="mt-4 max-w-[18ch] font-display text-[34px] sm:text-[42px] lg:text-[50px] font-semibold leading-[1.05] tracking-[-0.03em] text-foreground [text-wrap:balance]">
            Two lanes. One terminal. Niki Duo is experimental.
          </h2>
          <p className="mt-5 max-w-[58ch] text-[14.5px] leading-relaxed text-muted-foreground">
            Start a goal, review every change while it works, and switch the
            experimental planning lane on when the job is long enough to deserve
            a second look — always behind a visible token allowance. {VERSION} is
            published as a GitHub pre-release; the newest stable release is
            2.9.0 and the unpinned installer still resolves it.
          </p>
          <div className="mt-7 flex flex-wrap items-center gap-2.5">
            <a href="/duo" className={`${BTN.base} ${BTN.primary}`}>
              Explore Niki Duo
              <ArrowUpRight className="w-3.5 h-3.5" aria-hidden="true" />
            </a>
            <a href={`${DOCS_URL}/duo`} className={`${BTN.base} ${BTN.secondary}`}>
              Read the Duo guide
              <ArrowUpRight className="w-3.5 h-3.5" aria-hidden="true" />
            </a>
            <a href="/changelog#v2-11-0-beta-2" className={`${BTN.base} ${BTN.ghost}`}>
              What changed in 2.11
            </a>
          </div>
        </div>

        <div className="lg:col-span-5 px-0 sm:px-8 lg:px-6 xl:px-8 py-6 sm:py-10 lg:py-10 xl:py-14 flex items-center">
          <ReleaseCampaignStage />
        </div>
      </div>

      <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 divide-y sm:divide-y-0 sm:divide-x divide-grid">
        {RELEASE_CARDS.map((card) => {
          const Icon = card.icon;
          return (
            <article key={card.title} className="p-5 sm:p-6">
              <div className="flex items-center justify-between gap-2">
                <Icon className="w-4 h-4 text-chart-1 dark:text-chart-2" aria-hidden="true" />
                <span className="font-tech text-[10px] uppercase tracking-[0.16em] text-muted-foreground">
                  {card.tag}
                </span>
              </div>
              <h3 className="mt-3 font-tech text-[13px] font-medium tracking-[0.01em] text-foreground">
                {card.title}
              </h3>
              <p className="mt-2 text-[12.5px] leading-relaxed text-muted-foreground">{card.body}</p>
            </article>
          );
        })}
      </div>
    </GridBand>
  );
}
