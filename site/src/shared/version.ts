// Two versions matter to the site:
//
// - VERSION is the version in the source tree. It matches rust/Cargo.toml and
//   the newest changelog entry; the prerendered metadata uses it.
// - PUBLISHED_VERSION is the newest release actually tagged on GitHub. The
//   download page and installer instructions use it, because GitHub release
//   links exist only for published tags. Move it when a release is tagged.
//
// `scripts/prerender.mjs` reads VERSION with a regex, so keep the literal shape
// `VERSION = '<version>'`. `bun run check:version` fails when either constant
// drifts from its source.
export const VERSION = '2.11.0-beta.2';
export const PUBLISHED_VERSION = '2.11.0-beta.2';
