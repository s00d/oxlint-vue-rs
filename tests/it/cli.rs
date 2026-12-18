//! Stories: the CLI on real projects — paths, `--fix` file handling, output formats, broken input.
//! Config resolution, overrides, ignores, nested configs, rule flags and severities are the model in
//! `tests/model_project.rs`; config file stories are in `tests/config.rs`.

use crate::common::*;

const VFOR: &str = "<template>\n  <div v-for=\"x in y\"></div>\n</template>\n";
const BARE: &str = "<template><p>hi</p></template>\n";

/// Given overrides in a config that is not in the current directory
/// When the CLI runs with `-c`, or from a subdirectory
/// Then override globs stay relative to the config file, and paths print relative to the cwd.
#[test]
fn config_paths_are_relative_to_the_config_file() {
    let p = Project::new("config-relative");
    p.file(
        ".oxlintrc.json",
        r#"{ "overrides": [{ "files": ["src/components/**"], "rules": { "vue-rs/require-v-for-key": "error" } }] }"#,
    )
    .file("src/components/A.vue", VFOR)
    .file("src/B.vue", VFOR);
    let r = p.run("", &["-f", "unix", "-c", ".oxlintrc.json"]);
    assert_eq!(
        r.unix(),
        ["src/components/A.vue:2:3 vue-rs/require-v-for-key"],
        "{r:?}"
    );
    let r = p.run("src", &["-f", "unix"]);
    assert_eq!(
        r.unix(),
        ["components/A.vue:2:3 vue-rs/require-v-for-key"],
        "{r:?}"
    );
    assert_eq!(r.code, 1);
}

/// Given one file named several ways on the command line (`.`, `a.vue`, `./a.vue`, `sub/../a.vue`,
/// absolute)
/// When the CLI lints and then fixes it
/// Then it is linted once, and `--fix` writes it atomically: same permissions, no temp file left.
#[cfg(unix)]
#[test]
fn one_file_under_many_spellings() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new("aliases");
    p.file("a.vue", "<template><div></div></template>\n")
        .dir("sub");
    let abs = p.path("a.vue");
    let abs = abs.to_str().unwrap();
    let spellings = [".", "a.vue", "./a.vue", "sub/../a.vue", abs];
    let mut args = vec!["-f", "unix", "-D", "html-self-closing"];
    args.extend(spellings);
    let r = p.run("", &args);
    assert_eq!(r.unix(), ["a.vue:1:16 vue-rs/html-self-closing"], "{r:?}");
    p.chmod("a.vue", 0o640);
    let mut args = vec!["--fix", "-D", "html-self-closing"];
    args.extend(spellings);
    let r = p.run("", &args);
    assert_eq!(r.code, 0, "{r:?}");
    assert_eq!(p.read("a.vue"), "<template><div /></template>\n");
    let mode = std::fs::metadata(p.path("a.vue"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o640);
    let leftovers = std::fs::read_dir(&p.0)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .count();
    assert_eq!(leftovers, 0);
}

/// Given a `.vue` file whose script does not parse
/// When the CLI lints it with any rules
/// Then the only report is one rule-less parsing error at the error position (no rules run), exit 1,
/// in every format.
#[test]
fn script_parse_error_is_one_fatal_report() {
    let p = Project::new("parse-error");
    p.file(
        "e.vue",
        "<template><p>hi</p></template>\n<script>\nconst = ;\n</script>\n",
    );
    let r = p.run(
        "",
        &["-f", "unix", "-D", "no-bare-strings-in-template", "e.vue"],
    );
    assert_eq!(r.code, 1);
    assert_eq!(r.unix(), ["e.vue:3:7 "], "{r:?}");
    let r = p.run("", &["-f", "json", "-D", "html-indent", "e.vue"]);
    let v = r.json();
    assert_eq!(v["diagnostics"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["diagnostics"][0]["code"], "");
}

/// Given a 600 KiB script of `a=a=…` and a 511 KiB one of `x = a.a.…` (no brackets: chains the
/// parser and the rules recurse into per level)
/// When the CLI lints them
/// Then the first is one rule-less error at 1:1 that it is not linted, the second is linted
/// (nothing to report), and the process does not abort (stack overflow).
#[test]
fn large_file_is_not_linted() {
    let p = Project::new("large");
    p.file(
        "big.vue",
        &format!("<script>\n{}a\n</script>\n", "a=".repeat(300 << 10)),
    )
    .file(
        "chain.vue",
        &format!(
            "<script>\nx = a{}\n</script>\n",
            ".a".repeat((511 << 10) / 2)
        ),
    );
    let r = p.run("", &["-f", "json", "-D", "script-indent", "big.vue"]);
    assert_eq!(r.code, 1, "{r:?}");
    let v = r.json();
    let [d] = &v["diagnostics"].as_array().unwrap()[..] else {
        panic!("{v}")
    };
    assert_eq!(
        (&d["code"], &d["severity"]),
        (&json!(""), &json!("error")),
        "{d}"
    );
    assert_eq!(d["message"], "file too large (>512 KiB), not linted", "{d}");
    let at = &d["labels"][0]["span"];
    assert_eq!((&at["line"], &at["column"]), (&json!(1), &json!(1)), "{d}");
    let r = p.run("", &["-f", "unix", "-D", "script-indent", "chain.vue"]);
    assert_eq!((r.code, r.unix()), (0, vec![]), "{r:?}");
}

/// Given expressions nested 5000 levels deep in a template and a script, and a file nested a
/// million levels deep
/// When the CLI lints the project
/// Then the process does not abort (stack overflow): the deepest file is one rule-less error at
/// 1:1 that it is not linted, exit 1 (60 000 brackets one after another are linted), and the
/// other files are still reported.
#[test]
fn deep_nesting_does_not_abort() {
    let n = 5000;
    let p = Project::new("deep");
    p.file(
        "e.vue",
        &format!(
            "<template><div>{{{{ {}a{} }}}}</div></template>\n",
            "(".repeat(n),
            ")".repeat(n)
        ),
    )
    .file(
        "s.vue",
        &format!(
            "<script>\nx = {}{}\n</script>\n",
            "[".repeat(n),
            "]".repeat(n)
        ),
    )
    .file("ok.vue", BARE)
    .file("d.vue", &deep(1_000_000))
    .file(
        "flat.vue",
        &format!("<script>\n{}</script>\n", "x({}[0]);\n".repeat(20_000)),
    );
    let r = p.run("", &["-f", "unix", "-D", "no-v-html", "flat.vue"]);
    assert_eq!((r.code, r.unix()), (0, vec![]), "{r:?}");
    let r = p.run("", &["-f", "json", "-D", "no-v-html", "d.vue"]);
    assert_eq!(r.code, 1, "{r:?}");
    let v = r.json();
    let [d] = &v["diagnostics"].as_array().unwrap()[..] else {
        panic!("{v}")
    };
    assert_eq!(
        (&d["code"], &d["severity"]),
        (&json!(""), &json!("error")),
        "{d}"
    );
    assert_eq!(
        d["message"], "file too deeply nested (>10000), not linted",
        "{d}"
    );
    let at = &d["labels"][0]["span"];
    assert_eq!((&at["line"], &at["column"]), (&json!(1), &json!(1)), "{d}");
    let r = p.run(
        "",
        &[
            "-f",
            "unix",
            "-D",
            "no-v-html",
            "-D",
            "one-component-per-file",
            "-D",
            "no-bare-strings-in-template",
        ],
    );
    assert_eq!(r.code, 1, "{r:?}");
    assert!(
        r.unix()
            .contains(&"ok.vue:1:14 vue-rs/no-bare-strings-in-template".to_string()),
        "{r:?}"
    );
}

/// Given a file starting with a BOM
/// When it is linted and fixed
/// Then the BOM is not a column (ESLint strips it) and `--fix` puts it back.
#[test]
fn bom_is_stripped_and_restored() {
    let p = Project::new("bom");
    p.file("b.vue", "\u{feff}<template><div></div></template>\n");
    let r = p.run("", &["-f", "unix", "-D", "html-self-closing", "b.vue"]);
    assert_eq!(r.unix(), ["b.vue:1:16 vue-rs/html-self-closing"]);
    let r = p.run(
        "",
        &[
            "--fix",
            "-D",
            "html-self-closing",
            "-D",
            "html-indent",
            "b.vue",
        ],
    );
    assert_eq!(r.code, 0, "{r:?}");
    assert_eq!(p.read("b.vue"), "\u{feff}<template><div /></template>\n");
}

/// Given 15 component options in reverse order, in a BOM + CRLF file
/// When `--fix` runs `order-in-components`, which moves one property per pass
/// Then it keeps going past ESLint's 10 passes until stable, and keeps the BOM and CRLF.
#[test]
fn fix_runs_until_stable() {
    let keys = [
        "watch",
        "methods",
        "computed",
        "setup",
        "data",
        "props",
        "model",
        "inject",
        "provide",
        "emits",
        "mixins",
        "filters",
        "directives",
        "components",
        "name",
    ];
    let body: String = keys.iter().map(|k| format!("  {k}: {{}},\r\n")).collect();
    let p = Project::new("passes");
    p.file(
        "a.vue",
        &format!("\u{feff}<script>\r\nexport default {{\r\n{body}}}\r\n</script>\r\n"),
    );
    let r = p.run("", &["--fix", "-D", "order-in-components", "a.vue"]);
    assert_eq!(r.code, 0, "{r:?}");
    let out = p.read("a.vue");
    assert!(
        out.starts_with("\u{feff}<script>\r\nexport default {\r\n  name: {},\r\n"),
        "{out:?}"
    );
    assert!(!out.replace("\r\n", "").contains('\n'), "{out:?}");
    let r = p.run("", &["-D", "order-in-components", "a.vue"]);
    assert_eq!(r.code, 0, "{r:?}");
}

/// Given a file whose name holds `,` and `:`
/// When the CLI prints GitHub annotations, or is asked for an unknown format
/// Then annotation properties are escaped, and the unknown format is a usage error (exit 2).
#[cfg(unix)]
#[test]
fn github_annotations_and_unknown_format() {
    let p = Project::new("github");
    p.file("a,b:c.vue", BARE);
    let r = p.run("", &["-f", "github", "-D", "no-bare-strings-in-template"]);
    assert!(
        r.out.starts_with("::error file=a%2Cb%3Ac.vue,line=1,"),
        "{r:?}"
    );
    assert!(
        r.out.contains("title=vue-rs/no-bare-strings-in-template::"),
        "{r:?}"
    );
    assert_eq!(p.run("", &["-f", "xml"]).code, 2);
}

/// Given a read-only file with a fixable problem
/// When `--fix` runs
/// Then the file is left alone and the run fails (exit 1) saying the fixes were not written.
#[cfg(unix)]
#[test]
fn fix_skips_read_only_files() {
    let p = Project::new("readonly");
    p.file("a.vue", "<template><div></div></template>\n")
        .chmod("a.vue", 0o444);
    if std::fs::OpenOptions::new()
        .write(true)
        .open(p.path("a.vue"))
        .is_ok()
    {
        return; // root ignores permissions
    }
    let r = p.run("", &["--fix", "-D", "html-self-closing", "a.vue"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(r.err.contains("a.vue"), "{r:?}");
    assert_eq!(p.read("a.vue"), "<template><div></div></template>\n");
}

/// Given a reader that closes stdout early (`| head`)
/// When the CLI prints many reports or the rule list
/// Then it exits quietly with its normal status, no panic.
#[cfg(unix)]
#[test]
fn closed_stdout_exits_quietly() {
    let p = Project::new("epipe");
    for i in 0..50 {
        p.file(&format!("a{i}.vue"), VFOR);
    }
    for args in [&["--no-oxlint", "-D", "all", "."][..], &["--rules"][..]] {
        let mut child = std::process::Command::new(BIN)
            .args(args)
            .current_dir(&p.0)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let out = child.wait_with_output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("panicked"), "{err}");
        assert!(
            matches!(out.status.code(), Some(0 | 1)),
            "{:?} {err}",
            out.status
        );
    }
}

/// Run the CLI in `p/<sub>` with `input` on stdin (editor mode, `--stdin-filename`).
fn run_stdin(p: &Project, sub: &str, args: &[&str], input: &str) -> Run {
    use std::io::Write as _;
    let mut child = std::process::Command::new(BIN)
        .args(args)
        .current_dir(p.0.join(sub))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // A usage error exits without reading stdin: a broken pipe here is expected.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = child.wait_with_output().unwrap();
    Run {
        code: out.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&out.stdout).into(),
        err: String::from_utf8_lossy(&out.stderr).into(),
    }
}

/// Apply one JSON `{offset, length, text}` edit to `text`.
fn apply(text: &str, fix: &Value) -> String {
    let at = fix["offset"].as_u64().unwrap() as usize;
    let end = at + fix["length"].as_u64().unwrap() as usize;
    format!(
        "{}{}{}",
        &text[..at],
        fix["text"].as_str().unwrap(),
        &text[end..]
    )
}

const BLANK: &str =
    "<template><a href=\"http://x\" target=\"_blank\">x</a><div></div></template>\n";

/// Given a project with a root config (one rule, an override turning it off under `legacy/`, an
/// ignore pattern) and a nested config under `sub/` with another rule
/// When an editor sends the buffer on stdin with `--stdin-filename` for paths that need not exist
/// Then the config, overrides and ignores of that path apply (an ignored path is a clean run), the
/// text on stdin wins over the file on disk, a BOM is not a column or an offset, oxlint is not run;
/// other paths, `--fix`, `--with-oxlint`, an empty name or a directory are usage errors (exit 2).
#[test]
fn stdin_filename_lints_the_buffer_as_that_path() {
    let p = Project::new("stdin");
    p.file(
        ".oxlintrc.json",
        &json!({
            "rules": {"vue-rs/html-self-closing": "error"},
            "overrides": [{"files": ["legacy/**"], "rules": {"vue-rs/html-self-closing": "off"}}],
            "ignorePatterns": ["gen/**"],
        })
        .to_string(),
    )
    .file(
        "sub/.oxlintrc.json",
        &json!({"rules": {"vue-rs/no-template-target-blank": "error"}}).to_string(),
    )
    .file("a.vue", BARE);
    let lint = |sub: &str, name: &str, extra: &[&str], input: &str| {
        let mut args = vec!["-f", "unix", "--stdin-filename", name];
        args.extend(extra);
        run_stdin(&p, sub, &args, input)
    };

    let r = lint("", "a.vue", &[], BLANK);
    assert_eq!(
        (r.code, r.unix()),
        (1, vec!["a.vue:1:56 vue-rs/html-self-closing".to_string()]),
        "{r:?}"
    );
    let r = lint("", "sub/deep/b.vue", &[], BLANK);
    assert_eq!(
        r.unix(),
        ["sub/deep/b.vue:1:30 vue-rs/no-template-target-blank"],
        "{r:?}"
    );
    let abs = p.path("sub/b.vue");
    let r = lint("sub", abs.to_str().unwrap(), &[], BLANK);
    assert_eq!(
        r.unix(),
        ["b.vue:1:30 vue-rs/no-template-target-blank"],
        "{r:?}"
    );
    let r = lint("", "x.vue", &[], &format!("\u{feff}{BLANK}"));
    assert_eq!(r.unix(), ["x.vue:1:56 vue-rs/html-self-closing"], "{r:?}");
    let offsets = |input: &str| {
        let r = run_stdin(&p, "", &["-f", "json", "--stdin-filename", "x.vue"], input);
        let d = &r.json()["diagnostics"][0];
        assert!(d["fix"].is_object(), "{r:?}");
        (
            d["labels"][0]["span"]["offset"].clone(),
            d["fix"]["offset"].clone(),
        )
    };
    assert_eq!(offsets(&format!("\u{feff}{BLANK}")), offsets(BLANK));

    for (name, extra) in [
        ("legacy/c.vue", &[][..]),
        ("gen/d.vue", &[][..]),
        ("e.vue", &["--ignore-pattern", "e.vue"][..]),
    ] {
        let r = lint("", name, extra, BLANK);
        assert_eq!((r.code, r.unix()), (0, vec![]), "{name}: {r:?}");
    }
    let r = run_stdin(
        &p,
        "",
        &["-f", "json", "--stdin-filename", "gen/d.vue"],
        BLANK,
    );
    assert_eq!(r.json()["diagnostics"], json!([]), "{r:?}");

    for extra in [
        &["b.vue"][..],
        &["--fix"],
        &["--fix-suggestions"],
        &["--with-oxlint"],
        &["--", "--quiet"],
    ] {
        assert_eq!(lint("", "a.vue", extra, BLANK).code, 2, "{extra:?}");
    }
    // Not a file to lint: empty, or an existing directory.
    for name in ["", "sub"] {
        assert_eq!(lint("", name, &[], BLANK).code, 2, "{name:?}");
    }
    // oxlint is never run on the buffer (it would lint the file on disk), even when installed.
    #[cfg(unix)]
    {
        p.fake_oxlint(
            r#"echo '{"diagnostics": [{"message": "from oxlint", "code": "eslint(x)", "severity": "warning", "filename": "a.vue", "labels": [{"span": {"offset": 0, "length": 1, "line": 1, "column": 1}}]}], "number_of_files": 1}'"#,
        );
        let r = run_stdin(&p, "", &["-f", "json", "--stdin-filename", "a.vue"], BLANK);
        assert!(!r.out.contains("from oxlint"), "{r:?}");
        assert_eq!(
            r.json()["diagnostics"].as_array().unwrap().len(),
            1,
            "{r:?}"
        );
    }
    assert_eq!(p.read("a.vue"), BARE);
}

/// Given a BOM file with one fixable problem, a file whose only problem has a suggestion, and CRLF
/// files of both kinds whose edits insert line breaks
/// When an editor asks for `-f json` and applies the reported `fix` / first suggestion's `fix`
/// Then it gets the text `--fix` / `--fix-suggestions` writes (offsets count from after the BOM; in
/// a CRLF file inserted line breaks are CRLF).
#[test]
fn json_fix_and_suggestion_edits_match_fix_output() {
    let p = Project::new("jsonfix");
    let fixable = "\u{feff}<template><div></div></template>\n";
    let suggest = "<template><a href=\"http://x\" target=\"_blank\">x</a></template>\n";
    p.file("f.vue", fixable).file("s.vue", suggest);
    let mut rules = vec!["-D", "html-self-closing", "-D", "no-template-target-blank"];
    let diag = |rules: &[&str], name: &str, text: &str| {
        let mut args = vec!["-f", "json", "--stdin-filename", name];
        args.extend(rules);
        let j = run_stdin(&p, "", &args, text).json();
        assert_eq!(j["diagnostics"].as_array().unwrap().len(), 1, "{j}");
        j["diagnostics"][0].clone()
    };
    let fix = |rules: &[&str], extra: &str, name: &str| {
        let mut args = vec![extra];
        args.extend(rules);
        args.push(name);
        p.run("", &args);
        p.read(name)
    };

    let d = diag(&rules, "f.vue", fixable);
    assert_eq!(d["fixable"], true);
    let body = fixable.trim_start_matches('\u{feff}');
    let edited = format!("\u{feff}{}", apply(body, &d["fix"]));
    assert_eq!(edited, fix(&rules, "--fix", "f.vue"));

    let d = diag(&rules, "s.vue", suggest);
    assert_eq!(
        (d["fixable"].clone(), d["fix"].clone()),
        (json!(false), Value::Null)
    );
    let edited = apply(suggest, &d["suggestions"][0]["fix"]);
    assert!(d["suggestions"][0]["desc"].is_string());
    assert_eq!(edited, fix(&rules, "--fix-suggestions", "s.vue"));
    assert_ne!(edited, suggest);

    // CRLF files: edits inserting line breaks carry CRLF, as `--fix` writes them.
    rules = vec![
        "-D",
        "max-attributes-per-line",
        "-D",
        "require-name-property",
    ];
    let crlf_fix = "<template>\r\n  <div a=\"1\" b=\"2\"></div>\r\n</template>\r\n";
    let crlf_suggest =
        "<script>\r\nexport default {\r\n  data() { return {} }\r\n}\r\n</script>\r\n";
    p.file("cf.vue", crlf_fix).file("cs.vue", crlf_suggest);
    let d = diag(&rules, "cf.vue", crlf_fix);
    let edited = apply(crlf_fix, &d["fix"]);
    assert_eq!(edited, fix(&rules, "--fix", "cf.vue"));
    let d = diag(&rules, "cs.vue", crlf_suggest);
    let edited = apply(crlf_suggest, &d["suggestions"][0]["fix"]);
    assert_eq!(edited, fix(&rules, "--fix-suggestions", "cs.vue"));
    for e in [&edited, &p.read("cf.vue")] {
        assert!(!e.replace("\r\n", "").contains('\n'), "{e:?}");
    }
}

/// Given a template of 9000 nested `!` (ESLint reports every `!!` pair, each fix holding the whole
/// inner text: ~40 MB in all) and a file with one `!!a`
/// When the CLI lints both with `no-implicit-coercion` in JSON
/// Then every pair is reported; fixes are kept, innermost first, while their text fits 32 MiB, the
/// rest have none; one warning names the big file, and the small file keeps its fix.
#[test]
fn fix_text_over_budget_is_omitted() {
    let p = Project::new("fix-budget");
    let n = 9000;
    p.file(
        "big.vue",
        &format!("<template><p>{{{{ {}a }}}}</p></template>\n", "!".repeat(n)),
    )
    .file("ok.vue", "<template><p>{{ !!a }}</p></template>\n");
    let r = p.run(
        "",
        &[
            "-f",
            "json",
            "-D",
            "no-implicit-coercion",
            "big.vue",
            "ok.vue",
        ],
    );
    let warnings: Vec<_> = r
        .err
        .lines()
        .filter(|l| l.starts_with("warning:"))
        .collect();
    assert_eq!(
        warnings,
        ["warning: big.vue: fixes omitted: fix text over 32 MiB"],
        "{}",
        r.err
    );
    let j = r.json();
    let of = |f: &str| -> Vec<Value> {
        let mut ds: Vec<Value> = j["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["filename"] == f)
            .cloned()
            .collect();
        ds.sort_by_key(|d| d["labels"][0]["span"]["offset"].as_u64());
        ds
    };
    let big = of("big.vue");
    assert_eq!(big.len(), n - 1);
    // Outer pairs come first: the ones without a fix, then the kept (inner) ones.
    let kept = big.iter().skip_while(|d| d["fix"].is_null()).count();
    assert!(0 < kept && kept < n - 1, "{kept} of {} kept", n - 1);
    assert!(big[n - 1 - kept..].iter().all(|d| d["fix"].is_object()));
    let bytes: usize = big
        .iter()
        .filter_map(|d| d["fix"]["text"].as_str())
        .map(str::len)
        .sum();
    assert!(bytes <= 32 << 20 && bytes > 31 << 20, "{bytes}");
    let ok = of("ok.vue");
    assert_eq!(ok.len(), 1);
    assert_eq!(ok[0]["fix"]["text"], "Boolean(a)");
}

/// Given `!!` before a 70-character expression and before `a` in a template
/// When `no-implicit-coercion` reports them in JSON
/// Then the long recommendation is shown shortened to 60 characters (`…`; nested `!!!…` would make
/// messages quadratic), the short one whole as ESLint shows it, and both fixes are the whole text.
#[test]
fn implicit_coercion_long_recommendation_is_shortened() {
    let p = Project::new("coercion");
    let long = format!("a{}", ".b".repeat(30)) + "c0";
    let text = format!("<template><p>{{{{ !!{long} }}}}{{{{ !!a }}}}</p></template>\n");
    let r = run_stdin(
        &p,
        "",
        &[
            "-f",
            "json",
            "--stdin-filename",
            "c.vue",
            "-D",
            "no-implicit-coercion",
        ],
        &text,
    );
    let j = r.json();
    let ds = j["diagnostics"].as_array().unwrap();
    let got: Vec<_> = ds
        .iter()
        .map(|d| {
            (
                d["message"].as_str().unwrap(),
                d["fix"]["text"].as_str().unwrap(),
            )
        })
        .collect();
    let shown: String = format!("Boolean({long})").chars().take(59).collect();
    assert_eq!(
        got,
        [
            (
                &*format!("Unexpected implicit coercion encountered. Use `{shown}…` instead."),
                &*format!("Boolean({long})")
            ),
            (
                "Unexpected implicit coercion encountered. Use `Boolean(a)` instead.",
                "Boolean(a)"
            ),
        ],
        "{j}"
    );
}

/// Given `--lsp` with another option or a path
/// When the CLI starts
/// Then it is a usage error (exit 2) saying `--lsp` takes nothing else.
#[test]
fn lsp_takes_no_other_option() {
    let p = Project::new("cli-lsp-alone");
    for extra in [&["-f", "json"][..], &["a.vue"], &["--no-oxlint"]] {
        let mut args = vec!["--lsp"];
        args.extend(extra);
        let r = p.run("", &args);
        assert_eq!(r.code, 2, "{extra:?} {r:?}");
        assert!(r.err.contains("--lsp: no other options"), "{r:?}");
    }
}
