# Oxlint Vue (oxlint-vue-rs + oxlint + oxfmt)

One extension for Vue projects on the oxc toolchain:

- **vue-rs** — eslint-plugin-vue rules from [oxlint-vue-rs](https://github.com/s00d/oxlint-vue-rs) in `.vue` files,
  via the project's `oxlint-vue-rs --lsp`: problems as you type, quick fixes, suggestions, fix all
  (`source.fixAll.oxlint-vue-rs`).
- **oxlint** — the project's `oxlint --lsp` (js/ts/jsx/tsx/mjs/cjs/mts/cts, vue, svelte, astro).
- **oxfmt** — the project's `oxfmt --lsp` as a document formatter.

Each engine turns on by itself when its binary is found in the project (`node_modules`), and can be forced on or
off. With this extension the separate oxc extension is not needed (do not run both: you would get every oxlint
problem twice).

![Problems and hover](https://raw.githubusercontent.com/s00d/oxlint-vue-rs/main/editors/vscode/images/1-problems.png)

![Quick fix](https://raw.githubusercontent.com/s00d/oxlint-vue-rs/main/editors/vscode/images/2-quick-fix.png)

![Status: what is installed and running](https://raw.githubusercontent.com/s00d/oxlint-vue-rs/main/editors/vscode/images/3-status.png)

## Fix and format on save

`source.fixAll.oxlint-vue-rs` applies every vue-rs fix as `oxlint-vue-rs --fix` does (until stable), as one undoable
edit; it also runs from the **Fix All** command (`editor.action.fixAll`) and the Source Action menu.

```jsonc
// .vscode/settings.json
{
  "editor.codeActionsOnSave": ["source.fixAll.oxc", "source.fixAll.oxlint-vue-rs"],
  "editor.defaultFormatter": "s00d.oxlint-vue-rs",
  "editor.formatOnSave": true
}
```

## Settings

| setting | default | |
|---|---|---|
| `oxlintVueRs.vueRs.enable` | `auto` | `auto` (on when the binary is found), `on`, `off` |
| `oxlintVueRs.vueRs.path` | | binary path (relative to the workspace folder); empty: `node_modules/oxlint-vue-rs`'s platform package, then `PATH` |
| `oxlintVueRs.oxlint.enable` | `auto` | |
| `oxlintVueRs.oxlint.path` | | a native executable or a JS file (run with Node); empty: `node_modules/oxlint` in the folder or above, up to the repository root (`.git`/`.hg`) |
| `oxlintVueRs.oxfmt.enable` | `auto` | |
| `oxlintVueRs.oxfmt.path` | | as `oxlint.path`, for `node_modules/oxfmt` |
| `oxlintVueRs.nodePath` | | Node for oxlint/oxfmt; empty: `node` on `PATH`, else VS Code's own (it cannot load `jsPlugins`). A real `node` / `node.exe` (a name on `PATH` or a path), not a `.cmd` shim |

A `*.path` may be a native executable, a JS file, or the project's `node_modules/.bin/<name>` (a symlink or a
`.cmd`/`.ps1`/sh shim): that is mapped to what it runs (the platform binary of oxlint-vue-rs, the JS file of
oxlint/oxfmt), so no shell is needed.

Changing a setting restarts only that engine (`nodePath`: all three). Installing or removing a package (`package.json`, a lockfile changes)
re-finds the binaries and restarts the engines whose binary changed; editing `.oxlintrc.json` (or a file it
`extends`) re-lints open `.vue` files without a restart. An engine whose binary is missing or is no language server
(e.g. an oxlint-vue-rs older than `--lsp`) is reported once and not restarted.

## Commands

- **Oxlint Vue: Restart** — re-find the binaries and restart all engines (e.g. after `npm install`).
- **Oxlint Vue: Show Output** — logs and errors (a broken config, a missing binary).
- **Oxlint Vue: Show Status** — each engine's state (running: the binary and the server's version; not found; failed:
  why; off) and what to do about each problem (the install command, the setting to set), with actions: copy the
  install command, open the settings, restart, show the output.

## Status

The **Oxlint Vue** item on the right of the status bar (shown for a `.vue` file or a file a running engine serves) is
a check mark when all is well and a warning sign when vue-rs is not found or an engine failed; its tooltip is the report,
a click runs **Show Status**. oxlint and oxfmt are optional: not found is not a warning.

When a `.vue` file is open and oxlint-vue-rs is not found (`vueRs.enable` = `auto`), one notification per session says
how to install it (`npm i -D oxlint-vue-rs`, `cargo install oxlint-vue-rs`, or `oxlintVueRs.vueRs.path`); **Don't show
again** turns it off for the workspace.

The extension runs project binaries, so it is disabled in untrusted workspaces.

## Development

```sh
cargo build                     # from the repository root: target/debug/oxlint-vue-rs, used by the tests
                                # (or OXLINT_VUE_RS_BIN=/path/to/oxlint-vue-rs npm test)
cd editors/vscode
npm install
npm run build && npm run typecheck
npm test                        # Linux/CI (xvfb-run npm test): downloads VS Code; installs oxlint/oxfmt into test/fixture-ox
npm run test:docker             # macOS/Windows: the same in Docker under xvfb, no VS Code window (Docker Desktop);
                                # builds the server inside; e.g. npm run test:docker -- --label oxc
npm run package                 # .vsix
```
