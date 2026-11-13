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

/// Given expressions nested 5000 levels deep in a template and a script
/// When the CLI lints the project
/// Then the process does not abort (stack overflow) and the other files are still reported.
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
    .file("ok.vue", BARE);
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
