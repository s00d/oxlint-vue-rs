# Tests

Behaviour is tested the way users run the tool: through the CLI binary on a temp project
(`tests/it/common`). The library is only an oracle (`tests/fixcheck` parses fix output).

All test files are modules of one test binary, `tests/it/main.rs`: the crate and oxc are linked
once, not once per file. Dependencies are built optimized in the dev profile (`Cargo.toml`), so the
corpus tests are fast in debug too. Run one area with `cargo nextest run -E 'test(/^cli::/)'`.

| File | Kind | What |
|---|---|---|
| `model_project.rs` | model (proptest) | Random action sequences on a project: files in many dirs, root rules in every severity spelling, `overrides` globs, gitignore `ignorePatterns`, a nested config, invalid settings, JSONC noise (comments, trailing commas, EOF comment); runs with paths, `-D`/`-A`, `--disable-nested-config`, `--max-warnings 0`, `--fix`. The model predicts every report (file, rule, severity), the exit code and file contents after `--fix`. |
| `model_directives.rs` | model (proptest) | Random `<script>` / `<template>` files of reporting lines and disable comments (block, line, next-line, enable; all rules, `vue/`, `vue-rs/`, other rule, other plugin, lists; `-- why`; `eslint-` / `oxlint-`), with and without `--no-inline-config`. The model predicts the reported lines. |
| `model_lsp_text.rs` | model (proptest) | LSP text geometry on random text (ASCII, Cyrillic, emoji, `\n` / `\r\n` / `\r`, BOM): offset → position (UTF-8 / UTF-16) is the model's and round-trips; the minimal edit applied gives the new text and never splits a character or CRLF. |
| `fix_safety.rs` | stories | What `--fix` must not break: rendered whitespace, attribute values, Vue compile rules, comments, line endings, convergence. Every fix step checks the fix invariants and that a second `--fix` is a no-op. |
| `eslint_parity.rs` | stories | Report positions and syntax as ESLint + eslint-plugin-vue give them. |
| `component_analysis.rs` | stories | Declared / defined / used properties, refs, props. |
| `directives.rs` | stories | Template directive forms, descriptions, unused-directive reports. |
| `cli.rs` | stories | Paths, file handling of `--fix`, formats, broken input, `--stdin-filename`, JSON fix / suggestion edits. |
| `lsp.rs` | stories | Language server (`Server` driven directly; CLI JSON / `--fix` as oracle): diagnostics in UTF-8 / UTF-16, coalesced changes, quick fixes, suggestions, fix all, stale versions, config changes, broken config, ignores, close; stdio: open, shutdown / exit, stdin EOF. |
| `config.rs` | stories | Plugin aliases, `extends`, misnamed keys, settings rules, JS configs. |
| `oxlint.rs` | stories | Running next to oxlint (fake binary). |
| `presets.rs` | stories | Shipped presets. |
| `upstream.rs`, `parser_fixtures.rs` | corpus | Every eslint-plugin-vue test case / vue-eslint-parser fixture. |
| `fix_corpus.rs` | corpus | Fix invariants of every rule on every upstream input, alone and all together. |
| `robustness.rs` | corpus | No rule panics on any input, whole or cut. |

Rules: one story per test with a Given / When / Then doc comment; compare report positions, rule
ids, exit codes and file contents, not message texts; a new regression is a new step or story, never a
one-function test.

Per-test timeouts: `.config/nextest.toml` (`cargo nextest run`).

## Inventory (rewrite of 2026-11)

Every behaviour of the previous tests and where it is checked now.

| Old test | Behaviour | Now |
|---|---|---|
| `cli::overrides_and_ignores_relative_to_config` | overrides/ignores for `.`, no args, `-c`, subdir cwd | `model_project` (no args, `.`); `cli::config_paths_are_relative_to_the_config_file` (`-c`, cwd) |
| `cli::nested_configs_and_gitignore_patterns` | nearest config wins, gitignore patterns, `--disable-nested-config` | `model_project` |
| `cli::missing_path_and_no_files` | missing path exit 2, no files exit 1 | `model_project` (exit codes; message texts no longer compared) |
| `cli::aliases_dedup_and_fix_keeps_permissions`, `config::absolute_is_lexical` | one file under several spellings, atomic write, permissions | `cli::one_file_under_many_spellings` (adds `sub/../a.vue`) |
| `cli::script_parse_error_is_fatal` | fatal parsing error | `cli::script_parse_error_is_one_fatal_report` |
| `cli::deep_nesting_does_not_abort` | no stack overflow | `cli::deep_nesting_does_not_abort` |
| `cli::bom_is_stripped_and_restored` | BOM | `cli::bom_is_stripped_and_restored` |
| `cli::fix_runs_until_stable` | > 10 passes, BOM + CRLF | `cli::fix_runs_until_stable` (adds clean re-lint) |
| `cli::sfc_lines_break_on_lf_only` | LF-only lines in SFC | `eslint_parity::sfc_lines_break_on_lf_only` |
| `cli::directive_comments` | description separators, multi-line, JS comments in template | `directives::directive_descriptions_and_comment_forms` |
| `cli::github_format_escapes_and_unknown_format` | github escaping, unknown format | `cli::github_annotations_and_unknown_format` |
| `cli::with_oxlint_*`, `oxlint_*` (4) | oxlint integration | `oxlint.rs` |
| `cli::presets_*` (2) | presets | `presets.rs` (adds a Vue 2 preset run) |
| `cli::js_config_without_json_config` | JS config warning | `config::js_config_without_json_config` |
| `cli::misnamed_and_unknown_rule_warnings`, `cli::rules_from_settings`, `config::misnamed_vue_keys_and_settings_rules` | misnamed keys, unknown rules, settings rules | `config::misnamed_unknown_and_settings_rules` |
| `cli::fix_skips_read_only_files` | read-only file | `cli::fix_skips_read_only_files` |
| `cli::closed_stdout_exits_quietly` | EPIPE | `cli::closed_stdout_exits_quietly` |
| `config::severities` | severity spellings, invalid values | `model_project` (all spellings, array form, `3` / `"loud"` / `[]`) |
| `config::plugin_alias_detection` | alias prefix, path / string specifiers, other plugins | `config::plugin_alias_is_the_rule_prefix` (adds an alias directive) |
| `config::extends_chain_settings_and_depth`, `config::missing_extends_is_an_error` | extends order, settings merge, loop, missing file | `config::extends_chain` |
| `config::jsonc*` (4) | comments, trailing commas, comment text in strings, non-ASCII, EOF comment | `model_project` JSONC noise (incl. escaped quotes before comment-like text); `config::broken_config_files_are_errors` (cut-off files, stray `/`, open comment at EOF accepted) |
| `config::globs` | override glob matrix | `model_project` (same patterns) |
| `config::ignore_patterns_are_gitignore` | gitignore semantics | `model_project` |
| `directives::*` (3), `src/directives.rs::parses` | script line / next-line / block / enable, prefixes, other plugin / rule | `model_directives`. Dropped: template comments with `template_directives: false` (library-only ESLint mode, not reachable from the CLI) |
| `comment_directive::*` (2) | directive parsing positions, unused reports | `directives::template_directives_and_unused_directive_reports` (positions of unused reports) |
| `fixes::*` (24 regressions) | fix regressions | `fix_safety.rs` (same inputs and outputs, now with invariants and re-fix) |
| `fixes::every_fix_on_upstream_inputs` | fix corpus | `fix_corpus.rs` |
| `regressions::*` (20) | ESLint-verified positions | `eslint_parity.rs`, `component_analysis.rs`, `fix_safety.rs` |
| `src/utils/{casing,regexp,esquery,tpl_valid}`, `src/parser/script.rs`, rule helpers (`sort_keys`, `no_unsupported_features`, `prefer_template`, `object_shorthand`, `no_duplicate_class_names`, `static_class_names_order`, `no_loss_of_precision`) | helper functions | through the rules using them: `upstream.rs` corpus, `eslint_parity` (esquery), `fix_safety` (class dedupe) |
| `upstream`, `parser_fixtures`, `robustness` | corpus | unchanged |
