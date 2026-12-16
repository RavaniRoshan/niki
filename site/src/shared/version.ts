// The version the site falls back to when the generated changelog has no
// release entry. `rust/Cargo.toml` stays authoritative for the binary; this
// constant keeps the download page and the prerendered metadata in step when
// the site is built without the rest of the repository on disk.
//
// `scripts/prerender.mjs` reads the literal with a regex, so keep the shape
// `VERSION = '<version>'`. `bun run check:version` fails when it drifts from
// the changelog or the manifest.
export const VERSION = '2.11.0-beta.1';
