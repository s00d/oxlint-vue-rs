//! vue/no-textarea-mustache

use crate::ast::ExprParent;
use crate::rule::{Ctx, Rule, RuleOptions};
use crate::utils::template::template_expr_containers;

struct NoTextareaMustache;

impl Rule for NoTextareaMustache {
    fn run(&self, ctx: &mut Ctx) {
        let Some(doc) = ctx.doc() else { return };
        // Element id → it or an ancestor is a `<textarea>` (elements come parents first).
        let mut in_textarea = vec![false; doc.elements.len()];
        for e in &doc.elements {
            in_textarea[e.id.0 as usize] = e.raw_name == "textarea"
                || e.parent.is_some_and(|p| in_textarea[p.0 as usize]);
        }
        for c in template_expr_containers(doc) {
            let ExprParent::Element(Some(p)) = c.parent else {
                continue;
            };
            if in_textarea[p.0 as usize] {
                ctx.report(c.span, "Unexpected mustache. Use 'v-model' instead.");
            }
        }
    }
}

pub fn create(_opts: &RuleOptions) -> Option<Box<dyn Rule>> {
    Some(Box::new(NoTextareaMustache))
}
