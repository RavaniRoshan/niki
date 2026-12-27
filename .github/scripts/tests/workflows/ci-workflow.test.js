"use strict";

// CI workflow: the Rust gate, the supply-chain policy, a required platform
// matrix, and one aggregate gate.
//
// The workflow used to run a second package job. After the independent Rust
// product became the only build target, these tests pin the small shape that is
// left instead of the machinery that left with it.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');

const {
  readWorkflow,
  jobIds,
  jobBlock,
  valueAt,
  listAt,
  literalAt,
} = require('./workflow-text.js');

const ROOT = path.resolve(__dirname, '../../../..');
const CI_WORKFLOW = readWorkflow(ROOT, 'ci.yml');
const RELEASE_WORKFLOW = readWorkflow(ROOT, 'niki-release.yml');

test('ci runs the rust, deny, platform and sandbox jobs plus an aggregate', () => {
  // A missing job means `CI Success` can never be satisfied.
  assert.deepEqual(
    new Set(jobIds(CI_WORKFLOW)),
    new Set(['rust', 'deny', 'platforms', 'sandbox', 'ci_success']),
  );
});

test('deny checks the policy file and blocks on everything but advisories', () => {
  const job = jobBlock(CI_WORKFLOW, 'deny');
  assert.ok(job.includes('- bans licenses sources'));
  assert.ok(job.includes('- advisories'));
  assert.equal(
    valueAt(job, 'continue-on-error', 4),
    "${{ matrix.checks == 'advisories' }}",
  );
  assert.ok(job.includes('arguments: --config rust/deny.toml'));
});

test('the platform matrix covers what the release ships and is required', () => {
  const job = jobBlock(CI_WORKFLOW, 'platforms');
  assert.ok(job.includes('os: [macos-latest, windows-latest]'));
  assert.ok(!job.includes('continue-on-error'),
    'the platform matrix no longer runs advisory: a platform failure must hold the aggregate');
  assert.ok(job.includes('cargo test -j 4 --workspace --locked --no-fail-fast'));
  assert.ok(
    job.includes('cargo +"$msrv" check --locked --workspace'),
    'the declared minimum toolchain is checked beside stable',
  );
});

test('every third-party action is pinned to a commit', () => {
  const uses = CI_WORKFLOW.split('\n').filter((line) => line.trim().startsWith('uses:'));
  assert.ok(uses.length > 0);
  for (const line of uses) {
    assert.match(line, /@[0-9a-f]{40}\b/, `${line.trim()} is not pinned to a SHA`);
  }
});

test('rust job runs the workspace gate', () => {
  // The authoritative gate is the Rust workspace as a contributor runs it.
  assert.ok(CI_WORKFLOW.includes('cargo test -j 4 --workspace --locked'));
  assert.ok(CI_WORKFLOW.includes('cargo fmt --all -- --check'));
  assert.ok(
    CI_WORKFLOW.includes(
      'cargo clippy -j 4 --workspace --all-targets --locked -- -D warnings',
    ),
  );
});

test('the dedicated sandbox job proves containment instead of skipping', () => {
  const job = jobBlock(CI_WORKFLOW, 'sandbox');
  assert.ok(job.includes('runs-on: ubuntu-latest'));
  assert.ok(job.includes('apt-get install -y bubblewrap'));
  assert.ok(job.includes('kernel.apparmor_restrict_unprivileged_userns=0'));
  // The capability is proven before any test runs.
  const preflight = job.indexOf('bwrap --unshare-net --ro-bind / / --tmpfs /tmp -- /bin/true');
  const execTest = job.indexOf('cargo test -j 4 -p niki-exec --locked');
  assert.ok(preflight > 0 && execTest > preflight,
    'bubblewrap is verified before the restricted-profile test runs');
  assert.ok(job.includes('NIKI_REQUIRE_SANDBOX: "1"'),
    'a missing bubblewrap must fail the containment test, not skip it');
  assert.ok(job.includes('cargo test -j 4 -p niki-preview --locked'),
    'the preview tests run in the sandbox job');
  assert.ok(job.includes('grep -q \'^skipped: \''),
    'a skipped browser test fails the sandbox job');
  assert.ok(!job.includes('NIKI_PREVIEW_NO_SANDBOX'),
    'the sandbox job keeps the browser sandbox enabled');
});

test('success gate fails on any result but success', () => {
  // The aggregate must not pass on `cancelled`, `skipped`, or `failure`.
  const job = jobBlock(CI_WORKFLOW, 'ci_success');
  assert.deepEqual(listAt(job, 'needs', 4), ['rust', 'deny', 'platforms', 'sandbox']);
  assert.equal(valueAt(job, 'if', 4), 'always()');
  const run = literalAt(job, 'run', 8);
  assert.ok(run.includes('"$RUST_RESULT" != "success"'));
  assert.ok(run.includes('"$DENY_RESULT" != "success"'));
  assert.ok(run.includes('"$PLATFORMS_RESULT" != "success"'),
    'a failed platform job must fail the aggregate, not pass advisory');
  assert.ok(run.includes('"$SANDBOX_RESULT" != "success"'),
    'a failed sandbox job must fail the aggregate');
});

test('no job targets a removed package', () => {
  // The workflow names one product; a window into a removed tree would fail.
  const removed = [
    'libs/evals',
    'libs/acp',
    'libs/talon',
    'libs/partners',
  ];
  for (const directory of removed) {
    assert.ok(!CI_WORKFLOW.includes(directory), `${directory} is archived, not built`);
  }
});

test('every shipped platform runs the installed-binary turn', () => {
  // The archive is the deliverable: a platform that cannot prove one real
  // turn from its installed binary must not publish.
  const build = jobBlock(RELEASE_WORKFLOW, 'build');
  assert.ok(build.includes('Prove a real turn from the installed binary'));
  const smoke = build
    .slice(build.indexOf('Prove a real turn from the installed binary'))
    .split('\n- ');
  const step = smoke.find((part) => part.includes('Prove a real turn from the installed binary'));
  assert.ok(step, 'the smoke step exists');
  assert.ok(
    !step.includes("if: matrix.platform"),
    `the smoke step must run on every platform: ${step}`,
  );
  for (const platform of ['linux', 'macos', 'windows']) {
    assert.ok(
      build.includes(`platform: ${platform}`) || platform === 'linux' ?
        build.includes(`- os:`) : false,
      'the matrix names the platform',
    );
  }
});

function needsOf(jobText) {
  const flow = listAt(jobText, 'needs', 4);
  if (Array.isArray(flow)) return flow;
  const single = valueAt(jobText, 'needs', 4);
  return single ? [single] : [];
}

test('a failed platform build prevents publication', () => {
  // The release chain must be transitive: promotion only after hosted candidate
  // verification, which only runs after the draft stage, which only runs after
  // every platform build and every candidate gate.
  const build = jobBlock(RELEASE_WORKFLOW, 'build');
  const stage = jobBlock(RELEASE_WORKFLOW, 'stage');
  const candidate = jobBlock(RELEASE_WORKFLOW, 'verify-candidate');
  const publish = jobBlock(RELEASE_WORKFLOW, 'release');
  const post = jobBlock(RELEASE_WORKFLOW, 'post-publish');
  assert.deepEqual(
    new Set(needsOf(build)),
    new Set(['verify', 'deny', 'docs-site', 'site', 'platform-gates']),
  );
  assert.deepEqual(needsOf(stage), ['build']);
  assert.deepEqual(needsOf(candidate), ['stage']);
  assert.deepEqual(needsOf(publish), ['verify-candidate']);
  assert.deepEqual(needsOf(post), ['release']);
  for (const [id, job] of Object.entries({ build, stage, candidate, publish, post })) {
    assert.ok(!job.includes('if: always()'),
      `${id} must not run after a failure`);
  }
});

test('release verification runs the full Linux gate, deny and both site checks', () => {
  const verify = jobBlock(RELEASE_WORKFLOW, 'verify');
  assert.ok(verify.includes('cargo fmt --all -- --check'));
  assert.ok(verify.includes('cargo clippy -j 4 --workspace --all-targets --locked -- -D warnings'));
  assert.ok(verify.includes('cargo test -j 4 --workspace --locked --no-fail-fast'));
  assert.ok(verify.includes('cargo +"$msrv" check --locked --workspace'));
  assert.ok(verify.includes('node --test'));
  assert.ok(verify.includes('install/tests/install-sh.test.sh'));
  assert.ok(verify.includes('does not match rust/Cargo.toml'));
  assert.ok(verify.includes('points at ${tag_commit}, not ${GITHUB_SHA}'));
  assert.ok(verify.includes('apt-get install -y bubblewrap'));
  assert.ok(verify.includes('NIKI_REQUIRE_SANDBOX: "1"'));
  assert.ok(verify.includes('Preview browser with its own sandbox'));
  assert.ok(verify.includes('cargo test -j 4 -p niki-preview --locked'));
  assert.ok(verify.includes('grep -q \'^skipped: \''));

  const deny = jobBlock(RELEASE_WORKFLOW, 'deny');
  assert.ok(deny.includes('command: check'));
  assert.ok(deny.includes('arguments: --config rust/deny.toml'));
  assert.ok(!/^\s*continue-on-error:/m.test(RELEASE_WORKFLOW),
    'no release check may be advisory');

  const docs = jobBlock(RELEASE_WORKFLOW, 'docs-site');
  assert.ok(docs.includes('npm run check:brand'));
  assert.ok(docs.includes('npm run build'));
  const site = jobBlock(RELEASE_WORKFLOW, 'site');
  for (const script of ['bun run typecheck', 'bun run check:brand', 'bun run check:changelog', 'bun run check:version', 'bun run build']) {
    assert.ok(site.includes(script), `site release gate runs ${script}`);
  }
});

test('release platform gates run native candidate tests and installer tests', () => {
  const gates = jobBlock(RELEASE_WORKFLOW, 'platform-gates');
  assert.ok(gates.includes('os: macos-26'));
  assert.ok(gates.includes('os: macos-26-intel'));
  assert.ok(gates.includes('os: windows-latest'));
  assert.ok(gates.includes('cargo fmt --all -- --check'));
  assert.ok(gates.includes('cargo clippy -j 4 --workspace --all-targets --locked -- -D warnings'));
  assert.ok(gates.includes('cargo test -j 4 --workspace --locked --no-fail-fast'));
  assert.ok(gates.includes('cargo +"$msrv" check --locked --workspace'));
  assert.ok(gates.includes('install/tests/install-ps1.test.ps1'));
  assert.ok(gates.includes('shell: powershell'));
  assert.ok(gates.includes('shell: pwsh'));
});

test('release hashes files through stdin so Windows paths cannot escape the digest', () => {
  assert.ok(
    !/sha256sum\s+"\$/m.test(RELEASE_WORKFLOW),
    'sha256sum must not receive a path: GNU coreutils prefixes the digest with a backslash for Windows paths',
  );
  assert.ok(!/shasum -a 256\s+"\$/m.test(RELEASE_WORKFLOW));
  assert.ok(RELEASE_WORKFLOW.includes('sha256sum < "$binary_path"'));
  assert.ok(RELEASE_WORKFLOW.includes('sha256sum < "$1"'));
  assert.ok(RELEASE_WORKFLOW.includes('shasum -a 256 < "$1"'));
});

test('release stages a draft, verifies hosted assets, then promotes', () => {
  const stage = jobBlock(RELEASE_WORKFLOW, 'stage');
  assert.ok(stage.includes('draft: true'));
  assert.ok(stage.includes('target_commitish: ${{ github.sha }}'));
  assert.ok(stage.includes('fail_on_unmatched_files: true'));
  assert.ok(stage.includes('artifacts/SHA256SUMS'));
  assert.ok(stage.includes('actions/attest-build-provenance@'));

  const candidate = jobBlock(RELEASE_WORKFLOW, 'verify-candidate');
  assert.ok(candidate.includes('gh release download "v${VERSION}"'));
  assert.ok(candidate.includes('gh attestation verify "$dl/$subject"'));
  assert.ok(candidate.includes('--signer-workflow RavaniRoshan/niki/.github/workflows/niki-release.yml'));
  assert.ok(candidate.includes('--source-digest "$SOURCE_DIGEST"'));
  assert.ok(candidate.includes('--source-ref "$SOURCE_REF"'));
  assert.ok(candidate.includes('--deny-self-hosted-runners'));
  for (const os of ['ubuntu-latest', 'macos-26', 'macos-26-intel', 'windows-latest']) {
    assert.ok(candidate.includes(`os: ${os}`), `hosted candidate verified on ${os}`);
  }
  assert.ok(candidate.includes('if [ "$installed_hash" != "$archive_hash" ]'));

  const release = jobBlock(RELEASE_WORKFLOW, 'release');
  assert.ok(release.includes('gh api -X PATCH "$release_api" -f tag_name="v${VERSION}" -F draft=false'));
  assert.ok(!release.includes('gh release edit'));
  assert.ok(release.includes('if [ "$is_draft" != "true" ]'));
  // Draft releases are not reachable through /releases/tags/<tag>.
  assert.ok(release.includes('releases?per_page=100'));
  assert.ok(release.includes('and .draft == true) | .id'));
  assert.ok(release.includes('release_api="repos/${repo}/releases/${release_id}"'));
  assert.ok(!release.includes('releases/tags/v${VERSION}'));
});

test('release post-publish uses the documented install commands and public bytes', () => {
  const post = jobBlock(RELEASE_WORKFLOW, 'post-publish');
  assert.ok(post.includes('curl -fsSL https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.sh'));
  assert.ok(post.includes('| NIKI_VERSION="$VERSION" bash'));
  assert.ok(post.includes('$env:NIKI_VERSION = $env:VERSION'));
  assert.ok(post.includes('irm https://raw.githubusercontent.com/RavaniRoshan/niki/niki-agent/install/install.ps1 | iex'));
  assert.ok(post.includes('https://github.com/RavaniRoshan/niki/releases/download/v${VERSION}'));
  assert.ok(post.includes('gh attestation verify "$dl/$subject"'));
  assert.ok(post.includes('installed binary does not match the public archive'));
});

test('every workflow pins third-party actions to a commit', () => {
  const directory = path.join(ROOT, '.github', 'workflows');
  const workflows = fs.readdirSync(directory).filter((name) => name.endsWith('.yml'));
  assert.ok(workflows.length > 0);
  for (const name of workflows) {
    const text = readWorkflow(ROOT, name);
    for (const line of text.split('\n')) {
      if (!line.trim().startsWith('uses:')) continue;
      const ref = line.trim().replace(/^uses:\s*/, '').split(/\s+#/)[0].trim();
      if (ref.startsWith('./')) continue;
      assert.match(ref, /@[0-9a-f]{40}$/, `${name}: ${line.trim()} is not pinned to a SHA`);
    }
  }
});
