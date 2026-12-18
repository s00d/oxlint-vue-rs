//! Fix verification. `every_fix_on_upstream_inputs` runs the `--fix` loop of every rule on its own
//! upstream inputs (with their options), every suggestion alone, and all fixable rules together on
//! every SFC input, and checks what `tests/fixcheck` checks: the output parses, the loop converges
//! without cycling, nothing is lost. The heavy corpus run (Vue compiler render comparison, vue-tsc)
//! is `scripts/fix-check.mjs`.
//!
//! Regressions found by that harness are scenarios in `tests/scenarios.rs`.

use crate::fixcheck;

use std::collections::BTreeMap;
use std::path::Path;

use fixcheck::{ACCEPTED, accepted};
use oxlint_vue_rs::{FileOptions, rules};
use serde_json::{Value, json};

fn file_options(case: &Value) -> (FileOptions, &'static str) {
    let lo = &case["languageOptions"];
    let filename = case["filename"].as_str().unwrap_or("test.js");
    let parser = lo["parser"].as_str().unwrap_or("espree");
    let sp = &lo["scriptParser"];
    let ts = parser == "ts"
        || sp.as_str() == Some("ts")
        || sp.get("js").and_then(Value::as_str) == Some("ts")
        || (parser != "vue" && sp.get("ts").is_some() && filename.ends_with(".ts"));
    let sfc = parser == "vue"
        && (filename.ends_with(".vue")
            || case["code"]
                .as_str()
                .unwrap_or("")
                .trim_start()
                .starts_with('<'));
    let path = if sfc {
        "t.vue"
    } else if filename.ends_with(".ts") {
        "t.ts"
    } else {
        "t.js"
    };
    let fo = FileOptions {
        sfc: Some(sfc),
        ts,
        jsx: lo["ecmaFeatures"]["jsx"].as_bool() == Some(true),
        settings: case["settings"].clone(),
        template_directives: true,
        ..FileOptions::default()
    };
    (fo, path)
}

#[test]
fn every_fix_on_upstream_inputs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut failures: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut checked = 0usize;
    let mut inputs: Vec<(String, FileOptions, &str)> = Vec::new();
    let mut fixed_rules: Vec<&str> = Vec::new();
    for def in rules::ALL {
        let Ok(text) =
            std::fs::read_to_string(root.join(format!("tests/upstream/{}.json", def.name)))
        else {
            continue;
        };
        let cases: Vec<Value> = serde_json::from_str(&text).unwrap();
        for c in &cases {
            let code = c["code"].as_str().unwrap();
            let (fo, path) = file_options(c);
            let options = c["options"].as_array().cloned().unwrap_or_default();
            let Some(rule) = fixcheck::rule(def.name, &options, &fo.settings) else {
                continue;
            };
            let rules = [rule];
            let id = format!("{}#{}{}", def.name, c["kind"].as_str().unwrap(), c["idx"]);
            let mut outcomes = Vec::new();
            for suggest in [false, true] {
                if let Some(o) = fixcheck::check(code, Path::new(path), &fo, &rules, suggest) {
                    outcomes.push(o);
                }
            }
            outcomes.extend(
                fixcheck::check_suggestions(code, Path::new(path), &fo, &rules)
                    .into_iter()
                    .map(|(_, o)| o),
            );
            if !outcomes.is_empty() && !fixed_rules.contains(&def.name) {
                fixed_rules.push(def.name);
            }
            for o in outcomes {
                checked += 1;
                for p in o.problems.iter().filter(|p| !accepted(def.name, p)) {
                    failures.entry(id.clone()).or_default().push(p.clone());
                }
            }
            if fo.settings.is_null() || fo.settings == json!({}) {
                inputs.push((code.to_string(), fo, path));
            }
        }
    }
    // Every fixable rule on every input (default options), then all of them together (`-D all --fix`:
    // overlapping edits, rules undoing each other). Threads: ~600k fix loops.
    let fixable: Vec<&str> = rules::ALL
        .iter()
        .map(|d| d.name)
        .filter(|n| fixed_rules.contains(n))
        .collect();
    inputs.sort_by(|a, b| (&a.0, a.2).cmp(&(&b.0, b.2)));
    inputs.dedup_by(|a, b| a.0 == b.0 && a.2 == b.2 && a.1.ts == b.1.ts);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new((0usize, BTreeMap::<String, Vec<String>>::new()));
    std::thread::scope(|sc| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
            sc.spawn(|| {
                let single: Vec<_> = fixable
                    .iter()
                    .map(|n| (*n, fixcheck::rule(n, &[], &Value::Null).unwrap()))
                    .collect();
                let all: Vec<_> = fixable
                    .iter()
                    .filter_map(|n| fixcheck::rule(n, &[], &Value::Null))
                    .collect();
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((code, fo, path)) = inputs.get(i) else {
                        break;
                    };
                    let mut local = Vec::new();
                    for (name, r) in &single {
                        let rs = std::slice::from_ref(r);
                        if let Some(o) = fixcheck::check(code, Path::new(path), fo, rs, false) {
                            local.push((format!("{name} on {code:?}"), Some(*name), o));
                        }
                    }
                    if fo.sfc == Some(true)
                        && let Some(o) = fixcheck::check(code, Path::new(path), fo, &all, false)
                    {
                        local.push((format!("ALL on {code:?}"), None, o));
                    }
                    let mut g = results.lock().unwrap();
                    for (k, name, o) in local {
                        g.0 += 1;
                        for p in o.problems.iter().filter(|p| match name {
                            Some(n) => !accepted(n, p),
                            // With every rule on, accepted problems of any rule may show up.
                            None => !ACCEPTED.iter().any(|(r, _, _)| accepted(r, p)),
                        }) {
                            g.1.entry(k.clone()).or_default().push(p.clone());
                        }
                    }
                }
            });
        }
    });
    let (n, more) = results.into_inner().unwrap();
    checked += n;
    failures.extend(more);
    eprintln!("{checked} fix outputs checked");
    assert!(checked > 15_000, "only {checked} fixes checked");
    let report: Vec<String> = failures
        .iter()
        .take(40)
        .map(|(k, v)| format!("{k}: {}", v.join(", ")))
        .collect();
    assert!(
        failures.is_empty(),
        "{} inputs with fix problems:\n{}",
        failures.len(),
        report.join("\n")
    );
}
