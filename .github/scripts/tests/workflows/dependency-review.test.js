"use strict";

// The scheduled dependency review: a weekly `cargo deny` run that must never
// read as clean when the advisory databases were not fetched.
//
// `ci.yml` lets the advisories leg report without blocking a pull request; on
// a schedule there is no pull request to report on, so a failure — including
// an unreachable database — has to fail the run outright. These tests pin
// that fail-closed shape.

const assert = require('node:assert/strict');
const path = require('node:path');
const test = require('node:test');

const {
  readWorkflow,
  jobIds,
  jobBlock,
  stepNamed,
} = require('./workflow-text.js');

const ROOT = path.resolve(__dirname, '../../../..');
const REVIEW_WORKFLOW = readWorkflow(ROOT, 'dependency-review.yml');

test('the review schedules advisories and an actions currency job', () => {
  assert.deepEqual(
    new Set(jobIds(REVIEW_WORKFLOW)),
    new Set(['advisories', 'actions']),
  );
  assert.match(REVIEW_WORKFLOW, /cron: "23 6 \* \* 1"/);
});

test('every third-party action is pinned to a commit', () => {
  const uses = REVIEW_WORKFLOW.split('\n').filter((line) => line.trim().startsWith('uses:'));
  assert.ok(uses.length > 0);
  for (const line of uses) {
    assert.match(line, /@[0-9a-f]{40}\b/, `${line.trim()} is not pinned to a SHA`);
  }
});

test('the deny step checks the advisories with the repository policy', () => {
  const deny = stepNamed(jobBlock(REVIEW_WORKFLOW, 'advisories'), '🛡️ cargo deny (fail closed)');
  assert.ok(deny.includes('command: check advisories'));
  assert.ok(deny.includes('arguments: --config rust/deny.toml'));
});

test('a deny failure fails the run instead of reading as a clean pass', () => {
  // `continue-on-error` lets the schedule survive a database outage, but the
  // classifier must turn every non-success outcome back into a failure —
  // otherwise a green scheduled run could mean a stale database.
  const job = jobBlock(REVIEW_WORKFLOW, 'advisories');
  const deny = stepNamed(job, '🛡️ cargo deny (fail closed)');
  assert.ok(deny.includes('continue-on-error: true'));
  const classifier = stepNamed(
    job,
    '🔎 Classify the result (fail closed on an unreachable database)',
  );
  assert.ok(classifier.includes('if: always()'));
  const run = classifier.split('\n').slice(classifier.split('\n').indexOf('        run: |') + 1);
  const script = run.map((line) => line.replace(/^ {10}/, '')).join('\n');
  assert.ok(script.includes('[ "$DENY_OUTCOME" != "success" ]'));
  assert.ok(script.includes('exit 1'));
  assert.ok(script.includes('db-unreachable-or-advisories-found'));
});

test('the actions job reports pins without third-party tooling', () => {
  const job = jobBlock(REVIEW_WORKFLOW, 'actions');
  assert.ok(job.includes('grep -rn "uses:" .github/workflows/'));
});
