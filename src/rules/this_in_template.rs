//! vue/this-in-template

use std::collections::HashMap;

use oxc::ast::AstKind;
use oxc::span::{GetSpan, Span};

use crate::ast::{ExprContainer, ExprParent};
use crate::rule::{Ctx, Fix, Rule, RuleOptions};
use crate::utils::js;
use crate::utils::template::{JS_RESERVED, template_expr_containers};
use crate::utils::tpl_analysis::{Nodes, container_element, for_each_template_scope};

pub fn create(opts: &RuleOptions) -> Option<Box<dyn Rule>> {
    Some(Box::new(ThisInTemplate {
        always: opts.get(0).as_str() == Some("always"),
    }))
}

struct ThisInTemplate {
    always: bool,
}

/// Vue 3's `GLOBALS_ALLOWED` (`@vue/shared`): template expressions read these as globals.
const VUE_GLOBALS: &[&str] = &[
    "Infinity", "undefined", "NaN", "isFinite", "isNaN", "parseFloat", "parseInt", "decodeURI",
    "decodeURIComponent", "encodeURI", "encodeURIComponent", "Math", "Number", "Date", "Array",
    "Object", "Boolean", "String", "RegExp", "Map", "Set", "JSON", "Intl", "BigInt", "console",
    "Error", "Symbol",
];

/// `/^\d.*$|[^\w$]/`
fn bad_name(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_digit())
        || n.chars()
            .any(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
}

type Report = (Span, &'static str, &'static str, Fix);

impl ThisInTemplate {
    /// Reports of one container, `scope` = template variable names in scope at its element.
    fn check(&self, c: &ExprContainer, scope: &HashMap<&str, u32>, out: &mut Vec<Report>) {
        if self.always {
            if matches!(c.parent, ExprParent::DirectiveArgument(..)) {
                return;
            }
            let nodes = Nodes::of(c);
            // Identifier span → it is the value of a shorthand property, once per container (a
            // scan of the nodes per reference is quadratic).
            let mut shorthand_at: HashMap<Span, bool> = HashMap::new();
            for (i, k) in nodes.kinds.iter().enumerate() {
                if let AstKind::IdentifierReference(id) = k {
                    let sh = nodes.parent(i).is_some_and(|p| {
                        matches!(nodes.kinds[p], AstKind::ObjectProperty(o) if o.shorthand)
                    });
                    *shorthand_at.entry(id.span).or_default() |= sh;
                }
            }
            for r in &c.references {
                // Vue reads its allowed globals (`Math`, `console`, …) directly: `this.Math` is
                // undefined (eslint-plugin-vue rewrites them).
                if scope.contains_key(r.name.as_str())
                    || VUE_GLOBALS.contains(&r.name.as_str())
                    || r.is_type_reference
                {
                    continue;
                }
                // `{ a }` → `{ a: this.a }` (eslint-plugin-vue writes `{ this.a }`).
                let fix = if shorthand_at.get(&r.span).copied().unwrap_or(false) {
                    Fix::insert(r.span.start, format!("{}: this.", r.name))
                } else {
                    Fix::insert(r.span.start, "this.")
                };
                out.push((r.span, "expected", "Expected 'this'.", fix));
            }
            return;
        }
        let nodes = Nodes::of(c);
        for (i, k) in nodes.kinds.iter().enumerate() {
            let AstKind::ThisExpression(t) = k else {
                continue;
            };
            let Some(p) = nodes.parent_skip_parens(i) else {
                continue;
            };
            let member = match nodes.kinds[p] {
                AstKind::StaticMemberExpression(s) => Some((s.span, s.property.name.to_string())),
                AstKind::ComputedMemberExpression(s) => {
                    js::string_literal_value(&s.expression).map(|n| (s.span, n))
                }
                _ => None,
            };
            let Some((span, name)) = member else { continue };
            if scope.contains_key(name.as_str()) || JS_RESERVED.contains(&name) || bad_name(&name) {
                continue;
            }
            out.push((
                t.span(),
                "unexpected",
                "Unexpected usage of 'this'.",
                Fix::replace(span, name),
            ));
        }
    }
}

impl Rule for ThisInTemplate {
    fn run(&self, ctx: &mut Ctx<'_, '_>) {
        let Some(doc) = ctx.doc() else { return };
        let containers: Vec<&ExprContainer> = template_expr_containers(doc).collect();
        // Element id → its containers (indices into `containers`).
        let mut by_element: Vec<Vec<usize>> = vec![Vec::new(); doc.elements.len()];
        for (ci, c) in containers.iter().enumerate() {
            if let Some(el) = container_element(c) {
                by_element[el.0 as usize].push(ci);
            }
        }
        // Reports per container, emitted in container order (as one pass over them would).
        let mut reports: Vec<Vec<Report>> = vec![Vec::new(); containers.len()];
        for_each_template_scope(doc, |el, scope| {
            for &ci in &by_element[el.0 as usize] {
                self.check(containers[ci], scope, &mut reports[ci]);
            }
        });
        for (span, id, msg, fix) in reports.into_iter().flatten() {
            ctx.report_fix(span, Some(id), msg, Some(fix));
        }
    }
}
