//! vue/attributes-order

use std::collections::HashMap;

use oxc::span::Span;

use crate::ast::*;
use crate::rule::{Ctx, Fix, Rule, RuleOptions, Suggestion};
use crate::utils::tpl_style::key_span;
use crate::utils::tpl_valid::{arg_text, body_elements};

const OTHER_ATTRS: [&str; 3] = ["ATTR_DYNAMIC", "ATTR_STATIC", "ATTR_SHORTHAND_BOOL"];

struct R {
    position: HashMap<String, usize>,
    alphabetical: bool,
    sort_line_length: bool,
    ignore_vbind_object: bool,
}

fn dir_name(a: &Attribute) -> Option<&str> {
    match &a.key {
        AttributeKey::Directive(k) => Some(&k.name.name),
        AttributeKey::Plain(_) => None,
    }
}
fn is_vbind(a: &Attribute) -> bool {
    dir_name(a) == Some("bind")
}
fn is_attr_or_bind_or_model(a: Option<&Attribute>) -> bool {
    a.is_some_and(|a| !a.is_directive() || matches!(dir_name(a), Some("bind" | "model")))
}
fn is_vbind_object(a: Option<&Attribute>) -> bool {
    a.is_some_and(|a| matches!(&a.key, AttributeKey::Directive(k) if k.name.name == "bind" && k.argument.is_none()))
}

fn attribute_name(doc: &Document, a: &Attribute) -> String {
    match &a.key {
        AttributeKey::Plain(k) => k.name.clone(),
        AttributeKey::Directive(k) if k.name.name == "bind" => {
            arg_text(doc, k).unwrap_or("").to_string()
        }
        AttributeKey::Directive(k) => {
            let mut t = format!("v-{}", k.name.name);
            if let Some(arg) = arg_text(doc, k) {
                t.push(':');
                t.push_str(arg);
            }
            for m in &k.modifiers {
                t.push('.');
                t.push_str(&m.name);
            }
            t
        }
    }
}

fn attribute_type(a: &Attribute) -> &'static str {
    let prop = match &a.key {
        AttributeKey::Directive(k) if k.name.name != "bind" => {
            return match k.name.name.as_str() {
                "for" => "LIST_RENDERING",
                "if" | "else-if" | "else" | "show" | "cloak" => "CONDITIONALS",
                "pre" | "once" => "RENDER_MODIFIERS",
                "model" => "TWO_WAY_BINDING",
                "on" => "EVENTS",
                "html" | "text" => "CONTENT",
                "slot" => "SLOT",
                "is" => "DEFINITION",
                _ => "OTHER_DIRECTIVES",
            };
        }
        AttributeKey::Directive(k) => match &k.argument {
            Some(DirectiveArgument::Static(id)) => id.raw_name.as_str(),
            _ => "",
        },
        AttributeKey::Plain(k) => k.name.as_str(),
    };
    match prop {
        "is" => "DEFINITION",
        "id" => "GLOBAL",
        "ref" | "key" => "UNIQUE",
        "slot" | "slot-scope" => "SLOT",
        _ if is_vbind(a) => "ATTR_DYNAMIC",
        _ if a.value.is_none() => "ATTR_SHORTHAND_BOOL",
        _ => "ATTR_STATIC",
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

impl R {
    fn position(&self, a: &Attribute) -> Option<usize> {
        self.position.get(attribute_type(a)).copied()
    }

    fn is_alphabetical(doc: &Document, prev: &Attribute, cur: &Attribute) -> bool {
        let (p, c) = (attribute_name(doc, prev), attribute_name(doc, cur));
        if p == c {
            return is_vbind(prev) <= is_vbind(cur);
        }
        p.encode_utf16().lt(c.encode_utf16())
    }

    /// `node` / `prev` are indices into the start tag's attributes.
    fn report(ctx: &mut Ctx, doc: &Document, tag: &Tag, node: usize, prev: usize) {
        let attrs = tag.attrs;
        let cur_text = doc.slice(key_span(&attrs[node]));
        let prev_text = doc.slice(key_span(&attrs[prev]));
        let n = &attrs[node];
        // `node` moves before `prev..node`, the attributes it must stay on the same side of
        // (`v-bind` objects for an attribute; attributes and objects for an object) move up first.
        let node_obj = is_vbind_object(Some(n));
        let node_attr = !node_obj && is_attr_or_bind_or_model(Some(n));
        let is_move_up = |i: usize| -> bool {
            let a = Some(&attrs[i]);
            if node_obj {
                is_attr_or_bind_or_model(a)
            } else if node_attr {
                is_vbind_object(a)
            } else {
                false
            }
        };
        // Attributes written without whitespace between them (`a="1"b="2"`, a parse error) would merge
        // into one once their texts are swapped.
        let glued = tag.glued[node] > tag.glued[prev];
        // The fix rewrites `prev..=node` with the same text length: past the fix budget it is not
        // built (each report's fix spans the whole range, quadratic on a long tag).
        let cost = (attrs[node].span.end - attrs[prev].span.start) as usize;
        let fix = if glued || !ctx.fix_room(cost) {
            None
        } else {
            // Moved-up attributes go to the front in reverse order, then `node`, then the rest.
            let (mut ups, mut rest) = (Vec::new(), Vec::new());
            for i in prev..node {
                if is_move_up(i) {
                    ups.push(i);
                } else {
                    rest.push(i);
                }
            }
            let moves = ups
                .iter()
                .rev()
                .copied()
                .chain(std::iter::once(node))
                .chain(rest);
            // The k-th slot of `prev..=node` gets the k-th moved text, the source between slots
            // kept: `Fix::merge` of one edit per slot, written at once.
            let (start, end) = (attrs[prev].span.start, attrs[node].span.end);
            let mut text = String::with_capacity(cost);
            let mut pos = start;
            for (slot, m) in (prev..=node).zip(moves) {
                let target = attrs[slot].span;
                text.push_str(&doc.source[pos as usize..target.start as usize]);
                text.push_str(doc.slice(attrs[m].span));
                pos = target.end;
            }
            Some(Fix::replace(Span::new(start, end), text))
        };
        // isVBindObjectOverrideChanged(before, after): some (`v-bind` object, attribute) pair of
        // `prev..=node` changes order. With `node` an attribute, the objects of `prev..node` move
        // before all of it: changed when an attribute there comes before an object. With `node`
        // an object, the attributes and objects of `prev..node` reverse: changed when there is one
        // of each. Otherwise nothing of the pairs moves. O(1) from the tag's tables (a comparison
        // per pair is cubic on a long tag).
        let suggest = if node_attr {
            tag.next_attr[prev] < tag.last_obj_before[node].map_or(0, |o| o + 1)
                && tag.last_obj_before[node].is_some_and(|o| o >= prev)
        } else if node_obj {
            tag.objs[node] > tag.objs[prev] && tag.attr_count[node] > tag.attr_count[prev]
        } else {
            false
        };
        let msg = format!("Attribute \"{cur_text}\" should go before \"{prev_text}\".");
        if suggest {
            let sugg = fix
                .map(|fix| Suggestion {
                    message_id: Some("moveAttribute"),
                    desc: format!(
                        "Move \"{cur_text}\" before \"{prev_text}\", which changes what `v-bind=\"...\"` overrides."
                    ),
                    fix,
                })
                .into_iter()
                .collect();
            ctx.push(n.span, Some("expectedOrder"), msg, None, sugg);
        } else {
            ctx.report_fix(n.span, Some("expectedOrder"), msg, fix);
        }
    }
}

/// One start tag's attributes with prefix tables over their indices, for O(1) checks of a range
/// `prev..node` per report.
struct Tag<'e> {
    attrs: &'e [Attribute],
    /// `[i]`: `v-bind` objects among `attrs[..i]`.
    objs: Vec<u32>,
    /// `[i]`: attributes (plain, `v-bind`, `v-model`; objects not) among `attrs[..i]`.
    attr_count: Vec<u32>,
    /// `[i]`: glued pairs (`attrs[j]` ends where `attrs[j + 1]` starts or later) with `j < i`.
    glued: Vec<u32>,
    /// `[i]`: the first attribute (as `attr_count`) at or after `i`; `attrs.len()` when none.
    next_attr: Vec<usize>,
    /// `[i]`: the last `v-bind` object before `i`.
    last_obj_before: Vec<Option<usize>>,
}

impl<'e> Tag<'e> {
    fn new(attrs: &'e [Attribute]) -> Self {
        let n = attrs.len();
        let is_obj = |i: usize| is_vbind_object(Some(&attrs[i]));
        let is_attr = |i: usize| !is_obj(i) && is_attr_or_bind_or_model(Some(&attrs[i]));
        let (mut objs, mut attr_count, mut glued) = (vec![0; n + 1], vec![0; n + 1], vec![0; n + 1]);
        let mut last_obj_before = vec![None; n + 1];
        for i in 0..n {
            objs[i + 1] = objs[i] + u32::from(is_obj(i));
            attr_count[i + 1] = attr_count[i] + u32::from(is_attr(i));
            let g = i + 1 < n && attrs[i].span.end >= attrs[i + 1].span.start;
            glued[i + 1] = glued[i] + u32::from(g);
            last_obj_before[i + 1] = if is_obj(i) { Some(i) } else { last_obj_before[i] };
        }
        let mut next_attr = vec![n; n + 1];
        for i in (0..n).rev() {
            next_attr[i] = if is_attr(i) { i } else { next_attr[i + 1] };
        }
        Self {
            attrs,
            objs,
            attr_count,
            glued,
            next_attr,
            last_obj_before,
        }
    }
}

impl Rule for R {
    fn run(&self, ctx: &mut Ctx) {
        let Some(doc) = ctx.doc() else { return };
        for e in body_elements(doc) {
            let all = e.attributes();
            // indices into `all` after the v-bind-object filter
            let filtered: Vec<usize> = (0..all.len())
                .filter(|&i| {
                    let a = Some(&all[i]);
                    !(self.ignore_vbind_object && is_vbind_object(a))
                        && (!is_vbind_object(a)
                            || (!is_attr_or_bind_or_model(i.checked_sub(1).map(|j| &all[j]))
                                && !is_attr_or_bind_or_model(all.get(i + 1))))
                })
                .collect();
            // `filtered` index → the first later attribute (not a `v-bind` object), one backward pass
            // (a forward scan per `v-bind` object is quadratic).
            let mut next_attr: Vec<Option<usize>> = vec![None; filtered.len()];
            let mut after: Option<usize> = None;
            for fi in (0..filtered.len()).rev() {
                next_attr[fi] = after;
                let a = Some(&all[filtered[fi]]);
                if is_attr_or_bind_or_model(a) && !is_vbind_object(a) {
                    after = Some(filtered[fi]);
                }
            }
            let position_at = |fi: usize| -> Option<usize> {
                let a = &all[filtered[fi]];
                if is_vbind_object(Some(a))
                    && let Some(ni) = next_attr[fi]
                {
                    return self.position(&all[ni]);
                }
                self.position(a)
            };
            let list: Vec<(usize, usize)> = (0..filtered.len())
                .filter_map(|fi| position_at(fi).map(|p| (filtered[fi], p)))
                .collect();
            if list.len() <= 1 {
                continue;
            }
            let tag = Tag::new(all);
            let (mut prev, mut prev_pos) = list[0];
            for &(cur, pos) in &list[1..] {
                let mut valid = prev_pos <= pos;
                if valid && prev_pos == pos {
                    let mut by_len = false;
                    if self.sort_line_length {
                        let (pl, cl) = (
                            utf16_len(doc.slice(all[prev].span)),
                            utf16_len(doc.slice(all[cur].span)),
                        );
                        if pl != cl {
                            valid = pl < cl;
                            by_len = true;
                        }
                    }
                    if self.alphabetical && !by_len {
                        valid = R::is_alphabetical(doc, &all[prev], &all[cur]);
                    }
                }
                if valid {
                    prev = cur;
                    prev_pos = pos;
                } else {
                    R::report(ctx, doc, &tag, cur, prev);
                }
            }
        }
    }
}

pub fn create(opts: &RuleOptions) -> Option<Box<dyn Rule>> {
    let o = opts.get(0);
    let default = serde_json::json!([
        "DEFINITION",
        "LIST_RENDERING",
        "CONDITIONALS",
        "RENDER_MODIFIERS",
        "GLOBAL",
        ["UNIQUE", "SLOT"],
        "TWO_WAY_BINDING",
        "OTHER_DIRECTIVES",
        OTHER_ATTRS,
        "EVENTS",
        "CONTENT"
    ]);
    let order = o["order"]
        .as_array()
        .unwrap_or_else(|| default.as_array().unwrap());
    let mut position = HashMap::new();
    for (i, item) in order.iter().enumerate() {
        let items: Vec<&str> = match item {
            serde_json::Value::Array(a) => a.iter().filter_map(|v| v.as_str()).collect(),
            serde_json::Value::String(s) => vec![s.as_str()],
            _ => Vec::new(),
        };
        for it in items {
            if it == "OTHER_ATTR" {
                for oa in OTHER_ATTRS {
                    position.insert(oa.to_string(), i);
                }
            } else {
                position.insert(it.to_string(), i);
            }
        }
    }
    Some(Box::new(R {
        position,
        alphabetical: o["alphabetical"].as_bool() == Some(true),
        sort_line_length: o["sortLineLength"].as_bool() == Some(true),
        ignore_vbind_object: o["ignoreVBindObject"].as_bool() == Some(true),
    }))
}
