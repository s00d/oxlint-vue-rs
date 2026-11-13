//! Model test: a project driven through the CLI. proptest generates a sequence of user actions —
//! add files in various directories, set rules in the root config (every severity spelling), add
//! `overrides` and gitignore-style `ignorePatterns`, add a nested config, break the config, run the
//! linter with paths and `-D` / `-A` / `--disable-nested-config` / `--max-warnings 0`, run `--fix`.
//! A small model keeps the same project and predicts, for every run, the exact set of
//! (file, rule, severity) reports, the exit code and, after `--fix`, every file's content.
//! On failure proptest shrinks the sequence to the shortest one that disagrees and prints it.

use crate::common::*;

use std::collections::BTreeMap;

use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rule {
    VFor,
    Bare,
    SelfClose,
}

impl Rule {
    fn name(self) -> &'static str {
        match self {
            Rule::VFor => "require-v-for-key",
            Rule::Bare => "no-bare-strings-in-template",
            Rule::SelfClose => "html-self-closing",
        }
    }
}

/// What a file violates (exactly one rule, or none).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Bad(Rule),
    Good,
}

impl Kind {
    fn text(self) -> &'static str {
        match self {
            Kind::Bad(Rule::VFor) => "<template>\n  <div v-for=\"x in y\" />\n</template>\n",
            Kind::Bad(Rule::Bare) => "<template><p>hi</p></template>\n",
            Kind::Bad(Rule::SelfClose) => "<template><div></div></template>\n",
            Kind::Good => "<template><div /></template>\n",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Sev {
    Off,
    Warn,
    Error,
}

/// A severity as the user may spell it in the config.
#[derive(Debug, Clone)]
struct Spelled(Sev, Value);

fn spelled() -> impl Strategy<Value = Spelled> {
    let one = prop_oneof![
        Just(Spelled(Sev::Off, json!("off"))),
        Just(Spelled(Sev::Off, json!("allow"))),
        Just(Spelled(Sev::Off, json!(0))),
        Just(Spelled(Sev::Warn, json!("warn"))),
        Just(Spelled(Sev::Warn, json!(1))),
        Just(Spelled(Sev::Error, json!("error"))),
        Just(Spelled(Sev::Error, json!("deny"))),
        Just(Spelled(Sev::Error, json!(2))),
    ];
    (one, any::<bool>())
        .prop_map(|(Spelled(s, v), array)| Spelled(s, if array { json!([v]) } else { v }))
}

fn rule() -> impl Strategy<Value = Rule> {
    prop_oneof![Just(Rule::VFor), Just(Rule::Bare), Just(Rule::SelfClose)]
}

const DIRS: [&str; 8] = [
    "",
    "src",
    "src/components",
    "build",
    "x/build",
    "gen",
    "gen/keep",
    "sub",
];
const GLOBS: [&str; 13] = [
    "**/*.vue",
    "*.vue",
    "src/**",
    "./src/**",
    "src/*.vue",
    "src/*.{vue,ts}",
    "src/[c]omponents/*",
    "sub/**",
    "gen/**",
    "**/keep/**",
    "f0.vue",
    // Match nothing: no leading `/`, a directory name alone is not a file.
    "/src/**",
    "src",
];
/// Invalid rule settings: the whole config is rejected.
const INVALID: [&str; 3] = ["3", "\"loud\"", "[]"];
const IGNORES: [&str; 4] = ["/build", "build/", "gen/**", "!gen/keep/**"];
const PATHS: [Option<&str>; 5] = [None, Some("."), Some("src"), Some("sub"), Some("gen")];

#[derive(Debug, Clone)]
enum Action {
    Write {
        dir: usize,
        kind: Kind,
    },
    RootRule(Rule, Spelled),
    Override {
        /// `files`: a list, any match applies the override.
        globs: Vec<usize>,
        rule: Rule,
        sev: Spelled,
    },
    Ignore(usize),
    NestedRule(Rule, Spelled),
    /// Put an invalid rule setting (`INVALID`) in the root config, or remove it.
    Invalid(Option<usize>),
    Lint {
        path: usize,
        /// `-D rule` (true) / `-A rule` (false).
        flag: Option<(bool, Rule)>,
        no_nested: bool,
        max_warnings0: bool,
    },
    Fix {
        path: usize,
    },
}

fn write() -> impl Strategy<Value = Action> {
    let kind = prop_oneof![3 => rule().prop_map(Kind::Bad), 1 => Just(Kind::Good)];
    (0..DIRS.len(), kind).prop_map(|(dir, kind)| Action::Write { dir, kind })
}

fn action() -> impl Strategy<Value = Action> {
    prop_oneof![
        3 => write(),
        3 => (rule(), spelled()).prop_map(|(r, s)| Action::RootRule(r, s)),
        2 => (proptest::collection::vec(0..GLOBS.len(), 1..4), rule(), spelled())
            .prop_map(|(globs, rule, sev)| Action::Override { globs, rule, sev }),
        2 => (0..IGNORES.len()).prop_map(Action::Ignore),
        2 => (rule(), spelled()).prop_map(|(r, s)| Action::NestedRule(r, s)),
        1 => (0..INVALID.len()).prop_map(|i| Action::Invalid(Some(i))),
        2 => Just(Action::Invalid(None)),
        4 => (
            0..PATHS.len(),
            proptest::option::of((any::<bool>(), rule())),
            any::<bool>(),
            any::<bool>()
        )
            .prop_map(|(path, flag, no_nested, max_warnings0)| Action::Lint {
                path,
                flag,
                no_nested,
                max_warnings0
            }),
        2 => (0..PATHS.len()).prop_map(|path| Action::Fix { path }),
    ]
}

/// The reference project.
#[derive(Default)]
struct Model {
    /// path → kind
    files: BTreeMap<String, Kind>,
    root: Vec<(Rule, Spelled)>,
    overrides: Vec<(Vec<usize>, Rule, Spelled)>,
    ignores: Vec<usize>,
    /// `sub/.oxlintrc.json`, when written.
    nested: Option<Vec<(Rule, Spelled)>>,
    invalid: Option<usize>,
    next: usize,
    /// Drives the JSONC noise in the written configs.
    noise: Vec<u8>,
}

fn under(p: &str, dir: &str) -> bool {
    p.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// oxlint `overrides.files` semantics: a pattern without `/` matches the base name at any depth.
fn glob_matches(g: &str, p: &str) -> bool {
    let direct = |dir: &str| p.strip_prefix(dir).is_some_and(|r| !r.contains('/'));
    match g {
        "**/*.vue" | "*.vue" => p.ends_with(".vue"),
        "src/*.vue" | "src/*.{vue,ts}" => direct("src/"),
        "src/[c]omponents/*" => direct("src/components/"),
        "**/keep/**" => p.starts_with("keep/") || p.contains("/keep/"),
        "f0.vue" => p == "f0.vue" || p.ends_with("/f0.vue"),
        "/src/**" | "src" => false,
        dir_all => under(p, dir_all.trim_start_matches("./").trim_end_matches("/**")),
    }
}

fn ignore_matches(i: &str, p: &str) -> Option<bool> {
    let hit = match i.trim_start_matches('!') {
        "/build" => under(p, "build"),
        "build/" => under(p, "build") || p.contains("/build/"),
        "gen/**" => under(p, "gen"),
        "gen/keep/**" => under(p, "gen/keep"),
        _ => unreachable!(),
    };
    hit.then_some(!i.starts_with('!'))
}

/// Last setting of each rule wins.
fn apply(rules: &mut BTreeMap<Rule, Sev>, list: &[(Rule, Spelled)]) {
    for (r, s) in list {
        rules.insert(*r, s.0);
    }
}

impl Model {
    fn ignored(&self, p: &str) -> bool {
        let mut out = false;
        for &i in &self.ignores {
            if let Some(v) = ignore_matches(IGNORES[i], p) {
                out = v;
            }
        }
        out
    }

    fn dir_exists(&self, d: &str) -> bool {
        d == "." || self.files.keys().any(|p| under(p, d)) || (d == "sub" && self.nested.is_some())
    }

    fn in_scope(&self, p: &str, path: Option<&str>) -> bool {
        match path {
            None | Some(".") => true,
            Some(d) => under(p, d),
        }
    }

    fn effective(
        &self,
        p: &str,
        flag: Option<(bool, Rule)>,
        no_nested: bool,
    ) -> BTreeMap<Rule, Sev> {
        let mut rules = BTreeMap::new();
        match &self.nested {
            Some(n) if under(p, "sub") && !no_nested => apply(&mut rules, n),
            _ => {
                apply(&mut rules, &self.root);
                for (g, r, s) in &self.overrides {
                    if g.iter().any(|g| glob_matches(GLOBS[*g], p)) {
                        rules.insert(*r, s.0);
                    }
                }
            }
        }
        if let Some((deny, r)) = flag {
            rules.insert(r, if deny { Sev::Error } else { Sev::Off });
        }
        rules
    }

    /// (exit code, reports) of a lint run; reports as `(file, rule, error)`.
    fn lint(
        &self,
        path: Option<&str>,
        flag: Option<(bool, Rule)>,
        no_nested: bool,
        max_warnings0: bool,
    ) -> (i32, Vec<(String, String, bool)>) {
        if self.invalid.is_some() {
            return (2, Vec::new());
        }
        if let Some(d) = path
            && !self.dir_exists(d)
        {
            return (2, Vec::new());
        }
        let files: Vec<(&String, &Kind)> = self
            .files
            .iter()
            .filter(|(p, _)| self.in_scope(p, path) && !self.ignored(p))
            .collect();
        if files.is_empty() {
            return (1, Vec::new());
        }
        let mut reports = Vec::new();
        for (p, k) in files {
            if let Kind::Bad(r) = k {
                match self.effective(p, flag, no_nested).get(r) {
                    Some(Sev::Warn) => {
                        reports.push((p.clone(), format!("vue-rs/{}", r.name()), false))
                    }
                    Some(Sev::Error) => {
                        reports.push((p.clone(), format!("vue-rs/{}", r.name()), true))
                    }
                    _ => {}
                }
            }
        }
        reports.sort();
        let errors = reports.iter().any(|r| r.2);
        let warnings = reports.iter().any(|r| !r.2);
        (i32::from(errors || (max_warnings0 && warnings)), reports)
    }

    fn rules_json(list: &[(Rule, Spelled)], invalid: Option<usize>) -> Value {
        let mut m = serde_json::Map::new();
        for (r, s) in list {
            m.insert(format!("vue-rs/{}", r.name()), s.1.clone());
        }
        if let Some(i) = invalid {
            m.insert(
                "vue-rs/html-quotes".into(),
                serde_json::from_str(INVALID[i]).unwrap(),
            );
        }
        Value::Object(m)
    }

    fn write_configs(&self, p: &Project) {
        let overrides: Vec<Value> = self
            .overrides
            .iter()
            .map(|(g, r, s)| {
                let files: Vec<&str> = g.iter().map(|g| GLOBS[*g]).collect();
                json!({ "files": files, "rules": { format!("vue-rs/{}", r.name()): s.1 } })
            })
            .collect();
        let ignores: Vec<&str> = self.ignores.iter().map(|&i| IGNORES[i]).collect();
        let root = json!({
            // Comment-like text inside strings is not a comment.
            // Comment-like text after escapes too (a missed `\"` would end the string early), and 2-, 3-
            // and 4-byte characters back to back outside comments (a wrong length cuts the next one).
            "$schema": "./x // y \" // q /* z */ \\\" /* é→é😀é */ .json",
            "rules": Model::rules_json(&self.root, self.invalid),
            "overrides": overrides,
            "ignorePatterns": ignores,
        });
        let mut noise = self.noise.iter().copied().cycle();
        p.file(".oxlintrc.json", &jsonc(&root, &mut noise, 0));
        if let Some(n) = &self.nested {
            let nested = json!({ "rules": Model::rules_json(n, None) });
            p.file("sub/.oxlintrc.json", &jsonc(&nested, &mut noise, 0));
        }
    }
}

/// Configs are JSONC: render `v` with comments (block, line, empty, non-ASCII) and trailing commas
/// where `noise` says, and maybe a comment without a final newline at the end of the file.
fn jsonc(v: &Value, noise: &mut impl Iterator<Item = u8>, depth: usize) -> String {
    const COMMENTS: [&str; 9] = [
        "",
        "/* c */",
        "// line\n",
        "/**/",
        "/* © → */",
        "/* a *//* b */",
        "/* a/b * c */",
        "/*** x **/",
        "/* é // not a line comment */",
    ];
    fn pick(noise: &mut impl Iterator<Item = u8>) -> String {
        COMMENTS[usize::from(noise.next().unwrap_or(0)) % COMMENTS.len()].to_string()
    }
    let pad = "  ".repeat(depth + 1);
    let out = match v {
        Value::Object(m) if !m.is_empty() => {
            let mut s = "{\n".to_string();
            let n = m.len();
            for (i, (k, v)) in m.iter().enumerate() {
                let (c1, c2) = (pick(noise), pick(noise));
                // The last entry may get a trailing comma, maybe followed by a comment before `}`.
                let comma = if i + 1 < n {
                    ",".to_string()
                } else if pick(noise).is_empty() {
                    String::new()
                } else {
                    format!(",{}", pick(noise))
                };
                let val = jsonc(v, noise, depth + 1);
                s += &format!("{pad}{c1}{}:{c2} {val}{comma}\n", Value::String(k.clone()));
            }
            s + &"  ".repeat(depth) + "}"
        }
        Value::Array(a) if !a.is_empty() => {
            let items: Vec<String> = a.iter().map(|x| jsonc(x, noise, depth + 1)).collect();
            // A trailing comma, maybe followed by a comment before `]`.
            let trailing = match pick(noise) {
                c if c.is_empty() => String::new(),
                c => format!(", {c}"),
            };
            if noise.next().unwrap_or(0).is_multiple_of(2) {
                format!("[{}{trailing}]", items.join(", "))
            } else {
                // One item per line, `]` on its own line.
                let close = "  ".repeat(depth);
                format!(
                    "[\n{pad}{}{trailing}\n{close}]",
                    items.join(&format!(",\n{pad}"))
                )
            }
        }
        other => other.to_string(),
    };
    if depth > 0 {
        return out;
    }
    // The file may end in a comment without a final newline.
    match noise.next().unwrap_or(0) % 3 {
        0 => out + "\n// end",
        1 => out + "\n/* end */",
        _ => out,
    }
}

fn run_case(actions: &[Action], noise: Vec<u8>) -> Result<(), TestCaseError> {
    let p = Project::new("project-model");
    let mut m = Model {
        noise,
        ..Model::default()
    };
    m.write_configs(&p);
    for (step, a) in actions.iter().enumerate() {
        match a {
            Action::Write { dir, kind } => {
                let d = DIRS[*dir];
                let name = format!("f{}.vue", m.next);
                m.next += 1;
                let rel = if d.is_empty() {
                    name
                } else {
                    format!("{d}/{name}")
                };
                p.file(&rel, kind.text());
                m.files.insert(rel, *kind);
            }
            Action::RootRule(r, s) => m.root.push((*r, s.clone())),
            Action::Override { globs, rule, sev } => {
                m.overrides.push((globs.clone(), *rule, sev.clone()))
            }
            Action::Ignore(i) => m.ignores.push(*i),
            Action::NestedRule(r, s) => m.nested.get_or_insert_with(Vec::new).push((*r, s.clone())),
            Action::Invalid(i) => m.invalid = *i,
            Action::Lint {
                path,
                flag,
                no_nested,
                max_warnings0,
            } => {
                let path = PATHS[*path];
                let mut args = vec!["-f".to_string(), "unix".to_string()];
                if let Some((deny, r)) = flag {
                    args.push(if *deny { "-D" } else { "-A" }.into());
                    args.push(r.name().into());
                }
                if *no_nested {
                    args.push("--disable-nested-config".into());
                }
                if *max_warnings0 {
                    args.extend(["--max-warnings".into(), "0".into()]);
                }
                args.extend(path.map(String::from));
                let argv: Vec<&str> = args.iter().map(String::as_str).collect();
                let r = p.run("", &argv);
                let (code, want) = m.lint(path, *flag, *no_nested, *max_warnings0);
                prop_assert_eq!(r.code, code, "step {}: exit code\n{:?}", step, r);
                if code != 2 {
                    let got: Vec<(String, String, bool)> = r
                        .reports()
                        .into_iter()
                        .map(|x| (x.file, x.rule, x.error))
                        .collect();
                    prop_assert_eq!(got, want, "step {}: reports\n{:?}", step, r);
                }
            }
            Action::Fix { path } => {
                let path = PATHS[*path];
                let mut args = vec!["--fix", "-f", "unix"];
                args.extend(path);
                let r = p.run("", &args);
                let (code, _) = m.lint(path, None, false, false);
                if code != 2 {
                    let fixed: Vec<String> = m
                        .files
                        .iter()
                        .filter(|(f, k)| {
                            m.in_scope(f, path)
                                && !m.ignored(f)
                                && **k == Kind::Bad(Rule::SelfClose)
                                && matches!(
                                    m.effective(f, None, false).get(&Rule::SelfClose),
                                    Some(Sev::Warn | Sev::Error)
                                )
                        })
                        .map(|(f, _)| f.clone())
                        .collect();
                    for f in fixed {
                        m.files.insert(f, Kind::Good);
                    }
                }
                let (code, _) = m.lint(path, None, false, false);
                prop_assert_eq!(r.code, code, "step {}: --fix exit code\n{:?}", step, r);
                for (f, k) in &m.files {
                    prop_assert_eq!(p.read(f), k.text(), "step {}: {} after --fix", step, f);
                }
            }
        }
        m.write_configs(&p);
    }
    Ok(())
}

#[test]
fn project_runs_match_the_model() {
    // The model's premise: each file kind violates exactly its own rule among the three.
    let p = Project::new("project-kinds");
    let kinds = [
        Kind::Bad(Rule::VFor),
        Kind::Bad(Rule::Bare),
        Kind::Bad(Rule::SelfClose),
        Kind::Good,
    ];
    for (i, k) in kinds.iter().enumerate() {
        p.file(&format!("k{i}.vue"), k.text());
    }
    let r = p.run(
        "",
        &[
            "-f",
            "unix",
            "-D",
            "require-v-for-key",
            "-D",
            "no-bare-strings-in-template",
            "-D",
            "html-self-closing",
        ],
    );
    let got: Vec<(String, String)> = r.reports().into_iter().map(|x| (x.file, x.rule)).collect();
    assert_eq!(
        got,
        [
            ("k0.vue".into(), "vue-rs/require-v-for-key".into()),
            ("k1.vue".into(), "vue-rs/no-bare-strings-in-template".into()),
            ("k2.vue".into(), "vue-rs/html-self-closing".into()),
        ],
        "{r:?}"
    );

    let mut runner = TestRunner::new(Config {
        cases: 64,
        failure_persistence: None,
        ..Config::default()
    });
    runner
        .run(
            &(
                // Start from a few files and rules so most runs have something to report.
                proptest::collection::vec(write(), 3..8),
                proptest::collection::vec(
                    (rule(), spelled()).prop_map(|(r, s)| Action::RootRule(r, s)),
                    1..4,
                ),
                proptest::collection::vec(action(), 1..24),
                proptest::collection::vec(any::<u8>(), 1..32),
            ),
            |(files, rules, actions, noise)| run_case(&[files, rules, actions].concat(), noise),
        )
        .unwrap();
}
