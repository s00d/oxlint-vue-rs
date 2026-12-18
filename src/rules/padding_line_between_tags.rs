//! vue/padding-line-between-tags

use std::collections::HashMap;

use oxc::span::Span;

use crate::ast::{Child, Element, ElementId};
use crate::rule::{Ctx, Fix, Rule, RuleOptions};
use crate::utils::tpl_style::{is_js_ws, split_lines};
use crate::utils::tpl_valid::body_elements;

#[derive(Clone, Copy, PartialEq)]
enum Blank {
    Always,
    Never,
    Consistent,
}

struct Conf {
    blank: Blank,
    prev: String,
    next: String,
}

struct R {
    confs: Vec<Conf>,
}

/// `s` without its `<!-- … -->` comments.
fn strip_comments(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("<!--") {
        out.push_str(&rest[..i]);
        rest = rest[i..].find("-->").map_or("", |j| &rest[i + j + 3..]);
    }
    out.push_str(rest);
    out
}

fn is_blank(s: &str) -> bool {
    s.chars().all(is_js_ws)
}

impl R {
    fn line_text<'a>(ctx: &Ctx<'_, 'a>, line: usize) -> &'a str {
        let lines = ctx.file.lines;
        let src = ctx.source();
        let Some(start) = lines.line_start(line) else {
            return "";
        };
        let end = lines.line_start(line + 1).unwrap_or(src.len() as u32) as usize;
        src[start as usize..end].trim_end_matches(['\n', '\r', '\u{2028}', '\u{2029}'])
    }
}

impl Rule for R {
    fn run(&self, ctx: &mut Ctx) {
        let Some(doc) = ctx.doc() else { return };
        let lines = ctx.file.lines;
        let line = |o: u32| lines.line_of(o);
        let single = |e: &Element| {
            let end = e.end_tag.unwrap_or(e.start_tag.span);
            line(e.start_tag.span.start) == line(end.end)
        };
        let matches = |sel: &str, e: &Element| {
            if let Some(ci) = sel.rfind(':')
                && ci > 0
            {
                let (tag, pseudo) = sel.split_at(ci);
                let tag_ok = tag == "*" || e.name == tag;
                if pseudo == ":single-line" {
                    return tag_ok && single(e);
                }
                if pseudo == ":multi-line" {
                    return tag_ok && !single(e);
                }
            }
            sel == "*" || e.name == sel
        };
        let mut first_consistent: HashMap<ElementId, Blank> = HashMap::new();
        let src = ctx.source();
        // Element id → (its index in its parent's children, the latest start of an element
        // before it there): the next sibling is looked for from that index, not from the first
        // child (a scan per element is quadratic on many siblings).
        let mut at: Vec<(usize, Option<u32>)> = vec![(0, None); doc.elements.len()];
        for e in &doc.elements {
            let mut before: Option<u32> = None;
            for (i, c) in e.children.iter().enumerate() {
                if let Child::Element(id) = c {
                    at[id.0 as usize] = (i, before);
                    let start = doc.element(*id).span.start;
                    before = Some(before.map_or(start, |b| b.max(start)));
                }
            }
        }
        // Element id → it or an ancestor is a `<pre>` (elements come parents first).
        let mut pre = vec![false; doc.elements.len()];
        for block in body_elements(doc) {
            let in_pre = block.parent.is_some_and(|p| pre[p.0 as usize]);
            pre[block.id.0 as usize] = in_pre || block.name == "pre";
            let Some(parent) = block.parent else { continue };
            // Whitespace inside `<pre>` is content: a blank line there changes the rendered text.
            if in_pre {
                continue;
            }
            let end_tag = block.end_tag.unwrap_or(block.start_tag.span);
            let children = &doc.element(parent).children;
            let (index, before) = at[block.id.0 as usize];
            // The first other element child that starts after the block: none before it does
            // (the usual case) → it is after it.
            let from = if before.is_some_and(|b| b >= end_tag.end) { 0 } else { index };
            let Some(sib) = children[from..].iter().find_map(|c| match c {
                Child::Element(id)
                    if *id != block.id && doc.element(*id).span.start >= end_tag.end =>
                {
                    Some(doc.element(*id))
                }
                _ => None,
            }) else {
                continue;
            };
            let Some(conf) = self
                .confs
                .iter()
                .rev()
                .find(|c| matches(&c.prev, block) && matches(&c.next, sib))
            else {
                continue;
            };
            let diff = line(sib.span.start) as i64 - line(end_tag.end) as i64;
            let mut blank = conf.blank;
            if blank == Blank::Consistent {
                match first_consistent.get(&parent) {
                    None => {
                        first_consistent.insert(
                            parent,
                            if diff > 1 {
                                Blank::Always
                            } else {
                                Blank::Never
                            },
                        );
                        continue;
                    }
                    Some(b) => blank = *b,
                }
            }
            if blank == Blank::Always {
                // Vue drops whitespace between tags only when it holds a line break: a line break
                // written into `</b> <i>` removes the rendered space, and one next to text
                // (`a<br />b`) adds a space to it. Fix only a gap of whitespace / comments that is
                // empty or already breaks the line (eslint-plugin-vue fixes every gap).
                let gap = strip_comments(&src[end_tag.end as usize..sib.span.start as usize]);
                let safe = gap.chars().all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
                    && (gap.is_empty() || gap.contains('\n'));
                let fix = match diff {
                    1 => Fix::insert(block.span.end, "\n"),
                    0 => {
                        let t = R::line_text(ctx, line(end_tag.start));
                        let sp = &t[..t.len() - t.trim_start_matches(is_js_ws).len()];
                        Fix::insert(end_tag.end, format!("\n\n{sp}"))
                    }
                    _ => continue,
                };
                ctx.report_fix(
                    sib.span,
                    Some("always"),
                    "Expected blank line before this tag.",
                    safe.then_some(fix),
                );
            } else {
                if diff <= 1 {
                    continue;
                }
                let mut only_text = true;
                let mut i = line(end_tag.start) + 1;
                while only_text && i < line(sib.span.start) {
                    only_text = !is_blank(R::line_text(ctx, i));
                    i += 1;
                }
                if only_text {
                    continue;
                }
                let range = Span::new(end_tag.end, sib.span.start);
                let mut parts = split_lines(&src[range.start as usize..range.end as usize]);
                let mut text = format!("\n{}", parts.pop().unwrap_or(""));
                for (i, p) in parts.iter().enumerate().rev() {
                    if !is_blank(p) {
                        text = format!("{}{p}{text}", if i == 0 { "" } else { "\n" });
                    }
                }
                ctx.report_fix(
                    sib.span,
                    Some("never"),
                    "Unexpected blank line before this tag.",
                    Some(Fix::replace(range, text)),
                );
            }
        }
    }
}

pub fn create(opts: &RuleOptions) -> Option<Box<dyn Rule>> {
    let confs = match opts.get(0).as_array() {
        Some(a) => a
            .iter()
            .map(|c| Conf {
                blank: match c["blankLine"].as_str() {
                    Some("never") => Blank::Never,
                    Some("consistent") => Blank::Consistent,
                    _ => Blank::Always,
                },
                prev: c["prev"].as_str().unwrap_or("").to_string(),
                next: c["next"].as_str().unwrap_or("").to_string(),
            })
            .collect(),
        None => vec![Conf {
            blank: Blank::Always,
            prev: "*".into(),
            next: "*".into(),
        }],
    };
    Some(Box::new(R { confs }))
}
