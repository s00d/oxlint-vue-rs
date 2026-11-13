//! Model test: disable directives. proptest builds random files out of reporting lines, clean lines
//! and directive comments (block / line / next-line, enable, all rules or a list, other rules, other
//! plugins, descriptions, `eslint-` / `oxlint-`), in `<script>` and in `<template>`. A small model walks the same lines and
//! says which lines must still report; the CLI output must match it exactly. With
//! `--no-inline-config` every reporting line reports. On failure proptest shrinks the file to the
//! shortest one that disagrees and prints it.

use crate::common::*;

use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};

/// Which rules a directive names.
#[derive(Debug, Clone)]
enum Names {
    /// No list: every rule.
    All,
    /// Our rule under the `vue/` prefix.
    Vue,
    /// Our rule under the `vue-rs/` prefix.
    VueRs,
    /// Another rule of ours.
    OtherRule,
    /// Our rule name under a plugin that is not ours.
    OtherPlugin,
    /// A list with another rule first, then ours.
    List,
}

#[derive(Debug, Clone)]
enum Row {
    /// Code that reports.
    Bad,
    /// Code that does not report.
    Good,
    /// Reporting code with `eslint-disable-line`.
    BadDisableLine(Names),
    DisableNextLine(Names),
    Disable(Names),
    Enable(Names),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Block {
    Script,
    Template,
}

fn names() -> impl Strategy<Value = Names> {
    prop_oneof![
        Just(Names::All),
        Just(Names::Vue),
        Just(Names::VueRs),
        Just(Names::OtherRule),
        Just(Names::OtherPlugin),
        Just(Names::List),
    ]
}

fn row() -> impl Strategy<Value = Row> {
    prop_oneof![
        3 => Just(Row::Bad),
        1 => Just(Row::Good),
        2 => names().prop_map(Row::BadDisableLine),
        2 => names().prop_map(Row::DisableNextLine),
        2 => names().prop_map(Row::Disable),
        2 => names().prop_map(Row::Enable),
    ]
}

impl Block {
    fn rule(self) -> &'static str {
        match self {
            Block::Script => "sort-keys",
            Block::Template => "mustache-interpolation-spacing",
        }
    }
    /// Reports per reporting line.
    fn per_line(self) -> usize {
        match self {
            Block::Script => 1,
            Block::Template => 2, // after `{{` and before `}}`
        }
    }
    fn list(self, n: &Names) -> String {
        let r = self.rule();
        match n {
            Names::All => String::new(),
            Names::Vue => format!(" vue/{r}"),
            Names::VueRs => format!(" vue-rs/{r}"),
            Names::OtherRule => " vue/html-indent".into(),
            Names::OtherPlugin => format!(" other/{r}"),
            // Script lists split on commas; template lists on whitespace too.
            Names::List => match self {
                Block::Script => format!(" vue/html-indent, vue/{r}"),
                Block::Template => format!(" vue/html-indent vue/{r}"),
            },
        }
    }
    fn comment(self, kind: &str, n: &Names, s: Style) -> String {
        let why = if s.why { " -- because" } else { "" };
        let body = format!("{}-{kind}{}{why}", s.tool(), self.list(n));
        match self {
            Block::Script => format!("/* {body} */"),
            Block::Template => format!("<!-- {body} -->"),
        }
    }
    fn render(self, lines: &[Row], s: Style) -> String {
        let (open, close) = match self {
            Block::Script => ("<script>", "</script>"),
            Block::Template => ("<template>\n<div>", "</div>\n</template>"),
        };
        let (bad, good) = match self {
            Block::Script => ("foo({ b: 1, a: 2 })", "foo({ a: 1, b: 2 })"),
            Block::Template => ("<p>{{a}}</p>", "<p>{{ a }}</p>"),
        };
        let line_comment = |n: &Names| match self {
            // A `//` comment for script disable-line: the common spelling.
            Block::Script => format!("// {}-disable-line{}", s.tool(), self.list(n)),
            Block::Template => self.comment("disable-line", n, s),
        };
        let mut out = vec![open.to_string()];
        for l in lines {
            out.push(match l {
                Row::Bad => bad.to_string(),
                Row::Good => good.to_string(),
                Row::BadDisableLine(n) => format!("{bad} {}", line_comment(n)),
                Row::DisableNextLine(n) => self.comment("disable-next-line", n, s),
                Row::Disable(n) => self.comment("disable", n, s),
                Row::Enable(n) => self.comment("enable", n, s),
            });
        }
        out.push(close.to_string());
        out.join("\n") + "\n"
    }
}

/// How directives are spelled in one file.
#[derive(Debug, Clone, Copy)]
struct Style {
    /// `-- description` after the list.
    why: bool,
    /// `oxlint-` instead of `eslint-`.
    oxlint: bool,
}

impl Style {
    fn tool(self) -> &'static str {
        if self.oxlint { "oxlint" } else { "eslint" }
    }
}

fn ours(n: &Names) -> bool {
    matches!(n, Names::All | Names::Vue | Names::VueRs | Names::List)
}

/// The model: 1-based file lines that report (once per report).
fn expected(block: Block, lines: &[Row], inline_config: bool) -> Vec<u32> {
    // Line 1 is the opening tag (two lines for the template).
    let first = if block == Block::Template { 3 } else { 2 };
    let mut disabled = false;
    let mut next_line_off = false;
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let at = first + i as u32;
        let skip_this = std::mem::take(&mut next_line_off);
        let reports = match l {
            Row::Bad => true,
            Row::BadDisableLine(n) => !(inline_config && ours(n)),
            _ => false,
        };
        if inline_config {
            match l {
                Row::Disable(n) if ours(n) => disabled = true,
                Row::Enable(n) if ours(n) => disabled = false,
                Row::DisableNextLine(n) if ours(n) => next_line_off = true,
                _ => {}
            }
        }
        if reports && !disabled && !skip_this {
            out.extend(std::iter::repeat_n(at, block.per_line()));
        }
    }
    out
}

#[test]
fn disable_directives_match_the_model() {
    let mut runner = TestRunner::new(Config {
        cases: 96,
        failure_persistence: None,
        ..Config::default()
    });
    let strategy = (
        prop_oneof![Just(Block::Script), Just(Block::Template)],
        proptest::collection::vec(row(), 1..14),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    );
    let p = Project::new("directives-model");
    runner
        .run(&strategy, |(block, lines, why, oxlint, no_inline)| {
            let src = block.render(&lines, Style { why, oxlint });
            p.file("t.vue", &src);
            let mut args = vec!["-f", "unix", "-D", block.rule(), "t.vue"];
            if no_inline {
                args.insert(0, "--no-inline-config");
            }
            let r = p.run("", &args);
            let got: Vec<u32> = r.reports().iter().map(|r| r.line).collect();
            let want = expected(block, &lines, !no_inline);
            prop_assert_eq!(&got, &want, "file:\n{}\n{:?}", src, r);
            prop_assert_eq!(r.code, i32::from(!want.is_empty()));
            Ok(())
        })
        .unwrap();
}
