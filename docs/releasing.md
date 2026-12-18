# Releasing

Version lives in `Cargo.toml`; the npm packages and the editor plugins take it from there (`scripts/npm/pack.mjs`,
the release workflow). Tags have no `v` prefix (`0.1.0`).

## 1. Version, changelog, PR

- bump `version` in `Cargo.toml` (and `cargo update -p oxlint-vue-rs --offline` for `Cargo.lock`);
  `npm/package.json`, `editors/vscode/package.json` and `editors/jetbrains/gradle.properties` to the same version
  so local builds match;
- add the `CHANGELOG.md` entry; replace `RELEASE_NOTES.md` with this release's notes only (it is the GitHub release
  body; history lives in `CHANGELOG.md`);
- `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check && cargo publish --dry-run --locked`;
- open a PR, wait for green CI, merge.

## 2. Publish (Actions)

Actions → **release** → Run workflow on `main`:

| input | |
|---|---|
| `github_release` | GitHub release `X.Y.Z` (tag at the run's commit, body `RELEASE_NOTES.md`): the 8 platform binaries, the npm tarballs, `oxlint-vue-rs-X.Y.Z.vsix`, `oxlint-vue-jetbrains-X.Y.Z.zip`; an existing release gets its assets replaced |
| `crates_publish` | crates.io |
| `npm_publish` | npm: the 8 platform packages `@oxlint-vue-rs/<platform>` first, then `oxlint-vue-rs` |
| `vscode_publish` | VS Code Marketplace |
| `openvsx_publish` | Open VSX (Cursor, VSCodium, …) |
| `jetbrains_publish` | JetBrains Marketplace |

The run does not test (ci.yml does, release from a green `main`). It builds the binaries, the npm packages
(publint-checked) and both editor plugins every time; with every input off it is a dry run (all kept as workflow
artifacts). Each publish is its own job: one that fails does not stop the others or the GitHub release; re-run with
only that input checked. Versions already on crates.io / npm are skipped.

Credentials:

- **crates.io, npm, VS Code Marketplace** — trusted publishing (OIDC), no secrets. Configured once per package:
  crates.io → crate → Settings → Trusted Publishing (`s00d/oxlint-vue-rs`, `release.yml`, no environment); npmjs.com
  → each of the 9 packages → Settings → Trusted publisher (GitHub Actions, `release.yml`); the Marketplace
  publisher's OIDC policy (`VSCE_PAT` is only a fallback).
- **Open VSX** — the repository secret `OVSX_PAT` (an access token of the open-vsx.org account that owns namespace
  `s00d`).
- **JetBrains Marketplace** — the repository secret `JETBRAINS_TOKEN`. The plugin's first
  upload is done by hand on plugins.jetbrains.com.

Check: `npm view oxlint-vue-rs@X.Y.Z optionalDependencies`, then in an empty directory
`npm i -D oxlint oxlint-vue-rs && npx oxlint-vue-rs --version`; `cargo install oxlint-vue-rs --version X.Y.Z`.

## npm by hand (fallback)

```bash
npm login            # once
npm run publish:npm  # version from Cargo.toml; `-- X.Y.Z --dry-run` to check first; `--delay 60` for new names
```

`scripts/npm/publish.mjs` publishes the GitHub release's tarballs (platform packages first, the main package last),
skips versions already on npm and waits before a brand-new package name (npm's spam detection). Without
provenance (that needs CI).

A wrongly published version can be deprecated (`npm deprecate oxlint-vue-rs@X.Y.Z "…"`, `cargo yank`); npm
unpublishing is only possible within 72 hours and the version number can never be reused.
