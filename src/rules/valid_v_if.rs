//! vue/valid-v-if

use crate::ast::ElementId;
use crate::rule::{Ctx, Rule, RuleOptions};
use crate::utils::tpl_valid::{ValueRule, body_directives, check_simple};

struct ValidVIf;

impl Rule for ValidVIf {
    fn run(&self, ctx: &mut Ctx) {
        let Some(doc) = ctx.doc() else { return };
        // Per element, once (a scan of its attributes per `v-if` is quadratic on repeated ones).
        let mut last: Option<(ElementId, bool, bool)> = None;
        for (e, _, a, k) in body_directives(doc, "if") {
            let (has_else, has_else_if) = match last {
                Some((id, x, y)) if id == e.id => (x, y),
                _ => {
                    let v = (e.has_directive("else"), e.has_directive("else-if"));
                    last = Some((e.id, v.0, v.1));
                    v
                }
            };
            if has_else {
                ctx.report(a.span, "'v-if' and 'v-else' directives can't exist on the same element. You may want 'v-else-if' directives.");
            }
            if has_else_if {
                ctx.report(
                    a.span,
                    "'v-if' and 'v-else-if' directives can't exist on the same element.",
                );
            }
            check_simple(ctx, doc, a, k, ValueRule::Required);
        }
    }
}

pub fn create(_opts: &RuleOptions) -> Option<Box<dyn Rule>> {
    Some(Box::new(ValidVIf))
}
