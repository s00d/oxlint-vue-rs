# Mutation testing

## Method

[cargo-mutants](https://mutants.rs) changes the code one small edit at a time (replace a function body with a
default value, flip a comparison, delete a `!`, swap `&&`/`||`, …) and runs the tests against each mutant. A
mutant the tests still pass on ("missed") marks logic no test pins down.

```bash
cargo install cargo-mutants --locked
CARGO_BUILD_JOBS=4 TMPDIR=$PWD/target/mutants/tmp cargo mutants --file src/config.rs \
  --output target/mutants/config -- -E 'test(/^(model_project|config|cli)::/)'
```

Pass only the tests that reach the mutated code (all tests are modules of one binary, `tests/it`, so a nextest
filter picks them). `.cargo/mutants.toml` runs them in the `mutants` nextest profile: 4 threads and 10 s per test,
because a mutant can loop and allocate without bound. Keep output and the tree copy under `target/`, and run one
`cargo mutants` at a time.

Mutants are a map of weak spots, not a score: a missed mutant that shows a real gap is closed by extending a model
or a story (never a one-function test); one no input can observe is noted below or in `exclude_re`. Results are in
`<output>/mutants.out/` (`missed.txt`, `caught.txt`, `timeout.txt`, `unviable.txt`).

## Results

Shared infrastructure, cargo-mutants 27.1, tests `--lib --test cli --test directives --test upstream`
(timeouts count as caught — the mutant hung):

| run | scope | mutants | caught | timeout | missed | unviable | score |
|---|---|---:|---:|---:|---:|---:|---:|
| 1 | `lib.rs`, `config.rs`, `directives.rs` | 314 | 192 | 20 | 84 | 18 | 72% |
| 2 | `config.rs`, `directives.rs` after new tests | 239 | 168 | 20 | 39 | 12 | 83% |

Run 1's survivors drove new tests: severity spellings and rule-setting arrays, `jsPlugins` alias detection,
`extends` chains / settings merge / recursion limit, JSONC comments, disable/enable/`-line`/`-next-line` ranges and
template directives; after run 2, exact JSONC end-of-input edges.

Run 3 (2026-11, after the tests became CLI scenarios and models, `tests/README.md`): `config.rs` against
`model_project` / `config` / `cli`. Its survivors were closed in the models, not with unit tests: JSONC noise
with escaped quotes before comment-like text, comments holding `/` and `*`, multi-line arrays, comments after a
trailing comma, 2/3/4-byte characters back to back, several `overrides.files` globs; stories for cut-off config
files and the `extends` depth limit (17 deep works, 18 does not); `vue-rs/` directives are inert under an alias.

Remaining survivors, reviewed:

- `lib.rs` `guess_script_lang` and the `ts`/`tsx`/`jsx` arms after it: equivalent — the guess only avoids a second
  parse of the template; a wrong guess re-parses with the right language, so results do not change.
- `config.rs` `Config::load` / `Config::empty` field `settings`: no rule reads shared settings yet
  (`settings["vue-rs"].rules` is parsed separately). cargo-mutants 27.1 does not apply `exclude_re` to
  "delete field" mutants, so these stay listed as missed.
- `config.rs` `merge_file` `depth > 16` → `== 16`: the depth grows by exactly 1 (excluded in `.cargo/mutants.toml`).
- `directives.rs` comparisons on sweep restarts (`filter`): the restart path only runs for out-of-order diagnostics,
  which `lint_source` never produces (it sorts them).
- `strip_jsonc` `len.min(b.len() - i)`: a `&str` holds whole UTF-8 sequences, the bound never applies (excluded).

Rules (`src/rules/*`, ~5000 mutants, roughly 40 machine-hours at this test cost) were not mutation-tested. Their
behaviour is pinned instead by the 6839 replayed eslint-plugin-vue cases, ~101 000 differential comparisons against
ESLint over option combinations and source mutations (final audit), and exact output on 151 548 problems in real
projects (see [compatibility.md](compatibility.md)).
