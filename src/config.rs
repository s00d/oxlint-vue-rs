//! Reads the same `.oxlintrc.json` oxlint uses.
//!
//! oxlint rejects unknown `vue/<rule>` names (and reserves the `vue` JS plugin name), so our rules
//! live under the alias of the shim JS plugin, e.g.
//! `"jsPlugins": [{ "name": "vue-rs", "specifier": "oxlint-vue-rs" }]` → `"vue-rs/html-indent": "warn"`.
//! The shim registers every rule name, so oxlint validates the config; this crate does the work.
//! A bare `"jsPlugins": ["oxlint-vue-rs"]` uses the default name `vue-rs`.
//!
//! Supported keys: `rules`, `overrides[{files, rules}]`, `ignorePatterns`, `settings`, `extends` (paths).
//!
//! Our rules may also live in `settings["vue-rs"].rules` (same keys and values as `rules`). oxlint ignores
//! `settings`, so that setup needs no `jsPlugins` entry and oxlint skips its JS plugin pipeline (faster
//! plain `oxlint` runs), at the cost of oxlint no longer validating those rule names.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde_json::{Map, Value};

use crate::Severity;

pub const DEFAULT_PREFIX: &str = "vue-rs";
pub const PACKAGE: &str = "oxlint-vue-rs";

#[derive(Debug, Clone)]
pub struct RuleSetting {
    pub severity: Option<Severity>, // None = off
    pub options: Vec<Value>,
}

#[derive(Debug, Clone, Default)]
pub struct Override {
    /// `files` globs, matched against the path relative to the config directory.
    pub files: GlobSet,
    pub rules: Vec<(String, RuleSetting)>,
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    /// Absolute directory globs are relative to.
    pub base: PathBuf,
    /// Accepted rule prefixes (alias names of the shim plugin).
    pub prefixes: Vec<String>,
    pub rules: Vec<(String, RuleSetting)>,
    pub overrides: Vec<Override>,
    pub ignore_patterns: Vec<String>,
    /// `ignorePatterns` compiled with gitignore semantics, rooted at `base`.
    ignore: Option<Gitignore>,
    pub settings: Value,
    /// oxlint `globals` (name → "readonly" | "writable" | "off").
    pub globals: Value,
    /// Config problems that are not errors (printed as warnings).
    pub warnings: Vec<String>,
    /// Every file read for this config: the file itself, then its `extends` chain.
    pub files: Vec<PathBuf>,
    /// `vue/<rule>` keys naming one of our rules (oxlint rejects them; ignored here).
    misnamed: Vec<String>,
}

/// Strip `//` and `/* */` comments and trailing commas (JSONC → JSON).
pub fn strip_jsonc(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            // Copy whole UTF-8 sequences (an escaped char too).
            let len = if c == b'\\' && i + 1 < b.len() {
                1 + utf8_len(b[i + 1])
            } else {
                utf8_len(c)
            };
            let len = len.min(b.len() - i);
            out.push_str(&src[i..i + len]);
            if c == b'"' {
                in_str = false;
            }
            i += len;
            continue;
        }
        match c {
            b'"' => {
                in_str = true;
                out.push('"');
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            b',' => {
                // Look past whitespace and comments for a closing bracket.
                let mut j = i + 1;
                loop {
                    if j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    } else if b.get(j) == Some(&b'/') && b.get(j + 1) == Some(&b'/') {
                        while j < b.len() && b[j] != b'\n' {
                            j += 1;
                        }
                    } else if b.get(j) == Some(&b'/') && b.get(j + 1) == Some(&b'*') {
                        j += 2;
                        while j + 1 < b.len() && !(b[j] == b'*' && b[j + 1] == b'/') {
                            j += 1;
                        }
                        j += 2;
                    } else {
                        break;
                    }
                }
                if !matches!(b.get(j), Some(b'}' | b']')) {
                    out.push(',');
                }
                i += 1;
            }
            _ => {
                // Copy whole UTF-8 sequences.
                let len = utf8_len(c);
                out.push_str(&src[i..i + len]);
                i += len;
            }
        }
    }
    out
}

fn utf8_len(b: u8) -> usize {
    match b {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

pub fn parse_severity(v: &Value) -> Result<Option<Severity>, String> {
    match v {
        Value::String(s) => match s.as_str() {
            "off" | "allow" => Ok(None),
            "warn" => Ok(Some(Severity::Warn)),
            "error" | "deny" => Ok(Some(Severity::Error)),
            _ => Err(format!("invalid severity {s:?}")),
        },
        Value::Number(n) => match n.as_u64() {
            Some(0) => Ok(None),
            Some(1) => Ok(Some(Severity::Warn)),
            Some(2) => Ok(Some(Severity::Error)),
            _ => Err(format!("invalid severity {n}")),
        },
        _ => Err(format!("invalid severity {v}")),
    }
}

pub fn parse_rule_setting(v: &Value) -> Result<RuleSetting, String> {
    match v {
        Value::Array(a) if !a.is_empty() => Ok(RuleSetting {
            severity: parse_severity(&a[0])?,
            options: a[1..].to_vec(),
        }),
        _ => Ok(RuleSetting {
            severity: parse_severity(v)?,
            options: Vec::new(),
        }),
    }
}

fn plugin_prefixes(obj: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(Value::Array(ps)) = obj.get("jsPlugins") {
        for p in ps {
            match p {
                Value::String(s) if is_ours(s) => out.push(DEFAULT_PREFIX.to_string()),
                Value::Object(o) => {
                    if o.get("specifier")
                        .and_then(Value::as_str)
                        .is_some_and(is_ours)
                        && let Some(n) = o.get("name").and_then(Value::as_str)
                    {
                        out.push(n.to_string());
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn is_ours(spec: &str) -> bool {
    spec == PACKAGE || spec.contains("oxlint-vue-rs")
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, String> {
        let path = absolute(path);
        let mut cfg = Config {
            base: path.parent().map(Path::to_path_buf).unwrap_or_default(),
            settings: Value::Object(Map::new()),
            ..Default::default()
        };
        cfg.merge_file(&path, 0)?;
        if cfg.prefixes.is_empty() {
            cfg.prefixes.push(DEFAULT_PREFIX.to_string());
        }
        for n in std::mem::take(&mut cfg.misnamed) {
            let w = format!(
                "{}: \"vue/{n}\" is an oxlint-vue-rs rule, use \"{}/{n}\" (oxlint rejects \"vue/{n}\"; the entry is ignored)",
                path.display(),
                cfg.prefixes[0]
            );
            if !cfg.warnings.contains(&w) {
                cfg.warnings.push(w);
            }
        }
        if !cfg.ignore_patterns.is_empty() {
            cfg.ignore = Some(
                gitignore(&cfg.base, &cfg.ignore_patterns)
                    .map_err(|e| format!("{}: ignorePatterns: {e}", path.display()))?,
            );
        }
        Ok(cfg)
    }

    /// The config used when no config file is found.
    /// No overrides or ignore patterns, so it has no base directory.
    pub fn empty() -> Config {
        Config {
            prefixes: vec![DEFAULT_PREFIX.into()],
            settings: Value::Object(Map::new()),
            ..Default::default()
        }
    }

    fn merge_file(&mut self, path: &Path, depth: usize) -> Result<(), String> {
        if depth > 16 {
            return Err("extends nesting too deep".into());
        }
        self.files.push(path.to_path_buf());
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let v: Value = serde_json::from_str(&strip_jsonc(&text))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let obj = v
            .as_object()
            .ok_or_else(|| format!("{}: config must be an object", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new("."));
        if let Some(Value::Array(ext)) = obj.get("extends") {
            for e in ext.iter().filter_map(Value::as_str) {
                let p = resolve_extends(dir, e).ok_or_else(|| {
                    format!(
                        "{}: invalid config file: extends {e:?} not found",
                        path.display()
                    )
                })?;
                self.merge_file(&p, depth + 1)?;
            }
        }
        for p in plugin_prefixes(obj) {
            if !self.prefixes.contains(&p) {
                self.prefixes.push(p);
            }
        }
        let mut prefixes = self.prefixes.clone();
        if !prefixes.iter().any(|p| p == DEFAULT_PREFIX) {
            prefixes.push(DEFAULT_PREFIX.to_string());
        }
        // `settings["vue-rs"].rules` first (keys with or without our prefix), then `rules`.
        if let Some(Value::Object(r)) = obj
            .get("settings")
            .and_then(|s| s.get(DEFAULT_PREFIX))
            .and_then(|s| s.get("rules"))
        {
            for (k, v) in r {
                let name = strip_prefix(&prefixes, k).unwrap_or(k);
                let s = parse_rule_setting(v).map_err(|e| {
                    format!(
                        "{}: settings.{DEFAULT_PREFIX}.rules {k}: {e}",
                        path.display()
                    )
                })?;
                self.rules.retain(|(n, _)| n != name);
                self.rules.push((name.to_string(), s));
            }
        }
        if let Some(Value::Object(r)) = obj.get("rules") {
            for (k, v) in r {
                if let Some(name) = strip_prefix(&prefixes, k) {
                    let s = parse_rule_setting(v)
                        .map_err(|e| format!("{}: rule {k}: {e}", path.display()))?;
                    self.rules.retain(|(n, _)| n != name);
                    self.rules.push((name.to_string(), s));
                } else {
                    self.check_misnamed(k);
                }
            }
        }
        if let Some(Value::Array(ovs)) = obj.get("overrides") {
            for o in ovs {
                let pats: Vec<&str> = o
                    .get("files")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let files = override_globs(&pats)
                    .map_err(|e| format!("{}: overrides.files: {e}", path.display()))?;
                let mut ov = Override {
                    files,
                    rules: Vec::new(),
                };
                if let Some(Value::Object(r)) = o.get("rules") {
                    for (k, v) in r {
                        if let Some(name) = strip_prefix(&prefixes, k) {
                            ov.rules.push((name.to_string(), parse_rule_setting(v)?));
                        } else {
                            self.check_misnamed(k);
                        }
                    }
                }
                self.overrides.push(ov);
            }
        }
        if let Some(Value::Array(ig)) = obj.get("ignorePatterns") {
            self.ignore_patterns
                .extend(ig.iter().filter_map(Value::as_str).map(String::from));
        }
        if let Some(Value::Object(g)) = obj.get("globals") {
            if !self.globals.is_object() {
                self.globals = Value::Object(Map::new());
            }
            if let Value::Object(cur) = &mut self.globals {
                for (k, v) in g {
                    cur.insert(k.clone(), v.clone());
                }
            }
        }
        if let Some(Value::Object(s)) = obj.get("settings")
            && let Value::Object(cur) = &mut self.settings
        {
            for (k, v) in s {
                cur.insert(k.clone(), v.clone());
            }
        }
        Ok(())
    }

    fn check_misnamed(&mut self, key: &str) {
        if let Some(n) = key.strip_prefix("vue/")
            && crate::rules::ALL.iter().any(|d| d.name == n)
            && !self.misnamed.iter().any(|m| m == n)
        {
            self.misnamed.push(n.to_string());
        }
    }

    /// Effective rules for a file (base rules, then matching overrides in order).
    /// `file` is absolute (see [`absolute`]).
    pub fn rules_for(&self, file: &Path) -> Vec<(String, RuleSetting)> {
        let mut out = self.rules.clone();
        let Ok(rel) = file.strip_prefix(&self.base) else {
            return out;
        };
        for o in &self.overrides {
            if o.files.is_match(rel) {
                for (n, s) in &o.rules {
                    out.retain(|(m, _)| m != n);
                    out.push((n.clone(), s.clone()));
                }
            }
        }
        out
    }

    /// `ignorePatterns` (gitignore semantics, relative to the config directory). `file` is absolute.
    pub fn is_ignored(&self, file: &Path) -> bool {
        match (&self.ignore, file.strip_prefix(&self.base)) {
            (Some(gi), Ok(rel)) => gi.matched_path_or_any_parents(rel, false).is_ignore(),
            _ => false,
        }
    }
}

/// gitignore-style matcher rooted at `root` (oxlint `ignorePatterns`, `--ignore-pattern`).
pub fn gitignore(root: &Path, patterns: &[String]) -> Result<Gitignore, String> {
    let mut b = GitignoreBuilder::new(root);
    for p in patterns {
        b.add_line(None, p).map_err(|e| e.to_string())?;
    }
    b.build().map_err(|e| e.to_string())
}

/// oxlint override globs: a pattern without `/` matches at any depth (`**/` prefix), `*` stops at `/`.
fn override_globs(pats: &[&str]) -> Result<GlobSet, String> {
    let mut b = GlobSetBuilder::new();
    for p in pats {
        let p = p.strip_prefix("./").unwrap_or(p);
        let p = if p.contains('/') {
            p.to_string()
        } else {
            format!("**/{p}")
        };
        b.add(
            GlobBuilder::new(&p)
                .literal_separator(true)
                .build()
                .map_err(|e| e.to_string())?,
        );
    }
    b.build().map_err(|e| e.to_string())
}

/// `cwd`-joined path with `.` / `..` resolved lexically (symlinks kept).
pub fn absolute(p: &Path) -> PathBuf {
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

fn strip_prefix<'k>(prefixes: &[String], key: &'k str) -> Option<&'k str> {
    let (p, name) = key.split_once('/')?;
    prefixes.iter().any(|x| x == p).then_some(name)
}

fn resolve_extends(dir: &Path, e: &str) -> Option<PathBuf> {
    let p = dir.join(e);
    if p.is_file() {
        return Some(p);
    }
    // `oxlint-vue-rs/configs/recommended` style: look in node_modules upwards.
    let mut d = Some(dir);
    while let Some(cur) = d {
        for cand in [
            cur.join("node_modules").join(e),
            cur.join("node_modules").join(format!("{e}.json")),
        ] {
            if cand.is_file() {
                return Some(cand);
            }
        }
        d = cur.parent();
    }
    None
}

/// Find `.oxlintrc.json` (or `oxlintrc.json`) from `start` upwards.
pub fn find_config(start: &Path) -> Option<PathBuf> {
    let mut d = Some(start);
    while let Some(cur) = d {
        for n in [".oxlintrc.json", "oxlintrc.json", ".oxlintrc.jsonc"] {
            let p = cur.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
        d = cur.parent();
    }
    None
}

/// oxlint's JS/TS config (`oxlint.config.ts` …) from `start` upwards. We do not read it (it needs a JS
/// runtime); the CLI warns when one is found but no JSON config is.
pub fn find_js_config(start: &Path) -> Option<PathBuf> {
    start.ancestors().find_map(|d| {
        ["ts", "mts", "js", "mjs"]
            .iter()
            .map(|x| d.join(format!("oxlint.config.{x}")))
            .find(|p| p.is_file())
    })
}

fn rule_name(raw: &str, prefixes: &[String]) -> String {
    match raw.split_once('/') {
        Some((p, n)) if p == "vue" || prefixes.iter().any(|x| x == p) => n.to_string(),
        _ => raw.to_string(),
    }
}

/// Rules for `file` under `cfg`, then the command line's `-A/-W/-D` (`cli`; `all` = every rule).
pub fn effective_rules(
    cfg: &Config,
    file: &Path,
    cli: &[(String, Option<Severity>)],
) -> Vec<(String, RuleSetting)> {
    let mut rules = cfg.rules_for(file);
    for (raw, sev) in cli {
        let name = rule_name(raw, &cfg.prefixes);
        if name == "all" {
            for d in crate::rules::ALL {
                rules.retain(|(n, _)| n != d.name);
                rules.push((
                    d.name.to_string(),
                    RuleSetting {
                        severity: *sev,
                        options: Vec::new(),
                    },
                ));
            }
            continue;
        }
        let opts = rules
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, s)| s.options.clone())
            .unwrap_or_default();
        rules.retain(|(n, _)| *n != name);
        rules.push((
            name,
            RuleSetting {
                severity: *sev,
                options: opts,
            },
        ));
    }
    rules
}

/// Configs by file: `-c` (one for all), or the nearest config of each file (oxlint nested configs;
/// a nested config replaces its parents, it is not merged with them).
pub struct Configs {
    pub cwd: PathBuf,
    fixed: Option<usize>,
    pub list: Vec<Config>,
    pub by_path: HashMap<PathBuf, usize>,
    by_dir: HashMap<PathBuf, usize>,
    /// An `oxlint.config.*` found where no JSON config was (we cannot read it).
    pub js_config: Option<PathBuf>,
    /// Warnings of the configs loaded since the caller last took them.
    pub warnings: Vec<String>,
}

impl Configs {
    /// `fixed`: one config for all files (`-c`); `nested: false`: only the one for `cwd`.
    pub fn new(fixed: Option<&Path>, nested: bool, cwd: &Path) -> Result<Configs, String> {
        let mut c = Configs {
            cwd: cwd.to_path_buf(),
            fixed: None,
            list: Vec::new(),
            by_path: HashMap::new(),
            by_dir: HashMap::new(),
            js_config: None,
            warnings: Vec::new(),
        };
        if let Some(p) = fixed {
            c.fixed = Some(c.load(Some(absolute(p)))?);
        } else if !nested {
            c.fixed = Some(c.for_dir(cwd)?);
        }
        Ok(c)
    }

    fn load(&mut self, path: Option<PathBuf>) -> Result<usize, String> {
        let key = path.clone().unwrap_or_default();
        if let Some(&i) = self.by_path.get(&key) {
            return Ok(i);
        }
        let cfg = match &path {
            Some(p) => Config::load(p)?,
            None => Config::empty(),
        };
        self.warnings.extend(cfg.warnings.iter().cloned());
        self.list.push(cfg);
        self.by_path.insert(key, self.list.len() - 1);
        Ok(self.list.len() - 1)
    }

    /// Config for files in `dir` (absolute).
    pub fn for_dir(&mut self, dir: &Path) -> Result<usize, String> {
        if let Some(i) = self.fixed {
            return Ok(i);
        }
        if let Some(&i) = self.by_dir.get(dir) {
            return Ok(i);
        }
        let found = find_config(dir);
        if found.is_none() && self.js_config.is_none() {
            self.js_config = find_js_config(dir);
        }
        let i = self.load(found)?;
        self.by_dir.insert(dir.to_path_buf(), i);
        Ok(i)
    }

    /// Every config file read so far (loaded configs and their `extends`).
    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.list
            .iter()
            .flat_map(|c| &c.files)
            .map(PathBuf::as_path)
    }

    /// The config `--print-config` shows (the one for the current directory).
    pub fn for_cwd(&mut self) -> Result<usize, String> {
        let cwd = self.cwd.clone();
        self.for_dir(&cwd)
    }
}
