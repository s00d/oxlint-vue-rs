//! vue/no-unused-vars

use std::collections::{HashMap, HashSet};

use oxc::ast::ast::BindingPattern;
use oxc::span::Span;
use crate::utils::regexp::JsRegex as Regex;

use crate::ast::{Document, Element, ElementId, VExpression, VariableKind};
use crate::rule::{Ctx, Fix, Rule, RuleOptions, Suggestion, fmt_msg};
use crate::utils::tpl_valid::body_elements;

pub fn create(opts: &RuleOptions) -> Option<Box<dyn Rule>> {
    let pattern = opts.get(0)["ignorePattern"].as_str().map(str::to_string);
    Some(Box::new(NoUnusedVars {
        re: pattern.as_deref().and_then(|p| Regex::new(p).ok()),
        pattern,
    }))
}

struct NoUnusedVars {
    pattern: Option<String>,
    re: Option<Regex>,
}

/// Spans of the variables declared directly (not by destructuring) on an element.
fn direct_ids(doc: &Document, e: &Element) -> Vec<Span> {
    let mut out = Vec::new();
    fn top(p: &BindingPattern, out: &mut Vec<Span>) {
        match p {
            BindingPattern::BindingIdentifier(id) => out.push(id.span),
            BindingPattern::AssignmentPattern(a) => top(&a.left, out),
            _ => {}
        }
    }
    for a in e.attributes() {
        let Some(crate::ast::AttributeValue::Expr(id)) = &a.value else {
            continue;
        };
        match &doc.expr(*id).expression {
            Some(VExpression::For { left, rest, .. }) => {
                for p in left.iter().flatten() {
                    top(p, &mut out);
                }
                if let Some(r) = rest {
                    top(&r.argument, &mut out);
                }
            }
            Some(VExpression::SlotScope { params, .. }) => {
                for p in &params.items {
                    top(&p.pattern, &mut out);
                }
                if let Some(r) = &params.rest {
                    top(&r.rest.argument, &mut out);
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether an element below another has a tag name: each element's pre-order position and the
/// end of its subtree, and the positions of each name (a walk of the subtree per variable is
/// quadratic on nesting).
struct TagIndex<'d> {
    pre: Vec<u32>,
    end: Vec<u32>,
    by_name: HashMap<&'d str, Vec<u32>>,
}

impl<'d> TagIndex<'d> {
    fn new(doc: &'d Document) -> Self {
        let n = doc.elements.len();
        let (mut pre, mut end) = (vec![0; n], vec![0; n]);
        let mut by_name: HashMap<&str, Vec<u32>> = HashMap::new();
        let mut next = 0u32;
        // (element, leaving): iterative, nesting depth is unbounded.
        let mut stack: Vec<(ElementId, bool)> = doc
            .elements
            .iter()
            .rev()
            .filter(|e| e.parent.is_none())
            .map(|e| (e.id, false))
            .collect();
        while let Some((id, leaving)) = stack.pop() {
            let e = doc.element(id);
            if leaving {
                end[id.0 as usize] = next;
                continue;
            }
            pre[id.0 as usize] = next;
            by_name.entry(e.raw_name.as_str()).or_default().push(next);
            next += 1;
            stack.push((id, true));
            for c in e.children.iter().rev() {
                if let crate::ast::Child::Element(c) = c {
                    stack.push((*c, false));
                }
            }
        }
        TagIndex { pre, end, by_name }
    }

    /// `name` is the tag of an element below `e`.
    fn used_as_tag(&self, name: &str, e: &Element) -> bool {
        let Some(at) = self.by_name.get(name) else {
            return false;
        };
        let (lo, hi) = (self.pre[e.id.0 as usize] + 1, self.end[e.id.0 as usize]);
        let i = at.partition_point(|&p| p < lo);
        i < at.len() && at[i] < hi
    }
}

impl Rule for NoUnusedVars {
    fn run(&self, ctx: &mut Ctx<'_, '_>) {
        let Some(doc) = ctx.doc() else { return };
        let mut refs: HashMap<(ElementId, u32), usize> = HashMap::new();
        for c in &doc.exprs {
            for r in &c.references {
                if let Some(v) = r.variable {
                    *refs.entry(v).or_default() += 1;
                }
            }
        }
        let mut tags: Option<TagIndex> = None;
        for e in body_elements(doc) {
            if e.variables.is_empty() {
                continue;
            }
            // A set: one lookup per variable (a scan per variable is quadratic on `v-for="(a, b, …)"`).
            let direct: HashSet<Span> = direct_ids(doc, e).into_iter().collect();
            for kind in [VariableKind::VFor, VariableKind::Scope, VariableKind::Generic] {
                let mut after_used = false;
                for (i, v) in e.variables.iter().enumerate().rev() {
                    if v.kind != kind {
                        continue;
                    }
                    if refs.get(&(e.id, i as u32)).is_some_and(|n| *n > 0) {
                        after_used = true;
                        continue;
                    }
                    if self.re.as_ref().is_some_and(|r| r.is_match(&v.name))
                        || (after_used && direct.contains(&v.span))
                        || tags.get_or_insert_with(|| TagIndex::new(doc)).used_as_tag(&v.name, e)
                    {
                        continue;
                    }
                    let sugg = if self.pattern.as_deref() == Some("^_") {
                        vec![Suggestion {
                            message_id: Some("replaceWithUnderscore"),
                            desc: fmt_msg(
                                "Replace `{{name}}` with `_{{name}}` to ignore the unused variable.",
                                &[("name", &v.name)],
                            ),
                            fix: Fix::replace(v.span, format!("_{}", v.name)),
                        }]
                    } else {
                        Vec::new()
                    };
                    ctx.push(
                        v.span,
                        Some("unusedVariable"),
                        fmt_msg("'{{name}}' is defined but never used.", &[("name", &v.name)]),
                        None,
                        sugg,
                    );
                }
            }
        }
    }
}
