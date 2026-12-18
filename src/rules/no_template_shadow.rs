//! vue/no-template-shadow

use std::collections::{HashMap, HashSet};

use crate::ast::{Child, Document, ElementId};
use crate::rule::{Ctx, Rule, RuleOptions, fmt_msg};
use crate::utils::vue_component as vc;

struct R {
    allow: Vec<String>,
}

const GROUPS: [&str; 6] = ["props", "computed", "data", "asyncData", "methods", "setup"];

/// Reports template variables declared again in an upper scope (an ancestor's variable, a script
/// binding). One walk down the tree with a name → count map of the scope, the element's own names
/// added on the way down and removed on the way up: a copy of the scope per element is quadratic
/// on deep nesting.
fn walk(ctx: &mut Ctx, doc: &Document, root: ElementId, js: &HashSet<String>, allow: &[String]) {
    let mut scope: HashMap<&str, u32> = HashMap::new();
    // (element, names it added; `None` = entering): iterative, nesting depth is unbounded.
    let mut stack: Vec<(ElementId, Option<Vec<&str>>)> = vec![(root, None)];
    while let Some((id, added)) = stack.pop() {
        if let Some(added) = added {
            for n in added {
                if let Some(c) = scope.get_mut(n) {
                    *c -= 1;
                    if *c == 0 {
                        scope.remove(n);
                    }
                }
            }
            continue;
        }
        let e = doc.element(id);
        let mut added = Vec::new();
        for v in &e.variables {
            if allow.contains(&v.name) {
                continue;
            }
            if scope.contains_key(v.name.as_str()) || js.contains(&v.name) {
                ctx.report(
                    v.span,
                    fmt_msg("Variable '{{name}}' is already declared in the upper scope.", &[("name", &v.name)]),
                );
            } else {
                *scope.entry(v.name.as_str()).or_default() += 1;
                added.push(v.name.as_str());
            }
        }
        stack.push((id, Some(added)));
        for c in e.children.iter().rev() {
            if let Child::Element(c) = c {
                stack.push((*c, None));
            }
        }
    }
}

impl Rule for R {
    fn run(&self, ctx: &mut Ctx) {
        let file = ctx.file;
        let Some(doc) = file.doc.as_ref() else { return };
        let Some(root) = doc.template_body else { return };
        let mut js: HashSet<String> = HashSet::new();
        if vc::is_script_setup(file)
            && let Some(sem) = file.semantic
        {
            let s = sem.scoping();
            for (name, _) in s.get_bindings(s.root_scope_id()).iter() {
                js.insert(name.to_string());
            }
        }
        for m in vc::macros_of(file, vc::MacroKind::DefineProps) {
            for p in vc::props_from_define_props(file, m.call) {
                if let Some(n) = p.name() {
                    js.insert(n);
                }
            }
        }
        for o in vc::vue_objects(file) {
            for p in vc::iterate_properties(o.obj, &GROUPS) {
                js.insert(p.name);
            }
        }
        walk(ctx, doc, root, &js, &self.allow);
    }
}

pub fn create(opts: &RuleOptions) -> Option<Box<dyn Rule>> {
    let allow = opts.get(0)["allow"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    Some(Box::new(R { allow }))
}
