**0.2.1** — fix for oxlint's `jsPlugins` in VS Code.

- VS Code: oxlint no longer fails with "Failed to load JS plugin" when `.oxlintrc.json` has `jsPlugins` (VS Code's
  own Node, Electron, cannot load JS plugins). With `oxlintVueRs.nodePath` empty, oxlint and oxfmt now run on
  `node` from `PATH`; VS Code's Node is only the fallback.
- The VS Code extension is now on [Open VSX](https://open-vsx.org/extension/s00d/oxlint-vue-rs) too (Cursor,
  VSCodium and other forks).
- Marketplace pages: a full description and screenshots for the VS Code extension and the JetBrains plugin.

Full list: [CHANGELOG.md](https://github.com/s00d/oxlint-vue-rs/blob/main/CHANGELOG.md).
