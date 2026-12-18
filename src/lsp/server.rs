//! [`Server`]: the one owner of the language server's state — open documents, their last
//! diagnostics with fixes, the config cache — and its answers. It returns values and does no IO.
//!
//! Documents are linted lazily: [`Server::open`] / [`Server::change`] only record the text, and
//! [`Server::publish`] lints each document once, at its latest version, so a burst of changes is
//! linted once.

use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use lsp_types::{
    CodeAction, CodeActionKind, CodeDescription, Diagnostic, DiagnosticSeverity, DocumentChange,
    InitializeParams, LogMessageParams, MessageType, OptionalVersionedTextDocumentIdentifier,
    PositionEncodingKind, PublishDiagnosticsParams, Range, ShowMessageParams, TextDocumentEdit,
    TextDocumentIdentifier, TextEdit, Uri, WorkspaceEdit, WorkspaceFolders,
};
use serde_json::{Value, json};

use super::text::{Encoding, Lines, bom_len, file_path, file_uri, minimal_edit};
use crate::config::{self, Configs};
use crate::{
    FixMode, Linted, PARSING_ERROR, Severity, crlf_only, fix_text, lint_text, omitted_warning, plan,
};

pub const SOURCE: &str = "oxlint-vue-rs";
pub const FIX_ALL: &str = "source.fixAll.oxlint-vue-rs";
const FIX_ALL_TITLE: &str = "Fix all vue-rs problems";
const CONFIG_GLOB: &str = "**/{.oxlintrc.json,.oxlintrc.jsonc,oxlintrc.json}";

pub type Publish = PublishDiagnosticsParams;

/// A message for the user: `window/showMessage` or `window/logMessage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Show(ShowMessageParams),
    Log(LogMessageParams),
}

/// One diagnostic of a document and its edits.
struct Problem {
    diag: Diagnostic,
    fix: Option<TextEdit>,
    /// `(description, edit)` per suggestion.
    suggestions: Vec<(String, TextEdit)>,
}

struct Doc {
    path: PathBuf,
    version: i32,
    text: String,
    /// Problems of the text at `.0` (a version).
    linted: Option<(i32, Vec<Problem>)>,
    /// The version whose diagnostics the client has.
    published: Option<i32>,
    /// Fix all of the text at `.0` (a version); `None` when the fixes change nothing.
    fix_all: Option<(i32, Option<TextEdit>)>,
}

pub struct Server {
    root: PathBuf,
    /// `configPath` init option (absolute): one config for every file.
    config_path: Option<PathBuf>,
    enc: Encoding,
    /// The client takes versioned edits (`documentChanges`).
    versioned_edits: bool,
    /// The client registers file watchers dynamically.
    watch: bool,
    /// The client takes `RelativePattern` watchers.
    relative_patterns: bool,
    /// The client said `initialized`: requests to it may go out.
    initialized: bool,
    /// The config files watched; `None` before the first registration (the config file names'
    /// glob, then one more registration per batch of newly read files).
    watching: Option<Vec<PathBuf>>,
    /// Registrations made so far (for fresh ids).
    registrations: u32,
    /// `--fix` loops run for fix all.
    fix_all_runs: usize,
    configs: Result<Configs, String>,
    docs: HashMap<Uri, Doc>,
    /// Messages already shown / logged (each once, until configs change).
    said: HashSet<String>,
    notes: Vec<Note>,
}

impl Server {
    /// A server for the client's `initialize` request; `cwd` is the root when the client names none.
    pub fn new(p: &InitializeParams, cwd: &Path) -> Server {
        let caps = &p.capabilities;
        let utf8 = caps
            .general
            .as_ref()
            .and_then(|g| g.position_encodings.as_ref())
            .is_some_and(|e| e.contains(&PositionEncodingKind::UTF8));
        let ws = caps.workspace.as_ref();
        // ponytail: the first workspace folder is the root of all; per-folder roots if multi-root `configPath` matters.
        #[allow(deprecated)]
        let root = match &p.workspace_folders_initialize_params.workspace_folders {
            Some(WorkspaceFolders::WorkspaceFolderList(f)) if !f.is_empty() => Some(&f[0].uri),
            _ => p.root_uri.as_ref(),
        }
        .and_then(uri_path)
        .unwrap_or_else(|| cwd.to_path_buf());
        let config_path = p
            .initialization_options
            .as_ref()
            .and_then(|o| o["configPath"].as_str())
            .map(|c| config::absolute(&root.join(c)));
        let mut s = Server {
            root,
            config_path,
            enc: if utf8 {
                Encoding::Utf8
            } else {
                Encoding::Utf16
            },
            versioned_edits: ws
                .and_then(|w| w.workspace_edit.as_ref()?.document_changes)
                .unwrap_or(false),
            watch: ws
                .and_then(|w| w.did_change_watched_files.as_ref()?.dynamic_registration)
                .unwrap_or(false),
            relative_patterns: ws
                .and_then(|w| {
                    w.did_change_watched_files
                        .as_ref()?
                        .relative_pattern_support
                })
                .unwrap_or(false),
            initialized: false,
            watching: None,
            registrations: 0,
            fix_all_runs: 0,
            configs: Err(String::new()),
            docs: HashMap::new(),
            said: HashSet::new(),
            notes: Vec::new(),
        };
        s.load_configs();
        s
    }

    /// The `initialize` result.
    pub fn initialize_result(&self) -> Value {
        json!({
            "capabilities": {
                "positionEncoding": if self.enc == Encoding::Utf8 { "utf-8" } else { "utf-16" },
                "textDocumentSync": {"openClose": true, "change": 1},
                "codeActionProvider": {"codeActionKinds": ["quickfix", FIX_ALL]},
            },
            "serverInfo": {"name": SOURCE, "version": env!("CARGO_PKG_VERSION")},
        })
    }

    /// The client said `initialized`.
    pub fn initialized(&mut self) {
        self.initialized = true;
    }

    /// Requests `(id, method, params)` to the client that make its config file watchers cover every
    /// config file read (the `configPath` one, `extends` chains) and the config file names. The
    /// first registration has the names' glob and the files read so far; each later one adds only
    /// the newly read files under a new id. Nothing is ever unregistered: a client may lose the
    /// first change after a watcher is dropped and registered again (VS Code on Linux), and a
    /// broken `extends` file is not read, but its repair must still be noticed.
    pub fn watch_requests(&mut self) -> Vec<(String, &'static str, Value)> {
        if !(self.watch && self.initialized) {
            return Vec::new();
        }
        let first = self.watching.is_none();
        let watched = self.watching.as_deref().unwrap_or_default();
        let mut new: Vec<PathBuf> = Vec::new();
        let files = self.configs.iter().flat_map(Configs::files);
        for f in self.config_path.as_deref().into_iter().chain(files) {
            if !watched.iter().chain(&new).any(|w| w == f) {
                new.push(f.to_path_buf());
            }
        }
        if !first && new.is_empty() {
            return Vec::new();
        }
        self.registrations += 1;
        let id = format!("watch-configs-{}", self.registrations);
        let glob = first.then(|| json!({"globPattern": CONFIG_GLOB}));
        let watchers: Vec<Value> = glob
            .into_iter()
            .chain(new.iter().map(|f| self.watcher(f)))
            .collect();
        let params = json!({"registrations": [{
            "id": id, "method": "workspace/didChangeWatchedFiles",
            "registerOptions": {"watchers": watchers},
        }]});
        self.watching.get_or_insert_with(Vec::new).extend(new);
        vec![(id, "client/registerCapability", params)]
    }

    /// A watcher of one file: a `RelativePattern` (its directory, its name) when the client takes
    /// them, else `**/<name>` (the name anywhere in the workspace).
    // ponytail: a file name with glob syntax (`[`, `{`) is not escaped; escape it if that shows up.
    fn watcher(&self, f: &Path) -> Value {
        let name = f.file_name().unwrap_or_default().to_string_lossy();
        match f.parent().filter(|_| self.relative_patterns) {
            Some(dir) => {
                let base = file_uri(&dir.display().to_string(), cfg!(windows));
                json!({"globPattern": {"baseUri": base, "pattern": name}})
            }
            None => json!({"globPattern": format!("**/{name}")}),
        }
    }

    /// How many times fix all ran the `--fix` loop.
    pub fn fix_all_runs(&self) -> usize {
        self.fix_all_runs
    }

    /// Messages for the user since the last call.
    pub fn take_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.notes)
    }

    /// A document opened (other than `.vue` files are not ours).
    pub fn open(&mut self, uri: Uri, version: i32, text: String) {
        let Some(path) = uri_path(&uri).filter(|p| p.extension().is_some_and(|e| e == "vue"))
        else {
            return;
        };
        let doc = Doc {
            path,
            version,
            text,
            linted: None,
            published: None,
            fix_all: None,
        };
        self.docs.insert(uri, doc);
    }

    /// A document's whole new text (full sync).
    pub fn change(&mut self, uri: &Uri, version: i32, text: String) {
        if let Some(d) = self.docs.get_mut(uri) {
            d.version = version;
            d.text = text;
        }
    }

    /// A document closed: its diagnostics are cleared.
    pub fn close(&mut self, uri: &Uri) -> Vec<Publish> {
        match self.docs.remove(uri) {
            Some(_) => vec![Publish::new(uri.clone(), None, Vec::new())],
            None => Vec::new(),
        }
    }

    /// A config file changed: configs are read again and every document is linted again.
    pub fn configs_changed(&mut self) {
        self.load_configs();
        for d in self.docs.values_mut() {
            d.linted = None;
            d.published = None;
            d.fix_all = None;
        }
    }

    /// Diagnostics of every document whose latest version the client does not have yet.
    pub fn publish(&mut self) -> Vec<Publish> {
        let due: Vec<Uri> = self
            .docs
            .iter()
            .filter(|(_, d)| d.published != Some(d.version))
            .map(|(u, _)| u.clone())
            .collect();
        let mut out = Vec::new();
        for uri in due {
            self.lint(&uri);
            let d = self.docs.get_mut(&uri).expect("due document is open");
            d.published = Some(d.version);
            let problems = d.linted.as_ref().map_or(&[][..], |(_, p)| p);
            let diags = problems.iter().map(|p| p.diag.clone()).collect();
            out.push(Publish::new(uri, Some(d.version), diags));
        }
        out
    }

    /// Code actions for `range` of a document: a quick fix per fix and suggestion there, and fix
    /// all. `diagnostics`: the client's diagnostics there; ours name the version they were
    /// published for, and another version than the document's gets no quick fixes (fix all
    /// asked for by kind still comes, for the current version).
    pub fn code_actions(
        &mut self,
        uri: &Uri,
        range: Range,
        diagnostics: &[Diagnostic],
        only: Option<&[CodeActionKind]>,
    ) -> Vec<CodeAction> {
        let Some(doc) = self.docs.get(uri) else {
            return Vec::new();
        };
        let version = diagnostics
            .iter()
            .find(|d| d.source.as_deref() == Some(SOURCE))
            .and_then(|d| d.data.as_ref()?["version"].as_i64());
        let stale = version.is_some_and(|v| v != i64::from(doc.version));
        let wants = |kind: &str| {
            only.is_none_or(|only| {
                only.iter().any(|k| {
                    let k = String::from(k.clone());
                    kind == k || kind.starts_with(&format!("{k}."))
                })
            })
        };
        // Fix all asked for by kind (fix all on save) does not depend on the diagnostics: it is
        // computed on the current version even when the client's diagnostics are older.
        let fix_all_asked = only.is_some() && wants(FIX_ALL);
        if stale && !fix_all_asked {
            return Vec::new();
        }
        self.lint(uri);
        let doc = &self.docs[uri];
        let problems = doc.linted.as_ref().map_or(&[][..], |(_, p)| p);
        let mut out = Vec::new();
        // Quick fixes belong to the client's diagnostics: none for another version.
        if wants("quickfix") && !stale {
            for p in problems {
                let r = p.diag.range;
                if r.start > range.end || range.start > r.end {
                    continue;
                }
                let action = |title: String, edit: &TextEdit, preferred: bool| CodeAction {
                    title,
                    kind: Some(CodeActionKind::QuickFix),
                    diagnostics: Some(vec![p.diag.clone()]),
                    is_preferred: preferred.then_some(true),
                    edit: Some(self.workspace_edit(uri, doc.version, edit.clone())),
                    ..Default::default()
                };
                if let Some(f) = &p.fix {
                    out.push(action(format!("Fix: {}", message(&p.diag)), f, true));
                }
                for (desc, e) in &p.suggestions {
                    out.push(action(desc.clone(), e, false));
                }
            }
        }
        // Fix all applies fixes only: without one now, the `--fix` loop changes nothing.
        if wants(FIX_ALL) && problems.iter().any(|p| p.fix.is_some()) {
            let version = doc.version;
            if let Some(edit) = self.fix_all(uri) {
                out.push(CodeAction {
                    title: FIX_ALL_TITLE.into(),
                    kind: Some(CodeActionKind::Custom(FIX_ALL.into())),
                    edit: Some(self.workspace_edit(uri, version, edit)),
                    ..Default::default()
                });
            }
        }
        out
    }

    /// The fix all edit of a document's latest version, the `--fix` loop run once per version.
    fn fix_all(&mut self, uri: &Uri) -> Option<TextEdit> {
        let d = &self.docs[uri];
        if let Some((v, edit)) = &d.fix_all
            && *v == d.version
        {
            return edit.clone();
        }
        let (path, text, version) = (d.path.clone(), d.text.clone(), d.version);
        self.fix_all_runs += 1;
        let edit = self
            .guarded(&path, |s| {
                let l = s.run(&path, &text, FixMode::Fix)?;
                let fixed = format!("{}{}", l.bom, l.source);
                (fixed != text).then(|| {
                    let (start, end, new) = minimal_edit(&text, &fixed);
                    let lines = Lines::new(&text, s.enc);
                    let range = Range::new(lines.position(start), lines.position(end));
                    TextEdit::new(range, new.into())
                })
            })
            .flatten();
        let d = self.docs.get_mut(uri).expect("fixed document is open");
        d.fix_all = Some((version, edit.clone()));
        edit
    }

    fn workspace_edit(&self, uri: &Uri, version: i32, edit: TextEdit) -> WorkspaceEdit {
        if self.versioned_edits {
            let doc = OptionalVersionedTextDocumentIdentifier::new(
                Some(version),
                TextDocumentIdentifier::new(uri.clone()),
            );
            let change =
                DocumentChange::TextDocumentEdit(TextDocumentEdit::new(doc, vec![edit.into()]));
            WorkspaceEdit::new(None, Some(vec![change]), None)
        } else {
            WorkspaceEdit::new(Some([(uri.clone(), vec![edit])].into()), None, None)
        }
    }

    fn load_configs(&mut self) {
        self.configs = Configs::new(self.config_path.as_deref(), true, &self.root);
        self.said.clear();
    }

    /// Lint a document's latest version unless that is done. A panic in it is one
    /// internal-error diagnostic.
    fn lint(&mut self, uri: &Uri) {
        let d = &self.docs[uri];
        if d.linted.as_ref().is_some_and(|(v, _)| *v == d.version) {
            return;
        }
        let (path, text, version) = (d.path.clone(), d.text.clone(), d.version);
        let problems = self
            .guarded(&path, |s| match s.run(&path, &text, FixMode::Off) {
                None => Vec::new(),
                Some(l) => s.problems(&text, version, &l),
            })
            .unwrap_or_else(|| {
                vec![Problem {
                    diag: Diagnostic {
                        severity: Some(DiagnosticSeverity::Error),
                        source: Some(SOURCE.into()),
                        message: "oxlint-vue-rs internal error — please report".into(),
                        ..Default::default()
                    },
                    fix: None,
                    suggestions: Vec::new(),
                }]
            });
        let d = self.docs.get_mut(uri).expect("linted document is open");
        d.linted = Some((version, problems));
    }

    /// One computation for a document (`path`): `None` when it panicked, which is logged (each
    /// time: each is a new failure). The only unwind boundary of the server's work.
    fn guarded<T>(&mut self, path: &Path, f: impl FnOnce(&mut Self) -> T) -> Option<T> {
        match catch_unwind(AssertUnwindSafe(|| f(self))) {
            Ok(v) => Some(v),
            Err(e) => {
                let msg = format!(
                    "{}: internal error (panic): {}",
                    path.display(),
                    panic_text(&*e)
                );
                self.notes
                    .push(Note::Log(LogMessageParams::new(MessageType::Error, msg)));
                None
            }
        }
    }

    /// `lint_text` under the file's config; `None`: not linted (config error, ignored file). The
    /// config's warnings and unknown rules are logged first: a panic in the lint keeps them.
    fn run(&mut self, path: &Path, text: &str, fix: FixMode) -> Option<Linted> {
        let cfgs = match &mut self.configs {
            Ok(c) => c,
            Err(e) => {
                let e = e.clone();
                self.show(e);
                return None;
            }
        };
        let found = cfgs.for_dir(path.parent()?);
        for w in std::mem::take(&mut cfgs.warnings) {
            self.log(MessageType::Warning, w);
        }
        let i = match found {
            Ok(i) => i,
            Err(e) => {
                self.show(e);
                return None;
            }
        };
        let cfg = &self.configs.as_ref().ok()?.list[i];
        if cfg.is_ignored(path) {
            return None;
        }
        let plan = plan(cfg, path, &[]);
        for u in plan.unknown.clone() {
            self.log(MessageType::Warning, u);
        }
        let cfg = &self.configs.as_ref().ok()?.list[i];
        let l = lint_text(text, path, cfg, &plan, false, fix);
        if l.fixes_omitted {
            self.log(MessageType::Warning, omitted_warning(path));
        }
        Some(l)
    }

    /// Diagnostics and edits of a lint of `text` (version `version`).
    fn problems(&self, text: &str, version: i32, l: &Linted) -> Vec<Problem> {
        let lines = Lines::new(text, self.enc);
        let bom = bom_len(text);
        let range = |s: oxc::span::Span| {
            Range::new(
                lines.position(bom + s.start as usize),
                lines.position(bom + s.end as usize),
            )
        };
        let crlf = crlf_only(&l.source);
        let edit = |f: &crate::Fix| TextEdit::new(range(f.span), fix_text(crlf, &f.text).into());
        l.diags
            .iter()
            .map(|d| {
                let parse_error = d.rule == PARSING_ERROR;
                Problem {
                    diag: Diagnostic {
                        range: range(d.span),
                        severity: Some(match d.severity {
                            Severity::Error => DiagnosticSeverity::Error,
                            Severity::Warn => DiagnosticSeverity::Warning,
                        }),
                        code: (!parse_error).then(|| format!("{}/{}", l.prefix, d.rule).into()),
                        code_description: (!parse_error).then(|| {
                            CodeDescription::new(
                                format!("https://eslint.vuejs.org/rules/{}.html", d.rule).into(),
                            )
                        }),
                        source: Some(SOURCE.into()),
                        message: d.message.clone().into(),
                        data: Some(json!({"version": version})),
                        ..Default::default()
                    },
                    fix: d.fix.as_ref().map(edit),
                    suggestions: d
                        .suggestions
                        .iter()
                        .map(|s| (s.desc.clone(), edit(&s.fix)))
                        .collect(),
                }
            })
            .collect()
    }

    /// `window/showMessage` error, once per message.
    fn show(&mut self, msg: String) {
        if self.said.insert(msg.clone()) {
            let msg = format!("{SOURCE}: {msg}");
            self.notes
                .push(Note::Show(ShowMessageParams::new(MessageType::Error, msg)));
        }
    }

    /// `window/logMessage`, once per message.
    fn log(&mut self, kind: MessageType, msg: String) {
        if self.said.insert(msg.clone()) {
            self.notes.push(Note::Log(LogMessageParams::new(kind, msg)));
        }
    }
}

/// `file://` URI → path; other schemes are not linted.
fn uri_path(uri: &Uri) -> Option<PathBuf> {
    file_path(&uri.0, cfg!(windows)).map(PathBuf::from)
}

fn message(d: &Diagnostic) -> &str {
    match &d.message {
        lsp_types::Message::String(s) => s,
        lsp_types::Message::MarkupContent(m) => &m.value,
    }
}

pub(super) fn panic_text(e: &(dyn std::any::Any + Send)) -> String {
    e.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| e.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".into())
}
