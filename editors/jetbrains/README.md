# Oxlint Vue for JetBrains IDEs

One plugin for PhpStorm, WebStorm and IntelliJ IDEA Ultimate (2026.1.4+): problems and quick fixes from
**oxlint-vue-rs** in `.vue` files, **oxlint** diagnostics and code actions, **oxfmt** formatting.
Install it instead of the separate oxc plugin; the oxlint-vue-rs server does not run oxlint (no double
diagnostics).

![Problems](images/1-editor.png)

![Quick fix](images/2-quick-fix.png)

![Settings and status](images/3-settings.png)

| engine | how | files |
|---|---|---|
| vue-rs | `oxlint-vue-rs --lsp` (platform LSP: diagnostics + code actions only; one server per project) | `.vue` |
| oxlint | `node node_modules/oxlint/bin/oxlint --lsp` (platform LSP: diagnostics + code actions only) | js jsx ts tsx mjs cjs mts cts vue svelte astro |
| oxfmt | `node node_modules/oxfmt/bin/oxfmt --lsp` (platform LSP: formatting only, replaces the IDE formatter for these files) | js ts jsx tsx json css scss less md yaml toml html vue graphql |

vue-rs actions (Alt+Enter): on a problem `Fix: …` (the rule's fix) and one per suggestion; anywhere in the
file `Fix all vue-rs problems` (the server's `source.fixAll.oxlint-vue-rs`: the `oxlint-vue-rs --fix` result).
The platform's LSP API (2026.1.4) has no code-action-on-save hook (the only code action kind it requests by
itself is `source.organizeImports`, for Optimize Imports), so fix all does not run on save: use Alt+Enter.

## Settings

*Settings | Languages & Frameworks | Oxlint Vue*: a checkbox per engine (shared: `.idea/oxlintVue.xml`) and a
binary path per engine plus the Node.js used for oxlint / oxfmt (per user: `.idea/workspace.xml`, not committed;
a relative path is against the project dir). Each engine is on by default and runs only when found.
An empty path means: `node_modules` in the project dir or a parent up to the repository root (the first with a
`.git` directory or `.hg`; outside a repo the project dir only), then PATH for `oxlint-vue-rs` (on Windows also
npm's `oxlint-vue-rs.cmd`). A package manager's shim (`node_modules/.bin/<tool>[.cmd|.ps1]`, npm's global
`<tool>.cmd`) is never run itself: it is mapped to the native `oxlint-vue-rs` binary of its platform package, or
to oxlint / oxfmt's JS entry run with Node.
oxlint / oxfmt need Node.js `^20.19 || >=22.12`; set the Node.js path if `node` is not on your login shell's PATH. Nothing runs in an untrusted project. The servers
watch their config files themselves (a `.oxlintrc.json` change re-lints the open files). Applying the settings
restarts the servers whose settings changed (the Node.js path counts for every engine) and any server that died.
A server that dies is reported once; Apply or *Restart Oxlint Vue Servers* (Find Action) starts it again.

**Is it installed?** The *Status* block at the top of the page shows, per engine, the file found and its
`--version` output, or what is wrong (`not found`, `not usable: <path> (no such file | a directory | …)`, Node.js
missing or too old) with the fix: `npm i -D oxlint-vue-rs` in the project or `cargo install oxlint-vue-rs`;
`npm i -D oxlint` / `npm i -D oxfmt`; a Node.js `^20.19 || >=22.12` path. *Check Again* re-checks with the fields
as typed, before Apply. When vue-rs is on and `oxlint-vue-rs` is not found, opening a `.vue` file shows one
balloon per project session with the fix, *Open settings* and *Don't show again* (per user, in
`.idea/workspace.xml`). oxlint / oxfmt are optional: no balloon, status only.

## Build and test

```sh
cargo build                     # at the repo root: the tests use target/debug/oxlint-vue-rs
cd editors/jetbrains
./gradlew build verifyPlugin    # build/distributions/*.zip; tests need npm (oxlint/oxfmt go into build/lsp-fixture)
                                # another binary: -Poxlintvue.binary=<path>
./gradlew runIde                # a sandbox IDE with the plugin
```

The tests run the real `oxlint-vue-rs --lsp`, `oxlint --lsp` and `oxfmt --lsp`; the vue-rs CLI on the same file
is the oracle for ranges, fixes and fix all. The Vue.js plugin cannot start in the test sandbox, so `.vue` is
plain text there (the server needs only the text). Checked by hand in a real IDE: open a `.vue` file with a
problem: a highlight, Alt+Enter shows the fixes; turn vue-rs off in the settings: the highlights go away.
