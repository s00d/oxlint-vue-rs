//! Stories: running next to oxlint. A fake `node_modules/.bin/oxlint` stands in for it: it prints
//! fixed JSON and records the arguments it got.
#![cfg(unix)]

use crate::common::*;

const ONE: &str = r#"{"diagnostics": [{"message": "from oxlint", "code": "eslint(x)", "severity": "warning", "filename": "src/A.vue", "labels": [{"span": {"offset": 0, "length": 1, "line": 1, "column": 1}}]}], "number_of_files": 1}"#;

/// Given oxlint installed in `node_modules/.bin`
/// When the CLI runs without `--with-oxlint` / `--no-oxlint`
/// Then oxlint runs by default; `--no-oxlint` skips it.
#[test]
fn oxlint_runs_by_default_when_installed() {
    let p = Project::new("auto-oxlint");
    p.file("src/A.vue", "<template><p>hi</p></template>\n")
        .fake_oxlint(&format!("cat <<'E'\n{ONE}\nE"));
    let r = p.run("", &["--auto-oxlint", "-f", "json"]);
    assert!(r.out.contains("from oxlint"), "{r:?}");
    let r = p.run("", &["-f", "json"]);
    assert!(!r.out.contains("from oxlint"), "{r:?}");
}

/// Given oxlint reporting a problem and a file count of its own, with exit status 1
/// When the CLI runs `--with-oxlint`
/// Then its diagnostics are merged into ours (with help text and an end position computed from the
/// span), its file count and its failing status are kept.
#[test]
fn with_oxlint_merges_reports_count_and_status() {
    let p = Project::new("merge");
    p.file(
        "src/A.vue",
        "<template><p>hi</p></template>\n<script>\nif (\n a\n ==\n b) {}\n</script>\n",
    )
    .fake_oxlint(
        "cat <<'E'\n{\"diagnostics\": [{\"message\": \"eq\", \"code\": \"eslint(eqeqeq)\", \"severity\": \"warning\", \"help\": \"Prefer ===\", \"filename\": \"src/A.vue\", \"labels\": [{\"span\": {\"offset\": 46, \"length\": 8, \"line\": 4, \"column\": 2}}]}], \"number_of_files\": 2}\nE\nexit 1",
    );
    let r = p.run("", &["--with-oxlint", "-f", "json"]);
    assert_eq!(r.code, 1, "{r:?}");
    let v = r.json();
    assert_eq!(v["number_of_files"], 2);
    let d = &v["diagnostics"][0];
    assert_eq!(
        (d["filename"].clone(), d["help"].clone()),
        (json!("src/A.vue"), json!("Prefer ==="))
    );
    let span = &d["labels"][0]["span"];
    assert_eq!(
        (span["endLine"].clone(), span["endColumn"].clone()),
        (json!(6), json!(3))
    );
}

/// Given no oxlint anywhere (empty PATH, no node_modules)
/// When the CLI runs `--with-oxlint`
/// Then it fails with a usage error (exit 2) instead of silently linting alone.
#[test]
fn with_oxlint_required_but_missing() {
    let p = Project::new("need-oxlint");
    p.file("src/A.vue", "<template><p>hi</p></template>\n");
    let r = p.run_with("", &["--with-oxlint", "src"], |c| {
        c.env("PATH", "");
    });
    assert_eq!(r.code, 2, "{r:?}");
}

/// Given ignore options and `-A` / `-W` / `-D` flags, some naming our rules and some not
/// When the CLI runs `--with-oxlint`
/// Then oxlint gets the ignore options and the flags for rules that are not ours, never ours.
#[test]
fn oxlint_gets_ignore_options_and_foreign_rule_flags() {
    let p = Project::new("forward");
    p.file("a.vue", "<template><p>hi</p></template>\n").fake_oxlint(
        "for a in \"$@\"; do echo \"$a\"; done > args.txt\necho '{\"diagnostics\": [], \"number_of_files\": 1}'",
    );
    let r = p.run(
        "",
        &[
            "--with-oxlint",
            "--no-ignore",
            "--ignore-pattern",
            "gen/**",
            "-D",
            "no-debugger",
            "-W",
            "vue/no-dupe-keys",
            "-D",
            "require-v-for-key",
            "-A",
            "all",
            "-D",
            "vue/html-indent",
        ],
    );
    assert_eq!(r.code, 0, "{r:?}");
    let args: Vec<String> = p.read("args.txt").lines().map(String::from).collect();
    let has = |a: &[&str]| args.windows(a.len()).any(|w| w == a);
    assert!(
        has(&["--no-ignore"]) && has(&["--ignore-pattern=gen/**"]),
        "{args:?}"
    );
    assert!(
        has(&["-D", "no-debugger"]) && has(&["-W", "vue/no-dupe-keys"]),
        "{args:?}"
    );
    for ours in ["require-v-for-key", "all", "vue/html-indent"] {
        assert!(!args.iter().any(|a| a == ours), "{ours} {args:?}");
    }
}
