// The site prints a version in two places that are built without the Rust
// workspace on disk: the download page's fallback and the prerendered heads.
// Both read `src/shared/version.ts`, so a stale constant would put an old
// release on the front page and in the social card.
//
// This check holds those constants against the two sources that actually
// decide the version: the generated changelog (always committed inside
// `site/`) and, when the rest of the repository is present, `rust/Cargo.toml`.
//
// `PUBLISHED_VERSION` is the newest release tagged on GitHub. It must name a
// released changelog entry and must not be newer than the source version, so
// download links never point at an unpublished tag.

import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const read = (p) => (fs.existsSync(p) ? fs.readFileSync(p, 'utf8') : null);

function fail(message) {
  console.error(`check:version: ${message}`);
  process.exit(1);
}

function compareVersions(a, b) {
  const parse = (value) => {
    const [core, pre = ''] = value.split('-', 2);
    const nums = core.split('.').map((part) => Number(part) || 0);
    return { nums, pre };
  };
  const left = parse(a);
  const right = parse(b);
  for (let i = 0; i < 3; i += 1) {
    const diff = (left.nums[i] ?? 0) - (right.nums[i] ?? 0);
    if (diff !== 0) return diff;
  }
  if (left.pre === right.pre) return 0;
  if (left.pre === '') return 1;
  if (right.pre === '') return -1;
  return left.pre < right.pre ? -1 : 1;
}

const versionSource = read(path.join(ROOT, 'src', 'shared', 'version.ts')) ?? '';
const constant = versionSource.match(/^export const VERSION = '([^']+)'/m)?.[1];
if (!constant) fail('cannot read VERSION from src/shared/version.ts');
const published = versionSource.match(/^export const PUBLISHED_VERSION = '([^']+)'/m)?.[1];
if (!published) fail('cannot read PUBLISHED_VERSION from src/shared/version.ts');

const generated = read(path.join(ROOT, 'src', 'pages', 'changelog', 'changelog.generated.ts'));
if (!generated) fail('changelog.generated.ts is missing; run `bun run sync:changelog`');

const releases = generated
  .split(/\n  \{\n/)
  .slice(1)
  .map((block) => ({
    version: block.match(/"version": "([^"]+)"/)?.[1],
    unreleased: /"unreleased": true/.test(block),
  }))
  .filter((entry) => entry.version && !entry.unreleased);
const release = releases[0];
if (!release) fail('the generated changelog has no released version');

if (!releases.some((entry) => entry.version === published)) {
  fail(`PUBLISHED_VERSION ${published} is not a released entry in the generated changelog`);
}
if (compareVersions(published, constant) > 0) {
  fail(`PUBLISHED_VERSION ${published} is newer than the source version ${constant}`);
}

const manifest = read(path.join(ROOT, '..', 'rust', 'Cargo.toml'))?.match(
  /^version = "([^"]+)"/m,
)?.[1];

const rows = [
  ['src/shared/version.ts', constant],
  ['changelog (newest release)', release.version],
  ...(manifest ? [['rust/Cargo.toml', manifest]] : []),
  ['published release', published],
];
for (const [source, version] of rows) console.log(`  ${version.padEnd(12)} ${source}`);

const stale = rows.filter(
  ([source, version]) => source !== 'published release' && version !== release.version,
);
if (stale.length > 0) {
  fail(
    `${stale.map(([source, v]) => `${source} says ${v}`).join(', ')}; the release is ${release.version}. ` +
      `Set VERSION in src/shared/version.ts to ${release.version}.`,
  );
}

console.log(`check:version: ${constant} agrees across ${rows.length - 1} sources; published ${published}.`);
