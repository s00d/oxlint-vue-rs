//! oxlint-vue-rs: eslint-plugin-vue rules for the oxc toolchain.

pub mod ast;
pub mod config;
pub mod directives;
pub mod lsp;
pub mod parser;
pub mod rule;
pub mod rules;
pub mod utils;

use std::path::Path;

use config::{Config, RuleSetting};

use oxc::allocator::Allocator;
use oxc::parser::{ParseOptions, Parser, config::TokensParserConfig};
use oxc::semantic::SemanticBuilder;
use oxc::span::{SourceType, Span};
use serde_json::Value;

use rule::FixBudget;
pub use rule::{
    Ctx, Diagnostic, FIX_TEXT_BUDGET, Fix, LintFile, Rule, RuleDef, RuleOptions, ScriptBlock,
    Severity,
};

/// Line starts + UTF-16 aware column conversion (ESLint reports UTF-16 columns).
pub struct LineIndex {
    starts: Vec<u32>,
    /// Per line: all ASCII, so a column is a byte difference (no UTF-16 re-encoding).
    ascii: Vec<bool>,
}

impl LineIndex {
    /// Line table for `src`: vue-eslint-parser's (`\n` only) for an SFC, ESLint's otherwise.
    pub fn for_source(src: &str, sfc: bool) -> Self {
        if sfc { Self::sfc(src) } else { Self::new(src) }
    }
    /// vue-eslint-parser `LinesAndColumns`: an SFC breaks lines only on `\n` (CR, U+2028/9 don't).
    pub fn sfc(src: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(
            src.bytes()
                .enumerate()
                .filter(|&(_, b)| b == b'\n')
                .map(|(i, _)| i as u32 + 1),
        );
        Self::with_ascii(src, starts)
    }

    fn with_ascii(src: &str, starts: Vec<u32>) -> Self {
        let b = src.as_bytes();
        let ascii = (0..starts.len())
            .map(|i| {
                let end = starts.get(i + 1).map_or(b.len(), |&e| e as usize);
                b[starts[i] as usize..end].is_ascii()
            })
            .collect();
        Self { starts, ascii }
    }
    /// ESLint line breaks (`\n`, `\r\n`, `\r`, U+2028, U+2029) for plain scripts.
    pub fn new(src: &str) -> Self {
        let mut starts = vec![0];
        let b = src.as_bytes();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'\n' => starts.push(i as u32 + 1),
                b'\r' => {
                    if b.get(i + 1) == Some(&b'\n') {
                        i += 1;
                    }
                    starts.push(i as u32 + 1);
                }
                // U+2028 / U+2029 are line terminators for ESLint too.
                0xE2 if b.get(i + 1) == Some(&0x80)
                    && matches!(b.get(i + 2), Some(0xA8 | 0xA9)) =>
                {
                    i += 2;
                    starts.push(i as u32 + 1);
                }
                _ => {}
            }
            i += 1;
        }
        Self::with_ascii(src, starts)
    }
    /// 1-based line, 1-based UTF-16 column (ESLint/RuleTester convention).
    pub fn line_col(&self, src: &str, offset: u32) -> (u32, u32) {
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let start = self.starts[line] as usize;
        let end = (offset as usize).min(src.len());
        if self.ascii.get(line) == Some(&true) {
            return (line as u32 + 1, end.saturating_sub(start) as u32 + 1);
        }
        // ponytail: a long non-ASCII line re-encodes its prefix per lookup; cache if that shows up.
        let col: usize = src
            .get(start..end)
            .map_or(end.saturating_sub(start), |s| s.encode_utf16().count());
        (line as u32 + 1, col as u32 + 1)
    }
    /// Byte offset of a 0-based line start.
    pub fn line_start(&self, line0: usize) -> Option<u32> {
        self.starts.get(line0).copied()
    }
    /// 0-based line of a byte offset.
    pub fn line_of(&self, offset: u32) -> usize {
        self.starts.partition_point(|&s| s <= offset) - 1
    }
    pub fn line_count(&self) -> usize {
        self.starts.len()
    }
}

/// How to treat the input.
#[derive(Debug, Clone, Default)]
pub struct FileOptions {
    /// Force SFC (`Some(true)`) or plain script (`Some(false)`); `None` = by extension (`.vue`).
    pub sfc: Option<bool>,
    /// Force TypeScript for scripts / template expressions (e.g. typescript-eslint parser in tests).
    pub ts: bool,
    /// Enable JSX in scripts.
    pub jsx: bool,
    /// ESLint shared settings.
    pub settings: Value,
    /// Declared globals (`{ "ref": "readonly" }`), as in ESLint/oxlint config.
    pub globals: Value,
    /// Honor `<!-- eslint-disable … -->` comments in the template (CLI: yes; plain ESLint: no).
    pub template_directives: bool,
    /// Extra rule prefixes accepted in directives besides `vue/`.
    pub prefixes: Vec<String>,
    /// Ignore every inline disable directive (ESLint `noInlineConfig`).
    pub no_inline_config: bool,
}

/// A rule ready to run.
pub struct ConfiguredRule {
    pub name: &'static str,
    pub severity: Severity,
    pub rule: Box<dyn Rule>,
}

/// Instantiate a rule by name (without `vue/`). `Ok(None)` = known but not implemented.
pub fn configure(
    name: &str,
    severity: Severity,
    options: &[Value],
    settings: &Value,
) -> Result<Option<ConfiguredRule>, String> {
    let def = rules::ALL
        .iter()
        .find(|d| d.name == name)
        .ok_or_else(|| format!("unknown rule {name}"))?;
    Ok(
        (def.create)(&RuleOptions { options, settings }).map(|rule| ConfiguredRule {
            name: def.name,
            severity,
            rule,
        }),
    )
}

fn mask_scripts(source: &str, blocks: &[ScriptBlock]) -> String {
    let mut out: Vec<u8> = source
        .bytes()
        .map(|b| if b == b'\n' || b == b'\r' { b } else { b' ' })
        .collect();
    for b in blocks {
        let (s, e) = (b.content.start as usize, b.content.end as usize);
        out[s..e].copy_from_slice(&source.as_bytes()[s..e]);
    }
    // Masked bytes all become ASCII; script regions are copied whole at char boundaries.
    String::from_utf8(out).expect("masked source stays utf-8")
}

/// Script blocks of an SFC, from the parsed document.
pub fn script_blocks(doc: &ast::Document) -> Vec<ScriptBlock> {
    doc.top_level()
        .filter(|e| e.name == "script")
        .map(|e| {
            let start = e.start_tag.span.end;
            let end = e.end_tag.map_or(e.span.end, |t| t.start);
            let lang = e.attr("lang").and_then(|a| match &a.value {
                Some(ast::AttributeValue::Literal(l)) => Some(l.value.clone()),
                _ => None,
            });
            ScriptBlock {
                span: e.span,
                content: Span::new(start, end),
                setup: e.attr("setup").is_some(),
                lang,
            }
        })
        .collect()
}

/// Cheap guess of the script language from `<script … lang="…">` tags (ts, jsx).
fn guess_script_lang(source: &str) -> (bool, bool) {
    let (mut ts, mut jsx) = (false, false);
    let mut rest = source;
    while let Some(i) = rest.find("<script") {
        let tag = &rest[i..];
        let end = tag.find('>').unwrap_or(tag.len());
        let attrs = &tag[7..end];
        for (pat, t, j) in [
            ("\"tsx\"", true, true),
            ("'tsx'", true, true),
            ("\"ts\"", true, false),
            ("'ts'", true, false),
            ("\"jsx\"", false, true),
            ("'jsx'", false, true),
        ] {
            if attrs.contains("lang") && attrs.contains(pat) {
                ts |= t;
                jsx |= j;
            }
        }
        rest = &tag[end.max(1)..];
    }
    (ts, jsx)
}

/// Rules whose upstream reports take their location from ESLint `sourceCode.getLocFromIndex`
/// (`utils/html-comments.ts`, explicit `loc`s), so lines also break on CR and U+2028/9 in an SFC.
/// Other reports use parser node locations ([`LineIndex::sfc`]).
const ESLINT_LOC: &[&str] = &[
    "html-comment-content-spacing",
    "html-comment-content-newline",
    "html-comment-indent",
    "no-irregular-whitespace",
    "no-content-outside-block",
];

/// `Diagnostic::rule` of a fatal script parse error (ESLint: `ruleId: null`, `fatal: true`).
pub const PARSING_ERROR: &str = "";

/// Lint one source text with the given rules. A script syntax error yields only one
/// [`PARSING_ERROR`] diagnostic, like ESLint.
pub fn lint_source(
    source: &str,
    path: &Path,
    opts: &FileOptions,
    rules: &[ConfiguredRule],
) -> Vec<Diagnostic> {
    lint_budgeted(source, path, opts, rules, FIX_TEXT_BUDGET).0
}

/// [`lint_source`] keeping at most `budget` bytes of fix and suggestion text; `true`: some were
/// dropped.
fn lint_budgeted(
    source: &str,
    path: &Path,
    opts: &FileOptions,
    rules: &[ConfiguredRule],
    budget: usize,
) -> (Vec<Diagnostic>, bool) {
    let alloc = Allocator::default();
    let is_sfc = opts
        .sfc
        .unwrap_or_else(|| path.extension().is_some_and(|e| e == "vue"));
    let lines = LineIndex::for_source(source, is_sfc);
    let eslint_lines =
        (is_sfc && source.contains(['\r', '\u{2028}', '\u{2029}'])).then(|| LineIndex::new(source));
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");

    let mut doc = None;
    let mut scripts = Vec::new();
    let mut ts = opts.ts || matches!(ext, "ts" | "tsx" | "mts" | "cts");
    let mut jsx = opts.jsx || matches!(ext, "jsx" | "tsx");
    let script_src: &str = if is_sfc {
        // Template expressions follow the script language: pre-scan `<script lang>` so the document is
        // parsed once (a wrong guess only costs a re-parse).
        let (gts, gjsx) = guess_script_lang(source);
        let guess = parser::ParserOptions {
            ts: ts || gts,
            jsx: jsx || gjsx,
        };
        let first = parser::parse_document(&alloc, source, &guess);
        scripts = script_blocks(&first);
        for s in &scripts {
            match s.lang.as_deref() {
                Some("ts") => ts = true,
                Some("tsx") => {
                    ts = true;
                    jsx = true;
                }
                Some("jsx") => jsx = true,
                _ => {}
            }
        }
        let same = ts == guess.ts && jsx == guess.jsx;
        doc = Some(if same {
            first
        } else {
            parser::parse_document(&alloc, source, &parser::ParserOptions { ts, jsx })
        });
        if scripts.is_empty() {
            ""
        } else {
            alloc.alloc_str(&mask_scripts(source, &scripts))
        }
    } else {
        source
    };

    let mut program = None;
    let mut tokens: &[oxc::parser::Token] = &[];
    if !script_src.is_empty() {
        let st = SourceType::default()
            .with_module(true)
            .with_typescript(ts)
            .with_jsx(jsx);
        let ret = Parser::new(&alloc, script_src, st)
            .with_options(ParseOptions {
                allow_return_outside_function: true,
                ..ParseOptions::default()
            })
            .with_config(TokensParserConfig)
            .parse();
        // ESLint: a script syntax error is a fatal "Parsing error" for the file and no rule runs.
        // Only oxc's fatal errors: recoverable ones include checks typescript-eslint / espree skip
        // (e.g. TS modifier order).
        if ret.fatal_error {
            let d = ret.diagnostics.errors().next();
            let label = d.and_then(|d| d.labels.first());
            let at = label.map_or(0, |l| l.offset() as usize);
            let text = label
                .and_then(|l| script_src.get(at..at + l.len() as usize))
                .unwrap_or("");
            let (msg, at) = parser::script::espree_like_message(
                d.map_or("Parsing error.", |d| &d.message),
                text,
                at,
            );
            let at = at.min(source.len()) as u32;
            let parse_error = Diagnostic {
                rule: PARSING_ERROR,
                span: Span::new(at, at),
                message: format!("Parsing error: {msg}"),
                message_id: None,
                fix: None,
                suggestions: Vec::new(),
                severity: Severity::Error,
                loc: None,
            };
            return (vec![parse_error], false);
        }
        tokens = alloc.alloc_slice_copy(&ret.tokens);
        let mut prog = ret.program;
        // The script is parsed from a masked copy of the file, so a `//` comment right before `</script>`
        // would run on over the masked tag. vue-eslint-parser ends it at the block end: clamp it.
        if is_sfc {
            for c in prog.comments.iter_mut() {
                if c.is_line()
                    && let Some(b) = scripts
                        .iter()
                        .find(|b| b.content.start <= c.span.start && c.span.start < b.content.end)
                {
                    c.span.end = c.span.end.min(b.content.end);
                }
            }
        }
        let p: &oxc::ast::ast::Program = alloc.alloc(prog);
        program = Some(p);
    }
    let semantic_holder = program.map(|p| {
        SemanticBuilder::new()
            .with_build_nodes(true)
            .build(p)
            .semantic
    });
    let semantic = semantic_holder.as_ref();

    let file = LintFile {
        source,
        path,
        is_sfc,
        doc,
        scripts,
        program,
        semantic,
        script_tokens: tokens,
        ts,
        settings: &opts.settings,
        globals: &opts.globals,
        lines: &lines,
        eslint_lines: eslint_lines.as_ref().unwrap_or(&lines),
    };
    let mut out = Vec::new();
    let mut budget = FixBudget::new(budget);
    for r in rules {
        let mut ctx = Ctx {
            file: &file,
            rule: r.name,
            severity: r.severity,
            out: &mut out,
            budget: &mut budget,
        };
        r.rule.run(&mut ctx);
    }
    if let Some(el) = &eslint_lines {
        for d in out
            .iter_mut()
            .filter(|d| d.loc.is_none() && ESLINT_LOC.contains(&d.rule))
        {
            let (l, c) = el.line_col(source, d.span.start);
            let (e, ec) = el.line_col(source, d.span.end);
            d.loc = Some([l, c, e, ec]);
        }
    }
    if let Some(doc) = &file.doc {
        drop_unquoted_breaks(source, doc, &mut out);
    }
    drop_comment_losses(&file, &mut out);
    out.sort_by_key(|d| (d.span.start, d.span.end));
    if opts.no_inline_config {
        return (out, budget.omitted);
    }
    let out = directives::filter(&file, out, &opts.prefixes, opts.template_directives);
    (out, budget.omitted)
}

/// An attribute value must stay one value. An unquoted one ends at whitespace or `>`: a fix that writes
/// one into it (e.g. a spacing rule in `:class=a+b`), empties it or glues text to its end breaks the tag.
/// A quoted one ends at its quote: `dot-notation` writing `["default"]` into `v-if="…"` ends it early.
/// Drop such fixes and suggestions.
fn drop_unquoted_breaks(source: &str, doc: &ast::Document, diags: &mut [Diagnostic]) {
    let mut unquoted: Vec<Span> = Vec::new();
    let mut quoted: Vec<(Span, char)> = Vec::new();
    for a in doc.elements.iter().flat_map(|e| &e.start_tag.attributes) {
        let Some(value) = &a.value else { continue };
        let span = match value {
            ast::AttributeValue::Literal(l) => l.span,
            ast::AttributeValue::Expr(id) => doc.expr(*id).span,
        };
        match source.as_bytes().get(span.start as usize) {
            Some(&q @ (b'"' | b'\'')) if span.end > span.start + 1 => {
                quoted.push((Span::new(span.start + 1, span.end - 1), q as char));
            }
            // A same-name shorthand (`:x`) has a value node but no value text.
            _ if !span.is_empty() && source[..span.start as usize].trim_end().ends_with('=') => {
                unquoted.push(span);
            }
            _ => {}
        }
    }
    if unquoted.is_empty() && quoted.is_empty() {
        return;
    }
    let unquoted = SpanIndex::new(unquoted.into_iter().map(|v| (v, ())).collect());
    let quoted = SpanIndex::new(quoted);
    let breaks = |f: &Fix| {
        let (lo, hi) = (f.span.start, f.span.end);
        unquoted.near(lo, hi).iter().any(|(v, ())| {
            if f.span.start < v.start || v.end < f.span.end || f.span.start == v.end {
                return false;
            }
            let whole = f.span == *v;
            let t = f.text.as_bytes();
            let quoted = t.len() >= 2 && matches!(t[0], b'"' | b'\'') && t[t.len() - 1] == t[0];
            !(whole && quoted) && (f.text.contains(BREAKS) || (whole && t.is_empty()))
        }) || unquoted.near(lo, hi).iter().any(|(v, ())| {
            // Text glued to the value's end joins it: `foo=a /` → `foo=a/` makes the value `a/`.
            f.span.start == v.end && {
                let next = if f.text.is_empty() {
                    source[f.span.end as usize..].chars().next()
                } else {
                    f.text.chars().next()
                };
                next.is_some_and(|c| !c.is_ascii_whitespace() && c != '>')
            }
        }) || quoted
            .near(lo, hi)
            .iter()
            .any(|(v, q)| v.start <= f.span.start && f.span.end <= v.end && f.text.contains(*q))
    };
    for d in diags.iter_mut() {
        if d.fix.as_ref().is_some_and(breaks) {
            d.fix = None;
        }
        d.suggestions.retain(|s| !breaks(&s.fix));
    }
}
/// Rules whose fix or suggestion removes content, comments included, by design.
const REMOVES_CONTENT: &[&str] = &["no-child-content"];

/// No fix may delete a comment (its text, whitespace aside, must reappear in the replacement) or end a `//` comment's line
/// (the code after it would be commented out). Several eslint-plugin-vue fixes do both, e.g. when
/// vue-eslint-parser's token store skips a comment.
fn drop_comment_losses(file: &LintFile, diags: &mut [Diagnostic]) {
    let mut comments: Vec<(Span, bool)> = Vec::new();
    if let Some(doc) = &file.doc {
        comments.extend(
            doc.comments
                .iter()
                .map(|c| (c.span, c.kind == ast::TokenKind::LineComment)),
        );
    }
    if let Some(p) = file.program {
        comments.extend(p.comments.iter().map(|c| (c.span, c.is_line())));
    }
    if comments.is_empty() {
        return;
    }
    let comments = SpanIndex::new(comments);
    let src = file.source;
    // Re-indenting a block comment rewrites its whitespace: compare without it.
    let squeeze = |s: &str| s.split_whitespace().collect::<String>();
    let loses = |f: &Fix| {
        // The fix text squeezed once per fix, not once per comment.
        let text = std::cell::OnceCell::new();
        comments
            .near(f.span.start, f.span.end)
            .iter()
            .any(|&(c, line)| {
                (f.span.start <= c.start
                    && c.end <= f.span.end
                    && !text
                        .get_or_init(|| squeeze(&f.text))
                        .contains(&squeeze(&src[c.start as usize..c.end as usize])))
                    || (line
                        && ((f.span.start <= c.end
                            && c.end < f.span.end
                            && !f.text.contains('\n'))
                            || (f.span.is_empty()
                                && f.span.start == c.end
                                && !f.text.is_empty()
                                && !f.text.starts_with(['\n', '\r']))))
            })
    };
    for d in diags
        .iter_mut()
        .filter(|d| !REMOVES_CONTENT.contains(&d.rule))
    {
        if d.fix.as_ref().is_some_and(loses) {
            d.fix = None;
        }
        d.suggestions.retain(|s| !loses(&s.fix));
    }
}

const BREAKS: [char; 6] = [' ', '\t', '\n', '\r', '\x0c', '>'];

/// Spans (with a payload) sorted by start, for the ones a fix can touch: a scan of all of them per
/// fix is quadratic (a tag of thousands of attributes, each with a fix).
struct SpanIndex<T> {
    items: Vec<(Span, T)>,
    /// No two spans overlap (attribute values, comments): their ends are sorted too.
    disjoint: bool,
}

impl<T> SpanIndex<T> {
    fn new(mut items: Vec<(Span, T)>) -> Self {
        items.sort_by_key(|(s, _)| (s.start, s.end));
        let disjoint = items.windows(2).all(|w| w[0].0.end <= w[1].0.start);
        Self { items, disjoint }
    }

    /// Every span that intersects or touches `start..=end` (all of them when some overlap).
    fn near(&self, start: u32, end: u32) -> &[(Span, T)] {
        if !self.disjoint {
            return &self.items;
        }
        let lo = self.items.partition_point(|(s, _)| s.end < start);
        let hi = self.items.partition_point(|(s, _)| s.start <= end);
        &self.items[lo..hi.max(lo)]
    }
}

/// A file that uses only CRLF line breaks (at least one, no bare `\n`). Compute once per source.
pub fn crlf_only(source: &str) -> bool {
    let b = source.as_bytes();
    let mut lf = b
        .iter()
        .enumerate()
        .filter(|&(_, &c)| c == b'\n')
        .peekable();
    lf.peek().is_some() && lf.all(|(i, _)| i > 0 && b[i - 1] == b'\r')
}

/// A fix's text as written into a source: rules write `\n`, which in a file that uses only CRLF
/// (`crlf` = [`crlf_only`]) would mix line endings (ESLint does), so there it becomes `\r\n`.
pub fn fix_text(crlf: bool, text: &str) -> std::borrow::Cow<'_, str> {
    if crlf && text.contains('\n') {
        text.replace("\r\n", "\n").replace('\n', "\r\n").into()
    } else {
        text.into()
    }
}

/// Apply fixes once, ESLint style (sorted, overlapping ones skipped). `None` = nothing to fix.
pub fn apply_fixes(source: &str, diags: &[Diagnostic]) -> Option<String> {
    let mut fixes: Vec<&Fix> = diags.iter().filter_map(|d| d.fix.as_ref()).collect();
    if fixes.is_empty() {
        return None;
    }
    fixes.sort_by_key(|f| (f.span.start, f.span.end));
    let mut out = String::with_capacity(source.len());
    let mut pos = 0usize;
    let mut last: i64 = -1;
    let crlf = crlf_only(source);
    for f in fixes {
        if last >= f.span.start as i64 {
            continue;
        }
        out.push_str(&source[pos..f.span.start as usize]);
        out.push_str(&fix_text(crlf, &f.text));
        pos = f.span.end as usize;
        last = f.span.end as i64;
    }
    out.push_str(&source[pos..]);
    Some(out)
}

/// How [`lint_text`] fixes: not at all, `--fix`, or `--fix-suggestions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixMode {
    Off,
    Fix,
    /// Also the first suggestion of each diagnostic without a fix.
    FixSuggestions,
}

/// What [`lint_text`] found.
pub struct Linted {
    /// The text's leading BOM (`""` or `"\u{feff}"`): not linted, kept on fixed output.
    pub bom: &'static str,
    /// The text without its BOM, fixed when asked.
    pub source: String,
    /// Diagnostics of `source` (spans in it).
    pub diags: Vec<Diagnostic>,
    /// The config's name for our rules (`vue-rs/<rule>`).
    pub prefix: String,
    /// Some fixes or suggestions were dropped: their text was over [`FIX_TEXT_BUDGET`].
    pub fixes_omitted: bool,
}

/// The warning, once per file, that its fixes were cut ([`Linted::fixes_omitted`]).
pub fn omitted_warning(path: &Path) -> String {
    format!(
        "{}: fixes omitted: fix text over {} MiB",
        path.display(),
        FIX_TEXT_BUDGET >> 20
    )
}

/// The rules [`lint_text`] runs on a file, planned before it lints: the `unknown` warnings are
/// known even when the lint panics.
pub struct Plan {
    prefix: String,
    rules: Vec<ConfiguredRule>,
    /// `unknown rule <prefix>/<name>` for config rules we do not know.
    pub unknown: Vec<String>,
}

/// The rules for `path` under `cfg` and the command line's `-A/-W/-D` (`cli_rules`).
pub fn plan(cfg: &Config, path: &Path, cli_rules: &[(String, Option<Severity>)]) -> Plan {
    let prefix = cfg
        .prefixes
        .first()
        .cloned()
        .unwrap_or_else(|| config::DEFAULT_PREFIX.into());
    let mut unknown = Vec::new();
    let rules = instantiate(
        &config::effective_rules(cfg, path, cli_rules),
        &cfg.settings,
        &prefix,
        &mut unknown,
    );
    Plan {
        prefix,
        rules,
        unknown,
    }
}

const MAX_FIX_PASSES: usize = 50;

/// Deeper `(`/`[`/`{` nesting is not linted: the parser and rules recurse per level, and the
/// worker stack (`1 GiB`, CLI and LSP) overflows on deep enough nesting (at `256 MiB`: past ~40 000
/// nested `if (a) {` blocks in a debug build; paren nesting goes past 100 000).
const MAX_NESTING: usize = 10_000;

/// A bigger file (source bytes) is not linted: chains without brackets (`a=a=…`, `a.a.…`, `a()()…`,
/// `!!…`) recurse per level in the parser and the rules too; under this cap every such chain fits
/// the `1 GiB` worker stack (a debug build, every rule).
const MAX_SIZE: usize = 512 << 10;

/// The deepest `(`/`[`/`{` nesting of `text`, strings and comments not excluded (an upper bound).
fn nesting_depth(text: &str) -> usize {
    let (mut depth, mut max) = (0usize, 0);
    for b in text.bytes() {
        match b {
            b'(' | b'[' | b'{' => {
                depth += 1;
                max = max.max(depth);
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

/// Lint `text` as the file `path` under `cfg` with the rules of `plan`; with a fix mode, apply
/// fixes and re-lint until nothing changes (`--fix`).
pub fn lint_text(
    text: &str,
    path: &Path,
    cfg: &Config,
    plan: &Plan,
    no_inline_config: bool,
    fix: FixMode,
) -> Linted {
    #[cfg(feature = "test-panic")]
    assert!(
        !text.contains("OXLINT_VUE_RS_TEST_PANIC"),
        "test-panic marker"
    );
    // ESLint lints the text without a BOM and puts it back on fix output.
    let bom = if text.starts_with('\u{feff}') {
        "\u{feff}"
    } else {
        ""
    };
    let mut source = text[bom.len()..].to_string();
    let (prefix, rules) = (plan.prefix.clone(), &plan.rules);
    if rules.is_empty() {
        return Linted {
            bom,
            source,
            diags: Vec::new(),
            prefix,
            fixes_omitted: false,
        };
    }
    let refused = if nesting_depth(&source) > MAX_NESTING {
        Some(format!(
            "file too deeply nested (>{MAX_NESTING}), not linted"
        ))
    } else if source.len() > MAX_SIZE {
        Some(format!(
            "file too large (>{} KiB), not linted",
            MAX_SIZE >> 10
        ))
    } else {
        None
    };
    if let Some(message) = refused {
        let diags = vec![Diagnostic {
            rule: PARSING_ERROR,
            span: Span::new(0, 0),
            message,
            message_id: None,
            fix: None,
            suggestions: Vec::new(),
            severity: Severity::Error,
            loc: None,
        }];
        return Linted {
            bom,
            source,
            diags,
            prefix,
            fixes_omitted: false,
        };
    }
    let opts = FileOptions {
        settings: cfg.settings.clone(),
        globals: cfg.globals.clone(),
        template_directives: true,
        prefixes: cfg.prefixes.clone(),
        no_inline_config,
        ..Default::default()
    };
    let (mut diags, mut fixes_omitted) =
        lint_budgeted(&source, path, &opts, rules, FIX_TEXT_BUDGET);
    if fix != FixMode::Off {
        // ESLint stops after 10 passes; reorderings (`attributes-order`, `order-in-components`: one
        // move per pass) combined with layout rules can need ~30 on real files. Stop on a cycle.
        let mut seen = vec![hash(&source)];
        for _ in 0..MAX_FIX_PASSES {
            let mut ds = diags.clone();
            if fix == FixMode::FixSuggestions {
                for d in &mut ds {
                    if d.fix.is_none()
                        && let Some(s) = d.suggestions.first()
                    {
                        d.fix = Some(s.fix.clone());
                    }
                }
            }
            match apply_fixes(&source, &ds) {
                Some(next) if next != source => {
                    source = next;
                    // Only the last pass's cut counts: its fixes are the ones left unapplied.
                    (diags, fixes_omitted) =
                        lint_budgeted(&source, path, &opts, rules, FIX_TEXT_BUDGET);
                    let h = hash(&source);
                    if seen.contains(&h) {
                        break;
                    }
                    seen.push(h);
                }
                _ => break,
            }
        }
    }
    Linted {
        bom,
        source,
        diags,
        prefix,
        fixes_omitted,
    }
}

fn instantiate(
    rules: &[(String, RuleSetting)],
    settings: &Value,
    prefix: &str,
    unknown: &mut Vec<String>,
) -> Vec<ConfiguredRule> {
    let mut out = Vec::new();
    for (name, s) in rules {
        let Some(sev) = s.severity else { continue };
        match configure(name, sev, &s.options, settings) {
            Ok(Some(r)) => out.push(r),
            Ok(None) => {}
            Err(_) => {
                let e = format!("unknown rule {prefix}/{name}");
                if !unknown.contains(&e) {
                    unknown.push(e);
                }
            }
        }
    }
    out
}

fn hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}
