//! Stories: the language server (`--lsp`). [`Server`] is driven directly, the way the stdio loop
//! drives it; the CLI's `-f json` and `--fix` on the same text are the oracle for diagnostics and
//! edits. The last stories run the real binary over stdio.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lsp_types::{
    CodeAction, CodeActionKind, DiagnosticSeverity, DocumentChange, Edit, InitializeParams,
    MessageType, Position, Range, TextEdit, Uri, WorkspaceEdit,
};
use oxlint_vue_rs::lsp::text::{Encoding, file_path, file_uri};
use oxlint_vue_rs::lsp::{FIX_ALL, Note, Publish, SOURCE, Server};

use crate::common::*;
use crate::model_lsp_text::model;

const RULES: &str = r#"{"rules": {
    "vue-rs/html-self-closing": "error",
    "vue-rs/no-template-target-blank": "warn",
    "vue-rs/max-attributes-per-line": "error",
    "vue-rs/attributes-order": "error",
    "vue-rs/require-name-property": "warn"
}}"#;

/// Texts with fixes and suggestions in every shape of text: ASCII, Cyrillic, emoji (UTF-16
/// surrogate pairs), CRLF, a lone CR, a BOM, a script parse error.
const TEXTS: &[&str] = &[
    "<template>\n  <div a=\"1\" b=\"2\"></div>\n  <a href=\"http://x\" target=\"_blank\">x</a>\n</template>\n",
    "<template>\n  <p title=\"привет 😀\">😀 мир</p><div class=\"я\" id=\"😀\"></div>\n  <a href=\"http://😀\" target=\"_blank\">я</a>\n</template>\n",
    "<template>\r\n  <div a=\"1\" b=\"2\"></div>\r\n</template>\r\n<script>\r\nexport default {\r\n  data() { return {} }\r\n}\r\n</script>\r\n",
    "<template>\n  <p>a\rb😀</p><div id=\"😀\" class=\"я\"></div>\n</template>\n",
    "\u{feff}<template>\n  <div title=\"ё\" a=\"1\"></div>\n</template>\n",
    "<template><div></div></template>\n<script>\nlet = ;\n</script>\n",
];

/// A file URI (`file:///C:/…` on Windows), every byte but `[A-Za-z0-9/._-:]` percent-encoded.
fn uri(p: &std::path::Path) -> Uri {
    // `C:\a\b` → `file:///C:/a/b` on Windows; POSIX paths already start with `/`.
    let mut path = p.to_str().unwrap().replace('\\', "/");
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    let mut u = String::from("file://");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"/._-:".contains(&b) {
            u.push(b as char);
        } else {
            u.push_str(&format!("%{b:02X}"));
        }
    }
    Uri(u)
}

/// A server for a client rooted at `p` (UTF-8 positions when `utf8`, versioned edits when
/// `versioned`), with `opts` as `initializationOptions`.
fn server(p: &Project, utf8: bool, versioned: bool, opts: Value) -> Server {
    let enc = if utf8 {
        json!(["utf-8", "utf-16"])
    } else {
        json!(["utf-16"])
    };
    let params: InitializeParams = serde_json::from_value(json!({
        "processId": null,
        "rootUri": uri(&p.0).0,
        "capabilities": {
            "general": {"positionEncodings": enc},
            "workspace": {"workspaceEdit": {"documentChanges": versioned}},
        },
        "initializationOptions": opts,
    }))
    .unwrap();
    let s = Server::new(&params, std::path::Path::new("/"));
    let want = if utf8 { "utf-8" } else { "utf-16" };
    assert_eq!(
        s.initialize_result()["capabilities"]["positionEncoding"],
        want
    );
    s
}

fn enc(utf8: bool) -> Encoding {
    if utf8 {
        Encoding::Utf8
    } else {
        Encoding::Utf16
    }
}

/// Byte offset of a position (the model's inverse).
fn offset(text: &str, p: Position, utf8: bool) -> usize {
    (0..=text.len())
        .filter(|&o| text.is_char_boundary(o))
        .find(|&o| model(text, o, enc(utf8)) == p)
        .unwrap_or_else(|| panic!("no offset for {p:?} in {text:?}"))
}

/// The text edits of a workspace edit for `uri`; versioned ones must name `version`.
fn edits(e: &WorkspaceEdit, uri: &Uri, version: i32) -> Vec<TextEdit> {
    match (&e.changes, &e.document_changes) {
        (Some(c), None) => c[uri].clone(),
        (None, Some(dc)) => {
            let [DocumentChange::TextDocumentEdit(d)] = &dc[..] else {
                panic!("{e:?}")
            };
            assert_eq!(d.text_document.text_document_identifier.uri, *uri);
            assert_eq!(d.text_document.version, Some(version));
            d.edits
                .iter()
                .map(|x| match x {
                    Edit::TextEdit(t) => t.clone(),
                    x => panic!("{x:?}"),
                })
                .collect()
        }
        _ => panic!("{e:?}"),
    }
}

/// `text` with an action's single edit applied.
fn apply(text: &str, a: &CodeAction, uri: &Uri, version: i32, utf8: bool) -> String {
    let es = edits(a.edit.as_ref().unwrap(), uri, version);
    let [e] = &es[..] else { panic!("{a:?}") };
    let (s, t) = (
        offset(text, e.range.start, utf8),
        offset(text, e.range.end, utf8),
    );
    format!("{}{}{}", &text[..s], e.new_text, &text[t..])
}

/// `text` with a CLI JSON `{offset, length, text}` edit (offsets after the BOM) applied.
fn apply_cli(text: &str, fix: &Value) -> String {
    let bom = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let at = bom + fix["offset"].as_u64().unwrap() as usize;
    let end = at + fix["length"].as_u64().unwrap() as usize;
    format!(
        "{}{}{}",
        &text[..at],
        fix["text"].as_str().unwrap(),
        &text[end..]
    )
}

/// The CLI's JSON diagnostics of `text` written as `p/<rel>`.
fn cli(p: &Project, rel: &str, text: &str) -> Vec<Value> {
    p.file(rel, text);
    let j = p.run("", &["-f", "json", rel]).json();
    j["diagnostics"].as_array().unwrap().clone()
}

/// `(range, code, error)` of a diagnostic, comparable between the CLI and the server.
type Key = (Range, Option<String>, bool);

fn cli_key(text: &str, d: &Value, utf8: bool) -> Key {
    let bom = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let s = &d["labels"][0]["span"];
    let at = bom + s["offset"].as_u64().unwrap() as usize;
    let end = at + s["length"].as_u64().unwrap() as usize;
    let code = d["code"]
        .as_str()
        .filter(|c| !c.is_empty())
        .map(String::from);
    let range = Range::new(model(text, at, enc(utf8)), model(text, end, enc(utf8)));
    (range, code, d["severity"] == "error")
}

fn lsp_key(d: &lsp_types::Diagnostic) -> Key {
    let code = d.code.as_ref().map(|c| match c {
        lsp_types::Code::String(s) => s.clone(),
        c => panic!("{c:?}"),
    });
    (d.range, code, d.severity == Some(DiagnosticSeverity::Error))
}

/// The one publish for `uri`.
fn only<'a>(ps: &'a [Publish], uri: &Uri) -> &'a Publish {
    let [p] = ps else { panic!("{ps:?}") };
    assert_eq!(p.uri, *uri);
    p
}

/// Given open `.vue` documents of every text shape, in a client with UTF-8 or UTF-16 positions
/// When the server publishes
/// Then each document gets the CLI's diagnostics of the same text: ranges from its byte spans
/// (BOM, CRLF, lone CR, surrogate pairs), `vue-rs/<rule>` codes linking to the rule docs (a parse
/// error has neither), severities, our source, the document's version.
#[test]
fn diagnostics_are_the_cli_reports() {
    let p = Project::new("lsp-diags");
    p.file(".oxlintrc.json", RULES);
    for utf8 in [true, false] {
        let mut s = server(&p, utf8, false, Value::Null);
        for (i, text) in TEXTS.iter().enumerate() {
            let rel = format!("t{i}.vue");
            let u = uri(&p.path(&rel));
            s.open(u.clone(), 7, text.to_string());
            let ps = s.publish();
            let pubd = only(&ps, &u);
            assert_eq!(pubd.version, Some(7));
            let mut want: Vec<Key> = cli(&p, &rel, text)
                .iter()
                .map(|d| cli_key(text, d, utf8))
                .collect();
            let mut got: Vec<Key> = pubd.diagnostics.iter().map(lsp_key).collect();
            want.sort_by_key(|k| format!("{k:?}"));
            got.sort_by_key(|k| format!("{k:?}"));
            assert!(!want.is_empty(), "{text:?}");
            assert_eq!(got, want, "{text:?} utf8={utf8}");
            for d in &pubd.diagnostics {
                assert_eq!(d.source.as_deref(), Some(SOURCE));
                let href = lsp_key(d).1.map(|c| {
                    let rule = c.strip_prefix("vue-rs/").unwrap();
                    format!("https://eslint.vuejs.org/rules/{rule}.html")
                });
                assert_eq!(d.code_description.as_ref().map(|c| c.href.0.clone()), href);
            }
        }
        assert_eq!(s.take_notes(), []);
    }
}

/// Given an open document
/// When several changes arrive before the server publishes
/// Then one publish goes out, for the latest version and its text; with nothing new, none.
#[test]
fn rapid_changes_publish_only_the_latest_version() {
    let p = Project::new("lsp-rapid");
    p.file(".oxlintrc.json", RULES);
    let mut s = server(&p, false, false, Value::Null);
    let u = uri(&p.path("a.vue"));
    s.open(u.clone(), 1, TEXTS[0].into());
    s.change(&u, 2, TEXTS[1].into());
    s.change(&u, 3, TEXTS[3].into());
    s.change(&u, 4, TEXTS[4].into());
    let ps = s.publish();
    let pubd = only(&ps, &u);
    assert_eq!(pubd.version, Some(4));
    let want: Vec<Key> = cli(&p, "a.vue", TEXTS[4])
        .iter()
        .map(|d| cli_key(TEXTS[4], d, false))
        .collect();
    assert_eq!(
        pubd.diagnostics.iter().map(lsp_key).collect::<Vec<_>>(),
        want
    );
    assert_eq!(s.publish(), []);
}

/// Given published diagnostics with fixes and suggestions (CRLF and BOM texts too)
/// When the client asks for code actions at each diagnostic
/// Then there is a preferred "Fix: <message>" whose edit gives the text the CLI's JSON `fix` gives,
/// and one action per suggestion with its description and the CLI's suggestion edit; with
/// unversioned and versioned edits.
#[test]
fn quick_fixes_and_suggestions_are_the_cli_edits() {
    let p = Project::new("lsp-quickfix");
    p.file(".oxlintrc.json", RULES);
    let (mut fixes, mut suggestions) = (0, 0);
    for (utf8, versioned) in [(true, false), (false, true)] {
        let mut s = server(&p, utf8, versioned, Value::Null);
        for (i, text) in TEXTS.iter().enumerate() {
            let rel = format!("q{i}.vue");
            let u = uri(&p.path(&rel));
            s.open(u.clone(), 3, text.to_string());
            let ps = s.publish();
            let pubd = only(&ps, &u);
            for d in cli(&p, &rel, text) {
                let key = cli_key(text, &d, utf8);
                let diag = pubd.diagnostics.iter().find(|x| lsp_key(x) == key).unwrap();
                let quick = CodeActionKind::QuickFix;
                let actions: Vec<CodeAction> = s
                    .code_actions(&u, diag.range, std::slice::from_ref(diag), Some(&[quick]))
                    .into_iter()
                    .filter(|a| a.diagnostics.as_deref() == Some(std::slice::from_ref(diag)))
                    .collect();
                let mut want = Vec::new();
                if !d["fix"].is_null() {
                    let title = format!("Fix: {}", d["message"].as_str().unwrap());
                    want.push((title, Some(true), apply_cli(text, &d["fix"])));
                    fixes += 1;
                }
                for sg in d["suggestions"].as_array().into_iter().flatten() {
                    let title = sg["desc"].as_str().unwrap().to_string();
                    want.push((title, None, apply_cli(text, &sg["fix"])));
                    suggestions += 1;
                }
                let got: Vec<_> = actions
                    .iter()
                    .map(|a| {
                        assert_eq!(a.kind, Some(CodeActionKind::QuickFix));
                        let after = apply(text, a, &u, 3, utf8);
                        (a.title.clone(), a.is_preferred, after)
                    })
                    .collect();
                assert_eq!(got, want, "{text:?}");
            }
        }
    }
    assert!(fixes > 0 && suggestions > 0, "{fixes} {suggestions}");
}

/// Given a BOM + CRLF document whose element has 14 attributes in reverse `attributes-order`
/// (one move per fix pass, more than ESLint's 10 passes, mixed with layout fixes)
/// When the client asks for fix all (as `only` or among all actions)
/// Then it is one versioned edit that gives exactly what `--fix --no-oxlint` writes, the fixed text
/// lints clean; a `quickfix`-only request has no fix all; the `--fix` loop runs once per version,
/// however often the lightbulb asks.
#[test]
fn fix_all_is_the_cli_fix() {
    let attrs = [
        "v-text=\"t\"",
        "@click=\"f\"",
        "title=\"x\"",
        "class=\"c\"",
        "v-custom=\"x\"",
        "v-model=\"m\"",
        "v-slot=\"s\"",
        "key=\"k\"",
        "ref=\"r\"",
        "id=\"i\"",
        "v-once",
        "v-if=\"ok\"",
        "v-for=\"x in xs\"",
        "is=\"comp\"",
    ];
    let text = format!(
        "\u{feff}<template>\r\n  <div {}></div>\r\n</template>\r\n",
        attrs.join(" ")
    );
    let p = Project::new("lsp-fixall");
    p.file(".oxlintrc.json", RULES).file("a.vue", &text);
    let r = p.run("", &["--fix", "a.vue"]);
    assert_eq!(r.code, 0, "{r:?}");
    let fixed = p.read("a.vue");
    assert_ne!(fixed, text);

    let mut s = server(&p, false, true, Value::Null);
    let u = uri(&p.path("a.vue"));
    s.open(u.clone(), 5, text.clone());
    s.publish();
    let fix_all = CodeActionKind::Custom(FIX_ALL.into());
    for only in [Some(vec![CodeActionKind::SourceFixAll]), None] {
        let actions = s.code_actions(&u, Range::default(), &[], only.as_deref());
        let all: Vec<&CodeAction> = actions
            .iter()
            .filter(|a| a.kind.as_ref() == Some(&fix_all))
            .collect();
        let [a] = &all[..] else { panic!("{actions:?}") };
        assert_eq!(apply(&text, a, &u, 5, false), fixed);
    }
    let quick = s.code_actions(&u, Range::default(), &[], Some(&[CodeActionKind::QuickFix]));
    assert!(!quick.iter().any(|a| a.kind.as_ref() == Some(&fix_all)));
    assert_eq!(s.fix_all_runs(), 1);

    s.change(&u, 6, fixed.clone());
    assert_eq!(only(&s.publish(), &u).diagnostics, []);
    assert_eq!(s.code_actions(&u, Range::default(), &[], None), []);
    assert_eq!(s.fix_all_runs(), 1);
}

/// Given published diagnostics of version 2
/// When code actions are asked with our diagnostics of version 1 (the client is behind)
/// Then there are none; with those of version 2, there are.
#[test]
fn stale_version_gets_no_actions() {
    let p = Project::new("lsp-stale");
    p.file(".oxlintrc.json", RULES);
    let mut s = server(&p, false, false, Value::Null);
    let u = uri(&p.path("a.vue"));
    s.open(u.clone(), 1, TEXTS[4].into());
    s.change(&u, 2, TEXTS[0].into());
    let ps = s.publish();
    let mut diags = only(&ps, &u).diagnostics.clone();
    let all = Range::new(Position::new(0, 0), Position::new(9, 0));
    assert_ne!(s.code_actions(&u, all, &diags, None), []);
    for d in &mut diags {
        d.data = Some(json!({"version": 1}));
    }
    assert_eq!(s.code_actions(&u, all, &diags, None), []);
}

/// Given a document published at version 1, then changed to version 2 while the client still has
/// the diagnostics of version 1
/// When fix all is asked by kind (`only`, as on save) with those diagnostics; then quick fixes
/// with them
/// Then fix all comes, the edit of version 2's text (as with no diagnostics); quick fixes do not.
#[test]
fn stale_diagnostics_still_get_fix_all_by_kind() {
    let p = Project::new("lsp-stale-fixall");
    p.file(".oxlintrc.json", RULES);
    let mut s = server(&p, false, false, Value::Null);
    let u = uri(&p.path("a.vue"));
    s.open(u.clone(), 1, TEXTS[0].into());
    let v1 = only(&s.publish(), &u).diagnostics.clone();
    assert!(!v1.is_empty());
    let v2 = "<template>\n  <div></div>\n</template>\n";
    s.change(&u, 2, v2.into());
    let all = Range::new(Position::new(0, 0), Position::new(9, 0));
    let kind = [CodeActionKind::Custom(FIX_ALL.into())];
    let stale = s.code_actions(&u, all, &v1, Some(&kind));
    let [a] = &stale[..] else { panic!("{stale:?}") };
    assert_eq!(a.kind.as_ref(), Some(&kind[0]));
    let fixed = apply(v2, a, &u, 2, false);
    assert_ne!(fixed, v2);
    let fresh = s.code_actions(&u, all, &[], Some(&kind));
    let [b] = &fresh[..] else { panic!("{fresh:?}") };
    assert_eq!(apply(v2, b, &u, 2, false), fixed);
    let quick = [CodeActionKind::QuickFix];
    assert_eq!(s.code_actions(&u, all, &v1, Some(&quick)), []);
}

/// Given a broken `.oxlintrc.json` and two open documents
/// When the server publishes, and again after the config is repaired and reported changed
/// Then both get empty diagnostics and the error is shown once; then they are linted.
#[test]
fn broken_config_is_shown_once_without_diagnostics() {
    let p = Project::new("lsp-broken");
    p.file(".oxlintrc.json", "{ \"rules\": ");
    let mut s = server(&p, false, false, Value::Null);
    for n in ["a.vue", "b.vue"] {
        s.open(uri(&p.path(n)), 1, TEXTS[0].into());
    }
    let ps = s.publish();
    assert_eq!(ps.len(), 2);
    assert!(ps.iter().all(|x| x.diagnostics.is_empty()), "{ps:?}");
    let notes = s.take_notes();
    let [Note::Show(m)] = &notes[..] else {
        panic!("{notes:?}")
    };
    assert_eq!(m.kind, MessageType::Error);
    p.file(".oxlintrc.json", RULES);
    s.configs_changed();
    let ps = s.publish();
    assert!(ps.iter().all(|x| !x.diagnostics.is_empty()), "{ps:?}");
    assert_eq!(s.take_notes(), []);
}

/// Given a config with an unknown rule and `ignorePatterns`
/// When an ignored and a linted document are published
/// Then the ignored one gets empty diagnostics, the other its reports, and the unknown rule is
/// logged once as a warning.
#[test]
fn ignored_files_and_config_warnings() {
    let p = Project::new("lsp-ignore");
    p.file(
        ".oxlintrc.json",
        r#"{"ignorePatterns": ["gen/**"], "rules": {"vue-rs/html-self-closing": "error", "vue-rs/no-such-rule": "warn"}}"#,
    );
    let mut s = server(&p, false, false, Value::Null);
    let (gen_uri, src) = (uri(&p.path("gen/a.vue")), uri(&p.path("src/a.vue")));
    s.open(gen_uri.clone(), 1, TEXTS[0].into());
    s.open(src.clone(), 1, TEXTS[0].into());
    let ps = s.publish();
    let of = |u: &Uri| ps.iter().find(|x| x.uri == *u).unwrap().diagnostics.len();
    assert_eq!((of(&gen_uri), of(&src)), (0, 1));
    let notes = s.take_notes();
    let [Note::Log(m)] = &notes[..] else {
        panic!("{notes:?}")
    };
    assert_eq!(m.kind, MessageType::Warning);
    assert!(m.message.contains("vue-rs/no-such-rule"), "{m:?}");
}

/// Given a document of 9000 nested `!` whose fixes are over 32 MiB of text
/// When it is published
/// Then every `!!` pair is a diagnostic, and the cut is logged once as a warning naming the file.
#[test]
fn fix_text_over_budget_is_logged_once() {
    // The linter recurses per level: the server thread's stack, as `--lsp` runs it.
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(|| {
            let p = Project::new("lsp-fix-budget");
            p.file(
                ".oxlintrc.json",
                r#"{"rules": {"vue-rs/no-implicit-coercion": "error"}}"#,
            );
            let mut s = server(&p, false, false, Value::Null);
            let u = uri(&p.path("a.vue"));
            let text = format!(
                "<template><p>{{{{ {}a }}}}</p></template>\n",
                "!".repeat(9000)
            );
            s.open(u.clone(), 1, text);
            assert_eq!(only(&s.publish(), &u).diagnostics.len(), 8999);
            let notes = s.take_notes();
            let [Note::Log(m)] = &notes[..] else {
                panic!("{notes:?}")
            };
            assert_eq!(m.kind, MessageType::Warning);
            assert!(
                m.message
                    .ends_with("a.vue: fixes omitted: fix text over 32 MiB"),
                "{m:?}"
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Given an open document with diagnostics, and a non-`.vue` document
/// When they are closed
/// Then the `.vue` one gets empty diagnostics once and has no actions; the other was never ours.
#[test]
fn close_clears_diagnostics() {
    let p = Project::new("lsp-close");
    p.file(".oxlintrc.json", RULES);
    let mut s = server(&p, false, false, Value::Null);
    let (u, ts) = (uri(&p.path("a.vue")), uri(&p.path("a.ts")));
    s.open(u.clone(), 1, TEXTS[0].into());
    s.open(ts.clone(), 1, "let x = 1".into());
    let ps = s.publish();
    assert!(!only(&ps, &u).diagnostics.is_empty());
    let ps = s.close(&u);
    assert_eq!(only(&ps, &u).diagnostics, []);
    assert_eq!(s.close(&ts), []);
    assert_eq!(s.publish(), []);
    assert_eq!(s.code_actions(&u, Range::default(), &[], None), []);
}

/// Given `file://` URIs: local, percent-encoded, with a drive, and a UNC share
/// When they are read as paths on POSIX and on Windows
/// Then POSIX keeps the path as written; Windows drops the slash before a drive and spells a
/// share `\\server\share\…`.
#[test]
fn file_uris_are_paths() {
    let cases = [
        (
            "file:///home/a%20b/x.vue",
            "/home/a b/x.vue",
            "/home/a b/x.vue",
        ),
        ("file:///c%3A/p/x.vue", "/c:/p/x.vue", "c:/p/x.vue"),
        (
            "file://server/share/x.vue",
            "server/share/x.vue",
            r"\\server\share\x.vue",
        ),
    ];
    for (uri, posix, windows) in cases {
        assert_eq!(file_path(uri, false).as_deref(), Some(posix), "{uri}");
        assert_eq!(file_path(uri, true).as_deref(), Some(windows), "{uri}");
    }
    assert_eq!(file_path("untitled:x.vue", false), None);
    // And back: a path's URI reads as the path.
    for (path, windows, uri) in [
        ("/home/a b/я.json", false, "file:///home/a%20b/%D1%8F.json"),
        (r"c:\p q\x.json", true, "file:///c:/p%20q/x.json"),
        (r"\\server\share\x.json", true, "file://server/share/x.json"),
    ] {
        assert_eq!(file_uri(path, windows), uri);
        let back = file_path(uri, windows).unwrap();
        assert_eq!(back.replace('/', if windows { r"\" } else { "/" }), path);
    }
}

// -------------------------------------------------------------------------------------------------
// The real binary over stdio. Every wait has a guard deadline: a hang fails the story.

const GUARD: Duration = Duration::from_secs(20);

/// `oxlint-vue-rs --lsp` in a project, its messages read by a thread into a channel.
struct Lsp {
    c: Child,
    rx: mpsc::Receiver<Value>,
}

impl Lsp {
    fn spawn(p: &Project) -> Lsp {
        let mut c = Command::new(BIN)
            .arg("--lsp")
            .current_dir(&p.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(c.stdout.take().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some(m) = read_message(&mut out) {
                if tx.send(m).is_err() {
                    break;
                }
            }
        });
        Lsp { c, rx }
    }

    fn raw(&mut self, bytes: &[u8]) {
        let stdin = self.c.stdin.as_mut().unwrap();
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    fn send(&mut self, v: Value) {
        let body = v.to_string();
        self.raw(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// The next message `want` matches; the ones before it are returned too.
    fn until(&mut self, want: impl Fn(&Value) -> bool) -> (Value, Vec<Value>) {
        let mut before = Vec::new();
        loop {
            let m = match self.rx.recv_timeout(GUARD) {
                Ok(m) => m,
                Err(e) => {
                    self.c.kill().ok();
                    let mut err = String::new();
                    self.c.stderr.take().unwrap().read_to_string(&mut err).ok();
                    panic!("no message from the server: {e:?}; before: {before:?}; stderr: {err}")
                }
            };
            if want(&m) {
                return (m, before);
            }
            before.push(m);
        }
    }

    /// A request's response.
    fn request(&mut self, id: i32, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.until(|m| m["id"] == id && m.get("method").is_none()).0
    }

    /// The next `publishDiagnostics`.
    fn published(&mut self) -> Value {
        self.until(|m| m["method"] == "textDocument/publishDiagnostics")
            .0["params"]
            .clone()
    }

    fn initialize(&mut self, p: &Project, capabilities: Value, options: Value) {
        let r = self.request(
            1,
            "initialize",
            json!({"processId": null, "rootUri": uri(&p.0).0, "capabilities": capabilities,
                "initializationOptions": options}),
        );
        assert!(r["result"]["capabilities"].is_object(), "{r}");
        self.notify("initialized", json!({}));
    }

    /// The exit code and stderr, once the process ends.
    fn exit(mut self) -> (Option<i32>, String) {
        let deadline = Instant::now() + GUARD;
        let status = loop {
            if let Some(s) = self.c.try_wait().unwrap() {
                break s;
            }
            if Instant::now() > deadline {
                self.c.kill().ok();
                panic!("the server did not exit");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut err = String::new();
        self.c
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut err)
            .unwrap();
        (status.code(), err)
    }
}

/// The next message on the server's stdout; `None` at its end.
fn read_message(out: &mut impl BufRead) -> Option<Value> {
    let mut len = 0;
    loop {
        let mut h = String::new();
        if out.read_line(&mut h).ok()? == 0 {
            return None;
        }
        if h == "\r\n" {
            break;
        }
        if let Some(n) = h.strip_prefix("Content-Length: ") {
            len = n.trim().parse().unwrap();
        }
    }
    let mut buf = vec![0; len];
    out.read_exact(&mut buf).ok()?;
    Some(serde_json::from_slice(&buf).unwrap())
}

fn did_open(l: &mut Lsp, u: &str, version: i32, text: &str) {
    l.notify(
        "textDocument/didOpen",
        json!({"textDocument": {"uri": u, "languageId": "vue", "version": version, "text": text}}),
    );
}

fn shutdown_exits_0(mut l: Lsp) -> String {
    let r = l.request(99, "shutdown", Value::Null);
    assert_eq!(r["result"], Value::Null, "{r}");
    l.notify("exit", Value::Null);
    let (code, err) = l.exit();
    assert_eq!(code, Some(0), "{err}");
    err
}

/// Given the binary started with `--lsp` in a project
/// When an editor initializes it and opens a `.vue` file, then shuts it down and exits
/// Then the file's diagnostics are published with its version, and the process exits 0.
#[test]
fn stdio_open_publishes_and_shutdown_exits_0() {
    let p = Project::new("lsp-stdio");
    p.file(".oxlintrc.json", RULES);
    let mut l = Lsp::spawn(&p);
    l.initialize(&p, json!({}), Value::Null);
    let u = uri(&p.path("a.vue")).0;
    did_open(&mut l, &u, 9, TEXTS[0]);
    let m = l.published();
    assert_eq!((&m["uri"], &m["version"]), (&json!(u), &json!(9)));
    let n = cli(&p, "a.vue", TEXTS[0]).len();
    assert_eq!(m["diagnostics"].as_array().unwrap().len(), n);
    shutdown_exits_0(l);
}

/// Given an initialized server
/// When its stdin closes without shutdown (the editor died), or `exit` comes without `shutdown`
/// Then the process exits 1.
#[test]
fn stdio_eof_or_exit_without_shutdown_exits_1() {
    let p = Project::new("lsp-eof");
    let mut l = Lsp::spawn(&p);
    l.initialize(&p, json!({}), Value::Null);
    drop(l.c.stdin.take());
    assert_eq!(l.exit().0, Some(1));
    let mut l = Lsp::spawn(&p);
    l.initialize(&p, json!({}), Value::Null);
    l.notify("exit", Value::Null);
    assert_eq!(l.exit().0, Some(1));
}

/// Given a client that registers file watchers, and `configPath` naming `cfg/custom.json`, which
/// `extends` `base.json`
/// When it initializes; `base.json` is edited and reported changed; then `custom.json` also
/// extends `more.json` and is reported changed
/// Then the watchers cover the config file names and both files (`RelativePattern`s: the client
/// takes them); the document is re-linted under `base.json`'s new rule; `more.json` comes in a
/// registration of its own, with a new id, and nothing is unregistered (a client may lose the
/// first change after a re-registration).
#[test]
fn stdio_config_files_are_watched_and_republish() {
    let p = Project::new("lsp-config");
    let rule = |r: &str| json!({"rules": {format!("vue-rs/{r}"): "error"}}).to_string();
    p.file("cfg/base.json", &rule("html-self-closing"))
        .file("cfg/more.json", "{}")
        .file("cfg/custom.json", r#"{"extends": ["base.json"]}"#);
    let mut l = Lsp::spawn(&p);
    let caps = json!({"workspace": {"didChangeWatchedFiles":
        {"dynamicRegistration": true, "relativePatternSupport": true}}});
    l.initialize(&p, caps, json!({"configPath": "cfg/custom.json"}));
    let cfg = uri(&p.path("cfg")).0;
    let path = |f: &str| json!({"baseUri": cfg, "pattern": f});
    let (reg, _) = l.until(|m| m["method"] == "client/registerCapability");
    assert_eq!(globs(&reg)[1..], [path("custom.json"), path("base.json")]);
    assert!(globs(&reg)[0].as_str().unwrap().contains(".oxlintrc.json"));
    l.send(json!({"jsonrpc": "2.0", "id": reg["id"], "result": null}));

    let text = "<template>\n  <div a=\"1\" b=\"2\"></div>\n</template>\n";
    let u = uri(&p.path("src/a.vue")).0;
    did_open(&mut l, &u, 1, text);
    let codes = |m: &Value| -> Vec<Value> {
        m["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["code"].clone())
            .collect()
    };
    assert_eq!(codes(&l.published()), [json!("vue-rs/html-self-closing")]);

    p.file("cfg/base.json", &rule("max-attributes-per-line"));
    let changed = |f: &str| json!({"changes": [{"uri": uri(&p.path(f)).0, "type": 2}]});
    l.notify("workspace/didChangeWatchedFiles", changed("cfg/base.json"));
    assert_eq!(
        codes(&l.published()),
        [json!("vue-rs/max-attributes-per-line")]
    );

    p.file(
        "cfg/custom.json",
        r#"{"extends": ["base.json", "more.json"]}"#,
    );
    l.notify(
        "workspace/didChangeWatchedFiles",
        changed("cfg/custom.json"),
    );
    let (reg2, before) = l.until(|m| m["method"] == "client/registerCapability");
    assert!(
        !before
            .iter()
            .any(|m| m["method"] == "client/unregisterCapability"),
        "{before:?}"
    );
    let old = &reg["params"]["registrations"][0]["id"];
    assert_ne!(reg2["params"]["registrations"][0]["id"], *old);
    assert_eq!(globs(&reg2), [path("more.json")]);
    l.send(json!({"jsonrpc": "2.0", "id": reg2["id"], "result": null}));
    shutdown_exits_0(l);
}

/// The `globPattern`s of a `client/registerCapability` for watchers.
fn globs(m: &Value) -> Vec<Value> {
    let w = &m["params"]["registrations"][0]["registerOptions"]["watchers"];
    w.as_array()
        .unwrap()
        .iter()
        .map(|g| g["globPattern"].clone())
        .collect()
}

/// Given a client that registers file watchers without `RelativePattern`s, and `configPath`
/// naming `cfg/custom.json`, which `extends` `base.json`
/// When `base.json` breaks and is reported changed; then it is repaired and reported changed
/// Then the watchers are the file names anywhere (`**/<name>`); the broken `base.json` stays
/// watched (no new registration); the repair lints the document again.
#[test]
fn stdio_broken_extends_stays_watched() {
    let p = Project::new("lsp-broken-extends");
    let rule = json!({"rules": {"vue-rs/html-self-closing": "error"}}).to_string();
    p.file("cfg/base.json", &rule)
        .file("cfg/custom.json", r#"{"extends": ["base.json"]}"#);
    let mut l = Lsp::spawn(&p);
    let caps = json!({"workspace": {"didChangeWatchedFiles": {"dynamicRegistration": true}}});
    l.initialize(&p, caps, json!({"configPath": "cfg/custom.json"}));
    let (reg, _) = l.until(|m| m["method"] == "client/registerCapability");
    assert_eq!(
        globs(&reg)[1..],
        [json!("**/custom.json"), json!("**/base.json")]
    );
    l.send(json!({"jsonrpc": "2.0", "id": reg["id"], "result": null}));
    let text = "<template>\n  <div></div>\n</template>\n";
    let u = uri(&p.path("src/a.vue")).0;
    did_open(&mut l, &u, 1, text);
    assert_eq!(l.published()["diagnostics"].as_array().unwrap().len(), 1);

    let changed = json!({"changes": [{"uri": uri(&p.path("cfg/base.json")).0, "type": 2}]});
    p.file("cfg/base.json", "{ \"rules\": ");
    l.notify("workspace/didChangeWatchedFiles", changed.clone());
    assert_eq!(l.published()["diagnostics"], json!([]));
    p.file("cfg/base.json", &rule);
    l.notify("workspace/didChangeWatchedFiles", changed);
    let (back, before) = l.until(|m| m["method"] == "textDocument/publishDiagnostics");
    assert_eq!(back["params"]["diagnostics"].as_array().unwrap().len(), 1);
    assert!(
        !before
            .iter()
            .any(|m| m["method"].as_str().unwrap_or("").starts_with("client/")),
        "{before:?}"
    );
    shutdown_exits_0(l);
}

/// Given an open document, published at version 1, then changed to version 2
/// When the client asks for code actions with our diagnostics of version 1, then of version 2,
/// then closes the document
/// Then version 1 gets none, version 2 gets its fixes; the close publishes empty diagnostics.
#[test]
fn stdio_change_code_actions_and_close() {
    let p = Project::new("lsp-stdio-actions");
    p.file(".oxlintrc.json", RULES);
    let mut l = Lsp::spawn(&p);
    l.initialize(&p, json!({}), Value::Null);
    let u = uri(&p.path("a.vue")).0;
    did_open(&mut l, &u, 1, TEXTS[0]);
    let v1 = l.published();
    assert_eq!(v1["version"], 1);
    l.notify(
        "textDocument/didChange",
        json!({"textDocument": {"uri": u, "version": 2}, "contentChanges": [{"text": TEXTS[0]}]}),
    );
    let v2 = l.published();
    assert_eq!(v2["version"], 2);
    let actions = |l: &mut Lsp, id, diags: &Value| {
        let all = json!({"start": {"line": 0, "character": 0}, "end": {"line": 9, "character": 0}});
        let r = l.request(
            id,
            "textDocument/codeAction",
            json!({"textDocument": {"uri": u}, "range": all, "context": {"diagnostics": diags}}),
        );
        r["result"].as_array().unwrap().len()
    };
    assert_eq!(actions(&mut l, 2, &v1["diagnostics"]), 0);
    assert_ne!(actions(&mut l, 3, &v2["diagnostics"]), 0);
    l.notify("textDocument/didClose", json!({"textDocument": {"uri": u}}));
    let closed = l.published();
    assert_eq!(
        (&closed["uri"], &closed["diagnostics"]),
        (&json!(u), &json!([]))
    );
    shutdown_exits_0(l);
}

/// Given an initialized server
/// When a frame's body is not JSON, a `didOpen` has the wrong params, a code action request has
/// garbage params
/// Then each is logged (stderr; `window/logMessage` for the notification), the request gets an
/// `InvalidParams` error, and the server answers the next request and shuts down cleanly.
#[test]
fn stdio_bad_messages_do_not_stop_the_server() {
    let p = Project::new("lsp-stdio-bad");
    let mut l = Lsp::spawn(&p);
    l.initialize(&p, json!({}), Value::Null);
    l.raw(b"Content-Length: 5\r\n\r\n{nope");
    // A whole frame whose body ends inside a character.
    l.raw(b"Content-Length: 4\r\n\r\n\"\xe2\x82\"");
    let r = l.request(2, "workspace/foo", Value::Null);
    assert_eq!(r["error"]["code"], -32601, "{r}");

    l.notify("textDocument/didOpen", json!({"textDocument": 5}));
    let (log, _) = l.until(|m| m["method"] == "window/logMessage");
    assert!(
        log["params"]["message"]
            .as_str()
            .unwrap()
            .contains("textDocument/didOpen: invalid params"),
        "{log}"
    );
    let r = l.request(3, "textDocument/codeAction", json!({"x": 1}));
    assert_eq!(r["error"]["code"], -32602, "{r}");
    let err = shutdown_exits_0(l);
    assert!(
        err.contains("message skipped: key must be a string"),
        "{err}"
    );
    assert!(err.contains("message skipped: invalid unicode"), "{err}");
    assert!(
        err.contains("textDocument/didOpen: invalid params"),
        "{err}"
    );
}

/// Given an initialized server
/// When a frame header is broken (no or a bad `Content-Length`, a line that is not a header or
/// too long), or names a length no message has (then garbage follows), or a well framed body is
/// over 64 MiB, and a valid request follows each
/// Then each is logged on stderr and skipped (a broken header: input up to the next
/// `Content-Length:`), and the request is answered: nothing is allocated for the length.
#[test]
fn stdio_broken_framing_is_skipped() {
    let p = Project::new("lsp-stdio-frame");
    let big = format!(
        r#"{{"jsonrpc":"2.0","method":"x","params":"{}"}}"#,
        "a".repeat(65 << 20)
    );
    let cases: [(Vec<u8>, &str); 7] = [
        (
            b"Content-Length: abc\r\n\r\n{}".to_vec(),
            "broken message header",
        ),
        (
            b"Content-Length: 18446744073709551615\r\n\r\n{}".to_vec(),
            "broken message header",
        ),
        (
            b"Content-Length: 100000000000000000\r\n\r\ngarbage\r\n".to_vec(),
            "broken message header",
        ),
        (
            b"Content-Lenth 2\r\n\r\n{}\r\n".to_vec(),
            "broken message header",
        ),
        (b"Content-Type: x\r\n\r\n{}".to_vec(), "no Content-Length"),
        (
            [b"X-".repeat(10_000), b"\r\n\r\n".to_vec()].concat(),
            "broken message header",
        ),
        (
            format!("Content-Length: {}\r\n\r\n{big}", big.len()).into_bytes(),
            "more than",
        ),
    ];
    for (i, (bad, logged)) in cases.into_iter().enumerate() {
        let mut l = Lsp::spawn(&p);
        l.initialize(&p, json!({}), Value::Null);
        l.raw(&bad);
        let r = l.request(2, "workspace/foo", Value::Null);
        assert_eq!(r["error"]["code"], -32601, "case {i}: {r}");
        let err = shutdown_exits_0(l);
        assert!(err.contains(logged), "case {i}: {err}");
    }
}

/// Given an initialized server
/// When a document nested a million levels deep is opened, then a request comes
/// Then it gets one rule-less error at 0:0 that it is not linted (no stack overflow), and the
/// request is answered.
#[test]
fn stdio_deeply_nested_document_is_not_linted() {
    let p = Project::new("lsp-stdio-deep");
    p.file(".oxlintrc.json", RULES);
    let mut l = Lsp::spawn(&p);
    l.initialize(&p, json!({}), Value::Null);
    let u = uri(&p.path("a.vue")).0;
    did_open(&mut l, &u, 1, &deep(1_000_000));
    let m = l.published();
    let [d] = &m["diagnostics"].as_array().unwrap()[..] else {
        panic!("{m}")
    };
    assert_eq!(
        d["message"], "file too deeply nested (>10000), not linted",
        "{d}"
    );
    assert_eq!((d.get("code"), &d["severity"]), (None, &json!(1)), "{d}");
    assert_eq!(d["range"]["start"], json!({"line": 0, "character": 0}));
    let r = l.request(2, "workspace/foo", Value::Null);
    assert_eq!(r["error"]["code"], -32601, "{r}");
    shutdown_exits_0(l);
}

/// Given an initialized server
/// When a 600 KiB document of `a=a=…` (no brackets) is opened, then a request comes
/// Then it gets one rule-less error at 0:0 that it is not linted (no stack overflow), and the
/// request is answered.
#[test]
fn stdio_large_document_is_not_linted() {
    let p = Project::new("lsp-stdio-large");
    p.file(".oxlintrc.json", RULES);
    let mut l = Lsp::spawn(&p);
    l.initialize(&p, json!({}), Value::Null);
    let u = uri(&p.path("a.vue")).0;
    let text = format!("<script>\n{}a\n</script>\n", "a=".repeat(300 << 10));
    did_open(&mut l, &u, 1, &text);
    let m = l.published();
    let [d] = &m["diagnostics"].as_array().unwrap()[..] else {
        panic!("{m}")
    };
    assert_eq!(d["message"], "file too large (>512 KiB), not linted", "{d}");
    assert_eq!((d.get("code"), &d["severity"]), (None, &json!(1)), "{d}");
    assert_eq!(d["range"]["start"], json!({"line": 0, "character": 0}));
    let r = l.request(2, "workspace/foo", Value::Null);
    assert_eq!(r["error"]["code"], -32601, "{r}");
    shutdown_exits_0(l);
}

/// Given an initialized server
/// When a well framed body of 16 MiB + 1 bytes comes, or one of exactly 16 MiB, and a request
/// follows
/// Then the first is logged and skipped, the second is read (an unknown notification), and the
/// request is answered.
#[test]
fn stdio_body_over_16_mib_is_skipped() {
    let p = Project::new("lsp-stdio-16mib");
    for (len, skipped) in [((16 << 20) + 1, true), (16 << 20, false)] {
        let head = r#"{"jsonrpc":"2.0","method":"x","params":""#;
        let body = format!("{head}{}\"}}", "a".repeat(len - head.len() - 2));
        assert_eq!(body.len(), len);
        let mut l = Lsp::spawn(&p);
        l.initialize(&p, json!({}), Value::Null);
        l.raw(format!("Content-Length: {len}\r\n\r\n{body}").as_bytes());
        let r = l.request(2, "workspace/foo", Value::Null);
        assert_eq!(r["error"]["code"], -32601, "{len}: {r}");
        let err = shutdown_exits_0(l);
        let logged = format!("message skipped: {len} bytes, more than {}", 16 << 20);
        assert_eq!(err.contains(&logged), skipped, "{len}: {err}");
    }
}

/// Given an initialized server
/// When a broken header is followed by a request framed with a lowercase `content-length:`, or a
/// broken frame's body holds `Content-Length:` mid-line and a request follows right after it,
/// then another request comes
/// Then input is skipped to the header of the first request: both requests are answered.
#[test]
fn stdio_resync_finds_the_next_header() {
    let p = Project::new("lsp-stdio-resync");
    let req = |id: i32| {
        let b = json!({"jsonrpc": "2.0", "id": id, "method": "workspace/foo"}).to_string();
        (b.len(), b)
    };
    let (n, b) = req(2);
    let cases = [
        format!("garbage\r\ncontent-length: {n}\r\n\r\n{b}"),
        format!(
            "Content-Length: x\r\n\r\n{}Content-Length: {n}\r\n\r\n{b}",
            r#"{"jsonrpc":"2.0","method":"n","params":"Content-Length: 1"}"#
        ),
    ];
    for (i, bad) in cases.into_iter().enumerate() {
        let mut l = Lsp::spawn(&p);
        l.initialize(&p, json!({}), Value::Null);
        l.raw(bad.as_bytes());
        let (r3, before) = {
            let (_, b3) = req(3);
            l.raw(format!("Content-Length: {}\r\n\r\n{b3}", b3.len()).as_bytes());
            l.until(|m| m["id"] == 3 && m.get("method").is_none())
        };
        assert_eq!(r3["error"]["code"], -32601, "case {i}: {r3}");
        assert!(
            before
                .iter()
                .any(|m| m["id"] == 2 && m["error"]["code"] == -32601),
            "case {i}: {before:?}"
        );
        let err = shutdown_exits_0(l);
        assert!(err.contains("broken message header"), "case {i}: {err}");
    }
}

/// Given a config with an unknown rule (tests build the `test-panic` feature: the linter panics
/// on a marker)
/// When a document with the marker is opened, then a request comes
/// Then it gets one internal-error diagnostic at 0:0, the panic and the unknown rule are logged,
/// and the request is answered.
#[test]
fn stdio_lint_panic_is_one_diagnostic() {
    let p = Project::new("lsp-stdio-panic");
    p.file(
        ".oxlintrc.json",
        r#"{"rules": {"vue-rs/no-such-rule": "warn"}}"#,
    );
    let mut l = Lsp::spawn(&p);
    l.initialize(&p, json!({}), Value::Null);
    let u = uri(&p.path("a.vue")).0;
    did_open(
        &mut l,
        &u,
        1,
        "<template>OXLINT_VUE_RS_TEST_PANIC</template>\n",
    );
    let (m, mut seen) = l.until(|m| m["method"] == "textDocument/publishDiagnostics");
    let [d] = &m["params"]["diagnostics"].as_array().unwrap()[..] else {
        panic!("{m}")
    };
    assert!(
        d["message"].as_str().unwrap().contains("internal error"),
        "{d}"
    );
    assert_eq!(d["range"]["start"], json!({"line": 0, "character": 0}));
    let req = json!({"jsonrpc": "2.0", "id": 2, "method": "workspace/foo", "params": null});
    l.send(req);
    let (r, logged) = l.until(|m| m["id"] == 2 && m.get("method").is_none());
    assert_eq!(r["error"]["code"], -32601, "{r}");
    seen.extend(logged);
    let logs: Vec<&str> = seen
        .iter()
        .filter(|m| m["method"] == "window/logMessage")
        .map(|m| m["params"]["message"].as_str().unwrap())
        .collect();
    assert!(logs.iter().any(|m| m.contains("no-such-rule")), "{logs:?}");
    assert!(
        logs.iter()
            .any(|m| m.contains("internal error (panic): test-panic marker")),
        "{logs:?}"
    );
    shutdown_exits_0(l);
}

/// Given an initialized server (`test-panic`: one method panics while handled)
/// When that request comes, then another
/// Then the first gets an `InternalError` (-32603), the second is answered.
#[test]
fn stdio_request_panic_is_internal_error() {
    let p = Project::new("lsp-stdio-panic-request");
    let mut l = Lsp::spawn(&p);
    l.initialize(&p, json!({}), Value::Null);
    let r = l.request(2, "$/oxlint-vue-rs/testPanic", Value::Null);
    assert_eq!(r["error"]["code"], -32603, "{r}");
    let r = l.request(3, "workspace/foo", Value::Null);
    assert_eq!(r["error"]["code"], -32601, "{r}");
    shutdown_exits_0(l);
}

/// Given an initialized server
/// When `initialize` comes again, and any request comes after `shutdown`
/// Then each gets an `InvalidRequest` error (-32600).
#[test]
fn stdio_second_initialize_and_requests_after_shutdown_are_invalid() {
    let p = Project::new("lsp-stdio-spec");
    let mut l = Lsp::spawn(&p);
    l.initialize(&p, json!({}), Value::Null);
    let again = json!({"processId": null, "capabilities": {}});
    assert_eq!(l.request(2, "initialize", again)["error"]["code"], -32600);
    assert_eq!(l.request(3, "shutdown", Value::Null)["result"], Value::Null);
    let r = l.request(4, "textDocument/codeAction", json!({}));
    assert_eq!(r["error"]["code"], -32600, "{r}");
    assert_eq!(
        l.request(5, "shutdown", Value::Null)["error"]["code"],
        -32600
    );
    l.notify("exit", Value::Null);
    assert_eq!(l.exit().0, Some(0));
}
