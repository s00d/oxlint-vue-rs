//! Shared helpers for the behaviour tests. Everything goes through the built CLI binary, the way users
//! run it: a temp project with files and `.oxlintrc.json`, `oxlint-vue-rs <args>`, then exit code,
//! `-f unix` reports and file contents are checked. The library is used only as an oracle (parsing the
//! fix output in `fixcheck`).
#![allow(dead_code, unused_imports)]

pub use crate::fixcheck;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

pub use serde_json::{Value, json};

pub const BIN: &str = env!("CARGO_BIN_EXE_oxlint-vue-rs");

/// A `.vue` file with an interpolation nested `n` parens deep.
pub fn deep(n: usize) -> String {
    format!(
        "<template><div>{{{{ {}a{} }}}}</div></template>\n",
        "(".repeat(n),
        ")".repeat(n)
    )
}

/// A temp project directory, removed on drop.
pub struct Project(pub PathBuf);

static NEXT: AtomicUsize = AtomicUsize::new(0);

impl Project {
    pub fn new(name: &str) -> Project {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        // Inside the build's `target/tmp`, not the system temp dir: a killed test leaves nothing
        // behind outside the project, and `cargo clean` removes it.
        let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("ovr-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Project(d)
    }
    pub fn file(&self, rel: &str, text: &str) -> &Project {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
        self
    }
    pub fn dir(&self, rel: &str) -> &Project {
        std::fs::create_dir_all(self.0.join(rel)).unwrap();
        self
    }
    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.0.join(rel)).unwrap()
    }
    pub fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
    #[cfg(unix)]
    pub fn chmod(&self, rel: &str, mode: u32) -> &Project {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(self.0.join(rel), std::fs::Permissions::from_mode(mode)).unwrap();
        self
    }
    /// A fake `node_modules/.bin/oxlint` running `body` (sh).
    #[cfg(unix)]
    pub fn fake_oxlint(&self, body: &str) -> &Project {
        self.file("node_modules/.bin/oxlint", &format!("#!/bin/sh\n{body}\n"))
            .chmod("node_modules/.bin/oxlint", 0o755)
    }
    /// Run in `self/<sub>`. Adds `--no-oxlint` unless the args choose (`--with-oxlint`, or
    /// `--auto-oxlint`: drop the flag and let the CLI decide), so runs do not depend on the machine.
    pub fn run(&self, sub: &str, args: &[&str]) -> Run {
        self.run_with(sub, args, |_| {})
    }
    pub fn run_with(&self, sub: &str, args: &[&str], env: impl FnOnce(&mut Command)) -> Run {
        let mut all: Vec<&str> = args.to_vec();
        if !args
            .iter()
            .any(|a| *a == "--with-oxlint" || *a == "--auto-oxlint")
        {
            all.insert(0, "--no-oxlint");
        }
        all.retain(|a| *a != "--auto-oxlint");
        let mut cmd = Command::new(BIN);
        cmd.args(&all).current_dir(self.0.join(sub));
        env(&mut cmd);
        let out = cmd.output().unwrap();
        Run {
            code: out.status.code().unwrap_or(-1),
            out: String::from_utf8_lossy(&out.stdout).into(),
            err: String::from_utf8_lossy(&out.stderr).into(),
        }
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // Read-only files from a story must not keep the directory alive.
            use std::os::unix::fs::PermissionsExt;
            for e in walk(&self.0) {
                let _ = std::fs::set_permissions(&e, std::fs::Permissions::from_mode(0o755));
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn walk(d: &Path) -> Vec<PathBuf> {
    let mut v = vec![d.to_path_buf()];
    if let Ok(rd) = std::fs::read_dir(d) {
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                v.extend(walk(&e.path()));
            } else {
                v.push(e.path());
            }
        }
    }
    v
}

/// One CLI run.
#[derive(Debug)]
pub struct Run {
    pub code: i32,
    pub out: String,
    pub err: String,
}

/// One `-f unix` report.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Report {
    /// Path as printed, with `/` separators.
    pub file: String,
    pub line: u32,
    pub col: u32,
    /// `vue-rs/rule`, or "" for a parsing error.
    pub rule: String,
    pub error: bool,
}

impl Run {
    /// `-f unix` reports, sorted.
    pub fn reports(&self) -> Vec<Report> {
        let mut v: Vec<Report> = self
            .out
            .lines()
            // Report lines end in `[Severity/rule]`; the rest is the summary ("No files found …").
            .filter(|l| l.ends_with(']') && l.contains(" ["))
            .map(|l| {
                let (loc, rest) = l
                    .split_once(": ")
                    .unwrap_or_else(|| panic!("not unix: {l:?}"));
                let mut it = loc.rsplitn(3, ':');
                let col = it.next().unwrap().parse().unwrap();
                let line = it.next().unwrap().parse().unwrap();
                let file = it.next().unwrap().replace('\\', "/");
                let tag = rest.rsplit_once('[').unwrap().1.trim_end_matches(']');
                let (sev, rule) = tag.split_once('/').unwrap_or((tag, ""));
                Report {
                    file,
                    line,
                    col,
                    rule: rule.to_string(),
                    error: sev == "Error",
                }
            })
            .collect();
        v.sort();
        v
    }
    /// Sorted `file:line:col rule` lines of `-f unix` output.
    pub fn unix(&self) -> Vec<String> {
        self.reports()
            .iter()
            .map(|r| format!("{}:{}:{} {}", r.file, r.line, r.col, r.rule))
            .collect()
    }
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.out).unwrap_or_else(|e| panic!("{e}: {}", self.out))
    }
}

// -------------------------------------------------------------------------------------------------
// One `.vue` file through a chain of user steps.

/// `t.vue` in its own project, linted with a rule set from `.oxlintrc.json`.
pub struct Sfc {
    name: &'static str,
    project: Project,
    rules: Vec<(&'static str, Value)>,
    globals: Value,
    code: String,
    suggest: bool,
}

/// Start a chain: `code` as `t.vue`, `rule` configured as `["error", ...opts]`.
pub fn given(name: &'static str, rule: &'static str, opts: Value, code: &str) -> Sfc {
    Sfc {
        name,
        project: Project::new("sfc"),
        rules: vec![(rule, opts)],
        globals: Value::Null,
        code: code.to_string(),
        suggest: false,
    }
}

impl Sfc {
    fn write(&self) {
        let mut rules = serde_json::Map::new();
        for (r, o) in &self.rules {
            let mut v = vec![json!("error")];
            v.extend(o.as_array().cloned().unwrap_or_default());
            rules.insert(format!("vue-rs/{r}"), Value::Array(v));
        }
        let mut cfg = json!({ "rules": rules });
        if !self.globals.is_null() {
            cfg["globals"] = self.globals.clone();
        }
        self.project
            .file(".oxlintrc.json", &cfg.to_string())
            .file("t.vue", &self.code);
    }

    fn lint(&self) -> Run {
        self.write();
        let r = self.project.run("", &["-f", "unix", "t.vue"]);
        let reports = r.reports();
        let want = if reports.iter().any(|r| r.error) {
            1
        } else {
            0
        };
        assert_eq!(r.code, want, "{}\nexit code\n{r:?}", self.ctx("lint"));
        r
    }

    /// `line:col` starts (ESLint positions), sorted as strings.
    pub fn at(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .lint()
            .reports()
            .iter()
            .map(|r| format!("{}:{}", r.line, r.col))
            .collect();
        v.sort();
        v
    }

    fn ctx(&self, step: &str) -> String {
        format!(
            "[{}] {step}\nrules: {:?}\ncode: {:?}",
            self.name, self.rules, self.code
        )
    }

    // ---- the user changes something ----

    /// The user edits the file.
    pub fn code(mut self, code: &str) -> Sfc {
        self.code = code.to_string();
        self
    }
    /// The user switches the config to another rule.
    pub fn rule(mut self, rule: &'static str, opts: Value) -> Sfc {
        self.rules = vec![(rule, opts)];
        self
    }
    /// The user enables one more rule.
    pub fn also(mut self, rule: &'static str, opts: Value) -> Sfc {
        self.rules.push((rule, opts));
        self
    }
    /// The user declares `globals` in the config.
    pub fn globals(mut self, g: Value) -> Sfc {
        self.globals = g;
        self
    }
    /// Fix steps run `--fix --fix-suggestions`.
    pub fn fix_suggestions(mut self) -> Sfc {
        self.suggest = true;
        self
    }

    // ---- what the user sees ----

    /// Reports at these `line:col` starts (sorted as strings), exit 1 when any.
    #[track_caller]
    pub fn reports(self, want: &[&str]) -> Sfc {
        assert_eq!(self.at(), want, "{}", self.ctx("reports"));
        self
    }
    #[track_caller]
    pub fn quiet(self) -> Sfc {
        self.reports(&[])
    }
    #[track_caller]
    pub fn reports_n(self, n: usize) -> Sfc {
        assert_eq!(self.at().len(), n, "{}", self.ctx("report count"));
        self
    }

    /// `--fix`; `None` when the file did not change. Checks the fix invariants (output parses, nothing
    /// lost) and that a second `--fix` changes nothing.
    #[track_caller]
    pub fn run_fix(&self) -> Option<String> {
        self.write();
        let mut args = vec!["--fix", "-f", "unix", "t.vue"];
        if self.suggest {
            args.insert(1, "--fix-suggestions");
        }
        let r = self.project.run("", &args);
        assert!(r.code == 0 || r.code == 1, "{}\n{r:?}", self.ctx("fix run"));
        let after = self.project.read("t.vue");
        if after == self.code {
            return None;
        }
        let o = fixcheck::compare(
            &self.code,
            &after,
            Path::new("t.vue"),
            &oxlint_vue_rs::FileOptions::default(),
        );
        let bad: Vec<&String> = o
            .problems
            .iter()
            .filter(|p| !self.rules.iter().any(|(r, _)| fixcheck::accepted(r, p)))
            .collect();
        assert!(
            bad.is_empty(),
            "{}\nfix invariants broken: {bad:?}\noutput: {after:?}",
            self.ctx("fix")
        );
        self.project.run("", &args);
        let again = self.project.read("t.vue");
        assert_eq!(
            again,
            after,
            "{}\na second --fix changed the output",
            self.ctx("re-fix")
        );
        Some(after)
    }

    /// `--fix` writes exactly `want`; the chain continues on the fixed file.
    #[track_caller]
    pub fn fixes_to(mut self, want: &str) -> Sfc {
        let out = self.run_fix();
        assert_eq!(out.as_deref(), Some(want), "{}", self.ctx("fix output"));
        self.code = want.to_string();
        self
    }
    /// `--fix` changes the file and the output satisfies `ok`; the chain continues on it.
    #[track_caller]
    pub fn fixes_so(mut self, what: &str, ok: impl Fn(&str) -> bool) -> Sfc {
        let out = self
            .run_fix()
            .unwrap_or_else(|| panic!("{}\nnothing fixed", self.ctx(what)));
        assert!(ok(&out), "{}\noutput: {out:?}", self.ctx(what));
        self.code = out;
        self
    }
    /// If `--fix` changes anything, the output satisfies `ok` (and the invariants).
    #[track_caller]
    pub fn fix_if_any(self, what: &str, ok: impl Fn(&str) -> bool) -> Sfc {
        if let Some(out) = self.run_fix() {
            assert!(ok(&out), "{}\noutput: {out:?}", self.ctx(what));
        }
        self
    }
    /// `--fix` leaves the file as it is.
    #[track_caller]
    pub fn no_fix(self) -> Sfc {
        let out = self.run_fix();
        assert_eq!(out, None, "{}", self.ctx("no fix expected"));
        self
    }
}
