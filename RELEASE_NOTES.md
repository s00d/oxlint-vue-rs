**0.2.0** — editor support. oxlint-vue-rs now runs as a language server, with plugins for VS Code and JetBrains
IDEs.

- `oxlint-vue-rs --lsp`: problems in `.vue` files as you type, quick fixes, suggestions, fix all
  (`source.fixAll.oxlint-vue-rs`), re-lint on `.oxlintrc.json` changes. Works in any LSP editor.
- **VS Code** ([Marketplace](https://marketplace.visualstudio.com/items?itemName=s00d.oxlint-vue-rs), or
  `oxlint-vue-rs-0.2.0.vsix` below for Cursor and other forks) and **JetBrains** 2026.1.4+
  (`oxlint-vue-jetbrains-0.2.0.zip` below: *Settings | Plugins | ⚙ | Install Plugin from Disk*): one plugin for
  vue-rs, oxlint and oxfmt, each switchable; it finds the binaries in `node_modules` and says what to install when
  one is missing.
- `--stdin-filename <path>`; `-f json` includes `fix` and `suggestions` edits.
- Robustness: files over 512 KiB or nested deeper than 10 000 brackets are reported as not linted instead of
  overflowing the stack; fix text is capped at 32 MiB per file; 1 GiB worker stack.
- Performance: every rule is linear — quadratic scans removed from `attributes-order`, `this-in-template`,
  `no-use-computed-property-like-method`, `use-v-on-exact`, `html-indent` and the template scope analysis, among
  others.
- `no-implicit-coercion` shortens recommendations over 60 characters in the message.

Full list: [CHANGELOG.md](https://github.com/s00d/oxlint-vue-rs/blob/main/CHANGELOG.md).
