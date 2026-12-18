//! vue/use-v-on-exact

use std::collections::HashMap;

use oxc::span::Span;

use crate::rule::{Ctx, Rule, RuleOptions};
use crate::utils::template::{directive_key, is_custom_component};
use crate::utils::tpl_valid::{arg_text, body_elements};

const SYSTEM_MODIFIERS: [&str; 4] = ["ctrl", "shift", "alt", "meta"];
const GLOBAL_MODIFIERS: [&str; 7] = [
    "stop", "prevent", "capture", "self", "once", "passive", "native",
];
const KEYBOARD_EVENTS: [&str; 3] = ["keydown", "keypress", "keyup"];

struct Event<'d> {
    name: &'d str,
    span: Span,
    modifiers: Vec<&'d str>,
    has_handler: bool,
}

fn is_system(m: &str) -> bool {
    SYSTEM_MODIFIERS.contains(&m)
}

fn joined(mods: &[&str], f: fn(&str) -> bool) -> String {
    let mut v: Vec<&str> = mods.iter().copied().filter(|m| f(m)).collect();
    v.sort_unstable();
    v.join(",")
}

fn is_global_only_keyboard_stop(e: &Event) -> bool {
    KEYBOARD_EVENTS.contains(&e.name)
        && e.modifiers.contains(&"stop")
        && !e.has_handler
        && e.modifiers.iter().all(|m| GLOBAL_MODIFIERS.contains(m))
}

/// An event's modifiers as `conflicted` compares them, computed once per event.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Sig {
    /// Key modifiers (not global, not system), sorted and joined.
    key: String,
    /// System modifiers, sorted and joined.
    sys: String,
    exact: bool,
    no_modifiers: bool,
}

impl Sig {
    fn of(e: &Event) -> Self {
        let key = |m: &str| !GLOBAL_MODIFIERS.contains(&m) && !is_system(m);
        Sig {
            key: joined(&e.modifiers, key),
            sys: joined(&e.modifiers, is_system),
            exact: e.modifiers.contains(&"exact"),
            no_modifiers: e.modifiers.is_empty(),
        }
    }
}

/// `base` makes `event` need `.exact` (spans aside: an event never conflicts with itself).
fn conflicted(base: &Sig, event: &Event, es: &Sig) -> bool {
    if es.exact || (base.exact && is_global_only_keyboard_stop(event)) {
        return false;
    }
    if !es.key.is_empty() && !base.key.is_empty() && es.key != base.key {
        return false;
    }
    !base.no_modifiers && base.sys != es.sys && base.sys.contains(es.sys.as_str())
}

struct UseVOnExact;

impl Rule for UseVOnExact {
    fn run(&self, ctx: &mut Ctx) {
        let Some(doc) = ctx.doc() else { return };
        for el in body_elements(doc) {
            let custom = is_custom_component(el, false);
            let mut events: Vec<Event> = el
                .attributes()
                .iter()
                .filter_map(|a| {
                    let k = directive_key(a).filter(|k| k.name.name == "on")?;
                    Some(Event {
                        name: arg_text(doc, k).unwrap_or(""),
                        span: k.span,
                        modifiers: k.modifiers.iter().map(|m| m.name.as_str()).collect(),
                        has_handler: a.value.is_some(),
                    })
                })
                .collect();
            if custom {
                events.retain(|e| e.modifiers.contains(&"native"));
            }
            // Group by event name, in first-seen order (a map, not a scan per event).
            let mut names: Vec<&str> = Vec::new();
            let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
            for (i, e) in events.iter().enumerate() {
                groups
                    .entry(e.name)
                    .or_insert_with(|| {
                        names.push(e.name);
                        Vec::new()
                    })
                    .push(i);
            }
            for name in names {
                let group: Vec<&Event> = groups[name].iter().map(|&i| &events[i]).collect();
                if !group
                    .iter()
                    .any(|e| e.modifiers.iter().any(|m| is_system(m)))
                {
                    continue;
                }
                let sigs: Vec<Sig> = group.iter().map(|e| Sig::of(e)).collect();
                // Distinct base signatures, each with up to two spans: an event is checked against
                // each signature once (a check per pair is quadratic on repeated events).
                let mut bases: Vec<(&Sig, Vec<Span>)> = Vec::new();
                let mut base_at: HashMap<&Sig, usize> = HashMap::new();
                for (sig, e) in sigs.iter().zip(&group) {
                    let i = *base_at.entry(sig).or_insert_with(|| {
                        bases.push((sig, Vec::new()));
                        bases.len() - 1
                    });
                    if bases[i].1.len() < 2 {
                        bases[i].1.push(e.span);
                    }
                }
                for (e, es) in group.iter().zip(&sigs) {
                    let hit = bases.iter().any(|(b, spans)| {
                        spans.iter().any(|s| *s != e.span) && conflicted(b, e, es)
                    });
                    if hit {
                        ctx.report(e.span, "Consider to use '.exact' modifier.");
                    }
                }
            }
        }
    }
}

pub fn create(_opts: &RuleOptions) -> Option<Box<dyn Rule>> {
    Some(Box::new(UseVOnExact))
}
