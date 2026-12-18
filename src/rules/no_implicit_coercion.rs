//! vue/no-implicit-coercion (core `no-implicit-coercion` in `<template>`)

use oxc::ast::ast::*;
use oxc::ast_visit::{Visit, walk};
use oxc::span::{GetSpan, Span};

use crate::ast::Token;
use crate::rule::{Ctx, Fix, Rule, RuleOptions, Suggestion};
use crate::utils::js::{member_name, skip_parens};
use crate::utils::tpl_core::{DOCUMENT, for_each_root, token_before, visit_root};

pub fn create(opts: &RuleOptions) -> Option<Box<dyn Rule>> {
    let o = opts.get(0);
    let flag = |k: &str, d: bool| o.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
    let allow = o
        .get("allow")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    Some(Box::new(NoImplicitCoercion {
        boolean: flag("boolean", true),
        number: flag("number", true),
        string: flag("string", true),
        template: flag("disallowTemplateShorthand", false),
        allow,
    }))
}

struct NoImplicitCoercion {
    boolean: bool,
    number: bool,
    string: bool,
    template: bool,
    allow: Vec<String>,
}

impl NoImplicitCoercion {
    fn allowed(&self, op: &str) -> bool {
        self.allow.iter().any(|a| a == op)
    }
}

fn is_number_lit(e: &Expression, v: Option<f64>) -> bool {
    matches!(skip_parens(e), Expression::NumericLiteral(n) if v.is_none_or(|v| n.value == v))
}

fn is_numeric(e: &Expression) -> bool {
    match skip_parens(e) {
        Expression::NumericLiteral(_) => true,
        Expression::CallExpression(c) => matches!(
            skip_parens(&c.callee),
            Expression::Identifier(id) if matches!(id.name.as_str(), "Number" | "parseInt" | "parseFloat")
        ),
        _ => false,
    }
}

fn is_binary(e: &Expression) -> bool {
    matches!(skip_parens(e), Expression::BinaryExpression(_))
}

fn is_string_lit(e: &Expression) -> bool {
    matches!(
        skip_parens(e),
        Expression::StringLiteral(_) | Expression::TemplateLiteral(_)
    )
}

fn is_string_type(e: &Expression) -> bool {
    is_string_lit(e)
        || matches!(skip_parens(e), Expression::CallExpression(c)
            if matches!(&c.callee, Expression::Identifier(id) if id.name == "String"))
}

fn is_empty_string(e: &Expression) -> bool {
    match skip_parens(e) {
        Expression::StringLiteral(s) => s.value.is_empty(),
        Expression::TemplateLiteral(t) => {
            t.quasis.len() == 1
                && t.quasis[0]
                    .value
                    .cooked
                    .as_ref()
                    .is_some_and(|c| c.is_empty())
        }
        _ => false,
    }
}

/// Longest recommendation shown whole in a message.
const SHOWN: usize = 60;

/// The recommendation as the message shows it: past [`SHOWN`] characters, its first ones and `…`
/// (a deliberate deviation from ESLint, which shows it whole: nested `!!!…` would make the output
/// quadratic). The fix keeps the whole text.
fn shorten(rec: &[&str]) -> String {
    let mut chars = rec.iter().flat_map(|p| p.chars());
    let mut shown: String = chars.by_ref().take(SHOWN).collect();
    if chars.next().is_some() {
        shown.pop();
        shown.push('…');
    }
    shown
}

/// Fix text bytes built (the test that none is built past the fix budget).
#[cfg(test)]
static FIX_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

struct V<'r, 'c, 'f, 'a> {
    rule: &'r NoImplicitCoercion,
    ctx: &'c mut Ctx<'f, 'a>,
    tokens: &'r [Token],
    /// `x * 1` directly on the left of `/` (`isMultiplyByFractionOfOne`).
    fraction: Vec<Span>,
    tagged: Vec<Span>,
}

impl<'a> V<'_, '_, '_, 'a> {
    /// `getOperandText`: the operand's text, a sequence in parentheses.
    fn text(&self, e: &Expression) -> [&'a str; 3] {
        let e = skip_parens(e);
        let t = self.ctx.slice(e.span());
        if matches!(e, Expression::SequenceExpression(_)) {
            ["(", t, ")"]
        } else {
            ["", t, ""]
        }
    }
    /// Report the recommendation `rec` (its parts, joined): the fix text is built only while
    /// the file's fix budget has room for it (nested `!!!…` each carry their whole subtree).
    fn report(&mut self, span: Span, rec: &[&str], suggest: bool, fix: bool) {
        let shown = shorten(rec);
        let msg = format!("Unexpected implicit coercion encountered. Use `{shown}` instead.");
        let desc = (!fix && suggest).then(|| format!("Use `{shown}` instead."));
        // ponytail: `canTokensBeAdjacent` approximated by identifier-character adjacency.
        let space = token_before(self.tokens, span.start).is_some_and(|prev| {
            prev.span.end == span.start
                && prev.value.chars().last().is_some_and(is_ident_char)
                && rec
                    .iter()
                    .flat_map(|p| p.chars())
                    .next()
                    .is_some_and(is_ident_char)
        });
        let len = usize::from(space) + rec.iter().map(|p| p.len()).sum::<usize>();
        if !(fix || suggest) || !self.ctx.fix_room(len) {
            self.ctx
                .push(span, Some("implicitCoercion"), msg, None, Vec::new());
            return;
        }
        let text = format!("{}{}", if space { " " } else { "" }, rec.concat());
        #[cfg(test)]
        FIX_BYTES.fetch_add(text.len(), std::sync::atomic::Ordering::Relaxed);
        let edit = Fix::replace(span, text);
        let sugg = match desc {
            Some(desc) => vec![Suggestion {
                message_id: Some("useRecommendation"),
                desc,
                fix: edit.clone(),
            }],
            None => Vec::new(),
        };
        self.ctx.push(
            span,
            Some("implicitCoercion"),
            msg,
            fix.then_some(edit),
            sugg,
        );
    }
}

impl<'b> Visit<'b> for V<'_, '_, '_, '_> {
    crate::skip_ts_types!('b);
    fn visit_unary_expression(&mut self, u: &UnaryExpression<'b>) {
        walk::walk_unary_expression(self, u);
        let r = self.rule;
        let arg = skip_parens(&u.argument);
        let inner_unary = match arg {
            Expression::UnaryExpression(i) => Some(i),
            _ => None,
        };
        if !r.allowed("!!")
            && r.boolean
            && u.operator == UnaryOperator::LogicalNot
            && let Some(i) = inner_unary.filter(|i| i.operator == UnaryOperator::LogicalNot)
        {
            let [l, t, r] = self.text(&i.argument);
            self.report(u.span, &["Boolean(", l, t, r, ")"], true, true);
        }
        if !r.allowed("~") && r.boolean && u.operator == UnaryOperator::BitwiseNot {
            let (call, chain) = match arg {
                Expression::CallExpression(c) => (Some(&**c), false),
                Expression::ChainExpression(ch) => match &ch.expression {
                    ChainElement::CallExpression(c) => (Some(&**c), true),
                    _ => (None, false),
                },
                _ => (None, false),
            };
            let index_of = call.is_some_and(|c| {
                skip_parens(&c.callee)
                    .as_member_expression()
                    .and_then(member_name)
                    .is_some_and(|n| n == "indexOf" || n == "lastIndexOf")
            });
            if index_of {
                let cmp = if chain { ">= 0" } else { "!== -1" };
                let t = self.ctx.slice(arg.span());
                self.report(u.span, &[t, " ", cmp], false, false);
            }
        }
        if !r.allowed("+") && r.number && u.operator == UnaryOperator::UnaryPlus && !is_numeric(arg)
        {
            let [l, t, r] = self.text(arg);
            self.report(u.span, &["Number(", l, t, r, ")"], true, false);
        }
        if !r.allowed("- -")
            && r.number
            && u.operator == UnaryOperator::UnaryNegation
            && let Some(i) = inner_unary.filter(|i| i.operator == UnaryOperator::UnaryNegation)
            && !is_numeric(&i.argument)
        {
            let [l, t, r] = self.text(&i.argument);
            self.report(u.span, &["Number(", l, t, r, ")"], true, false);
        }
    }

    fn visit_binary_expression(&mut self, b: &BinaryExpression<'b>) {
        if b.operator == BinaryOperator::Division
            && let Expression::BinaryExpression(l) = &b.left
            && l.operator == BinaryOperator::Multiplication
        {
            self.fraction.push(l.span);
        }
        walk::walk_binary_expression(self, b);
        let r = self.rule;
        if !r.allowed("*")
            && r.number
            && b.operator == BinaryOperator::Multiplication
            && (is_number_lit(&b.left, Some(1.0)) || is_number_lit(&b.right, Some(1.0)))
            && !(is_number_lit(&b.right, Some(1.0)) && self.fraction.contains(&b.span))
        {
            let operand = if !is_binary(&b.right) && !is_numeric(&b.right) {
                Some(&b.right)
            } else if !is_binary(&b.left) && !is_numeric(&b.left) {
                Some(&b.left)
            } else {
                None
            };
            if let Some(o) = operand {
                let [l, t, r] = self.text(o);
                self.report(b.span, &["Number(", l, t, r, ")"], true, false);
            }
        }
        if !r.allowed("-")
            && r.number
            && b.operator == BinaryOperator::Subtraction
            && is_number_lit(&b.right, Some(0.0))
            && !is_numeric(&b.left)
        {
            let [l, t, r] = self.text(&b.left);
            self.report(b.span, &["Number(", l, t, r, ")"], true, false);
        }
        if !r.allowed("+")
            && r.string
            && b.operator == BinaryOperator::Addition
            && ((is_empty_string(&b.left) && !is_string_type(&b.right))
                || (is_empty_string(&b.right) && !is_string_type(&b.left)))
        {
            let o = if is_empty_string(&b.left) {
                &b.right
            } else {
                &b.left
            };
            let [l, t, r] = self.text(o);
            self.report(b.span, &["String(", l, t, r, ")"], true, false);
        }
    }

    fn visit_assignment_expression(&mut self, a: &AssignmentExpression<'b>) {
        walk::walk_assignment_expression(self, a);
        let r = self.rule;
        if !r.allowed("+")
            && r.string
            && a.operator == AssignmentOperator::Addition
            && is_empty_string(&a.right)
        {
            let code = self.ctx.slice(a.left.span());
            self.report(a.span, &[code, " = String(", code, ")"], true, false);
        }
    }

    fn visit_tagged_template_expression(&mut self, t: &TaggedTemplateExpression<'b>) {
        self.tagged.push(t.quasi.span);
        walk::walk_tagged_template_expression(self, t);
    }

    fn visit_template_literal(&mut self, t: &TemplateLiteral<'b>) {
        walk::walk_template_literal(self, t);
        if !self.rule.template || self.tagged.contains(&t.span) || t.expressions.len() != 1 {
            return;
        }
        let empty = |i: usize| {
            t.quasis[i]
                .value
                .cooked
                .as_ref()
                .is_some_and(|c| c.is_empty())
        };
        if !empty(0) || !empty(1) || is_string_type(&t.expressions[0]) {
            return;
        }
        let [l, t2, r] = self.text(&t.expressions[0]);
        self.report(t.span, &["String(", l, t2, r, ")"], true, false);
    }
}

impl Rule for NoImplicitCoercion {
    fn run(&self, ctx: &mut Ctx<'_, '_>) {
        for_each_root(ctx, DOCUMENT, |ctx, root| {
            let mut v = V {
                rule: self,
                ctx,
                tokens: root.tokens,
                fraction: Vec::new(),
                tagged: Vec::new(),
            };
            visit_root(&mut v, root.expr);
        });
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::Ordering;

    use crate::config::Config;
    use crate::{FIX_TEXT_BUDGET, FixMode, Severity};

    /// Given a template of 9000 nested `!` (every `!!` pair a report whose fix holds the whole
    /// inner text: ~40 MB in all)
    /// When `no-implicit-coercion` runs
    /// Then it builds no more fix text than the file's fix budget keeps.
    #[test]
    fn no_fix_text_is_built_past_the_budget() {
        let (cfg, path) = (Config::default(), Path::new("/p/a.vue"));
        let plan = crate::plan(
            &cfg,
            path,
            &[("no-implicit-coercion".into(), Some(Severity::Error))],
        );
        let src = format!(
            "<template><p>{{{{ {}a }}}}</p></template>\n",
            "!".repeat(9000)
        );
        super::FIX_BYTES.store(0, Ordering::Relaxed);
        // The linter recurses per level: the worker stack, as the CLI's.
        let l = std::thread::scope(|s| {
            std::thread::Builder::new()
                .stack_size(1 << 30)
                .spawn_scoped(s, || {
                    crate::lint_text(&src, path, &cfg, &plan, false, FixMode::Off)
                })
                .unwrap()
                .join()
                .unwrap()
        });
        assert!(l.fixes_omitted && l.diags.len() == 8999);
        let built = super::FIX_BYTES.load(Ordering::Relaxed);
        assert!(built <= FIX_TEXT_BUDGET, "{built} bytes built");
    }
}
