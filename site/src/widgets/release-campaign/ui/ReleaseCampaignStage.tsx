import { Stage, Window } from '../../stage-showcase/kit';
import './release-campaign-stage.css';

function Mark({ children }: { children?: string }) {
  return <span className="duo-mark">{children ?? '  '}</span>;
}

export function ReleaseCampaignStage() {
  return (
    <Stage
      width={500}
      height={400}
      compact={{ below: 430, width: 358, height: 330 }}
      theme="dark"
      accent="#9ec8f8"
      tokens={{
        '--ss-term-bg': '#0b0e15',
        '--ss-font': 'inherit',
        '--ss-mono': 'var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace)',
        '--ss-radius-window': '3px',
        '--ss-radius-md': '3px',
        '--ss-radius-sm': '2px',
      }}
      className="duo"
    >
      {(_s, _rect, layout) => (
        <Window chrome="terminal" title="niki — ~/parser" className="duo-win">
          <div className="duo-term" data-layout={layout}>
            {layout === 'wide' ? <WideTurn /> : <CompactTurn />}

            <div className="duo-busy">
              <Mark>✻</Mark>
              <span className="duo-busy__word">Thinking</span>
              <span className="duo-busy__clock">(4s · esc to interrupt)</span>
            </div>

            <div className="duo-composer">
              <Mark>›</Mark>
              <span className="duo-composer__hint">Ask Niki to do anything</span>
            </div>

            <div className="duo-footer">
              <div className="duo-footer__row">
                <span className="duo-footer__left">
                  openai:gpt-5-mini · auto · effort high · main · ~/parser
                </span>
              </div>
              <div className="duo-footer__row">
                <span className="duo-footer__left">
                  {layout === 'wide' ? '/ commands · f1 keys · f5 workspace' : '/ commands · f1 keys'}
                </span>
                <span className="duo-footer__right">ctx 12% · 1,240 tok</span>
              </div>
            </div>
          </div>
        </Window>
      )}
    </Stage>
  );
}

function DuoCommand() {
  return (
    <>
      <div className="duo-row duo-row--user">
        <Mark>›</Mark>
        <span>/duo make the parser reject duplicate keys</span>
      </div>
      <div className="duo-row duo-row--typed">
        <Mark />
        <span>C1: duplicate key test passes</span>
      </div>
      <div className="duo-row duo-row--typed">
        <Mark />
        <span>C2: cargo test passes</span>
      </div>
    </>
  );
}

function AssistantTurn() {
  return (
    <>
      <div className="duo-row duo-row--assistant">
        <Mark>⏺</Mark>
        <span>Added the duplicate-key test.</span>
      </div>
      <div className="duo-row duo-row--assistant">
        <Mark />
        <span>unmet: C2</span>
      </div>
    </>
  );
}

function GoalRoster() {
  return (
    <>
      <div className="duo-row duo-row--user">
        <Mark>›</Mark>
        <span>/goal</span>
      </div>
      <div className="duo-row duo-row--notice">
        <Mark>-</Mark>
        <span className="duo-strong">goal g1: make the parser reject duplicate keys</span>
      </div>
      <div className="duo-row duo-row--notice">
        <Mark />
        <span>
          C1: duplicate key test passes <span className="duo-met">(reported met)</span>
        </span>
      </div>
      <div className="duo-row duo-row--notice">
        <Mark />
        <span>
          C2: cargo test passes <span className="duo-unmet">(unmet)</span>
        </span>
      </div>
    </>
  );
}

function WideTurn() {
  return (
    <div className="duo-body">
      <DuoCommand />

      <div className="duo-gap" />

      <AssistantTurn />

      <div className="duo-gap" />

      <div className="duo-row duo-row--summary">
        <span>done · 6s · 720 out · 1 file changed · 2 tool calls</span>
      </div>

      <div className="duo-gap" />

      <GoalRoster />
    </div>
  );
}

function CompactTurn() {
  return (
    <div className="duo-body">
      <DuoCommand />

      <div className="duo-gap" />

      <AssistantTurn />

      <div className="duo-gap" />

      <GoalRoster />
    </div>
  );
}
