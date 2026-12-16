import React from 'react';
import { ArrowUpRight } from 'lucide-react';

const DOCS_URL = 'https://niki-docs.vercel.app';

function StripeBody() {
  return (
    <>
      <a
        href="/#duo"
        className="group inline-flex min-w-0 items-center gap-2 rounded-[2px] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <svg
          viewBox="0 0 12 12"
          className="w-3 h-3 shrink-0 text-chart-1 dark:text-chart-2"
          aria-hidden="true"
          focusable="false"
        >
          <path d="M6 1 11 6 6 11 1 6Z" fill="none" stroke="currentColor" strokeWidth="1.25" />
        </svg>
        <span className="font-tech text-[11px] font-medium tracking-[0.12em] uppercase text-chart-1 dark:text-chart-2">
          New
        </span>
        <span aria-hidden="true" className="text-foreground/30">
          /
        </span>
        <span className="font-tech text-[11px] font-medium tracking-[0.08em] uppercase text-foreground whitespace-nowrap">
          <span className="sm:hidden">Niki Duo beta</span>
          <span className="hidden sm:inline">Niki Duo is in beta</span>
        </span>
        <span className="hidden lg:inline truncate text-[12px] text-muted-foreground">
          Two lanes, one terminal — a second planning lane for long goals.
        </span>
      </a>

      <a
        href={`${DOCS_URL}/duo`}
        className="inline-flex shrink-0 items-center gap-1 rounded-[2px] font-tech text-[11px] font-medium tracking-[0.08em] uppercase text-foreground hover:text-chart-1 dark:hover:text-chart-2 transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <span className="hidden sm:inline">Read the Duo guide</span>
        <span className="sm:hidden">Duo guide</span>
        <ArrowUpRight className="w-3.5 h-3.5" aria-hidden="true" />
      </a>
    </>
  );
}

interface DuoAnnouncementStripeProps {
  frame?: 'rails' | 'centered';
}

export function DuoAnnouncementStripe({ frame = 'rails' }: DuoAnnouncementStripeProps) {
  const row = 'min-w-0 h-9 flex items-center justify-between gap-3';

  return (
    <div
      role="region"
      aria-label="Niki Duo beta announcement"
      data-testid="duo-announcement-stripe"
      className="relative border-b border-grid bg-background/92 text-foreground backdrop-blur-md"
    >
      {frame === 'centered' ? (
        <div className={`mx-auto w-full max-w-[1100px] px-5 md:px-8 ${row}`}>
          <StripeBody />
        </div>
      ) : (
        <div className="arch-grid-band">
          <div aria-hidden="true" className="border-r border-grid" />
          <div className={`px-4 sm:px-6 ${row}`}>
            <StripeBody />
          </div>
          <div aria-hidden="true" className="border-l border-grid" />
        </div>
      )}
    </div>
  );
}
