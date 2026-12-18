//! Stories: what counts as a declared, defined or used component property, ref or prop.

use crate::common::*;

/// Given Vue API names (`toRefs`, `reactive`, `ref`) used without an import
/// When property and reactivity rules run
/// Then they count as Vue APIs only when declared in `globals`.
#[test]
fn undeclared_globals_are_not_vue_apis() {
    let to_refs = "<script setup>\nconst props = defineProps(['a', 'b'])\nconst { a } = toRefs(props)\n</script>";
    let g = json!([{ "groups": ["props", "setup"] }]);
    given("toRefs", "no-unused-properties", g.clone(), to_refs)
        .quiet()
        .globals(json!({ "toRefs": "readonly" }))
        .reports(&["2:33"])
        .globals(Value::Null)
        .code("<script>\nexport default { props: ['a','b'], setup(props){ const {a} = toRefs(props) } }\n</script>")
        .quiet()
        .rule("no-undef-properties", json!([]))
        .code("<template>{{ a }} {{ b }}</template>\n<script>\nexport default { setup(){ const state = reactive({a:1}); return {...toRefs(state)} } }\n</script>")
        .reports(&["1:14", "1:22"])
        .globals(json!({ "reactive": "readonly", "toRefs": "readonly" }))
        .reports(&["1:22"])
        .rule("no-ref-object-reactivity-loss", json!([]))
        .globals(json!({ "ref": "readonly" }))
        .code("<script setup>\nconst count = (ref)(0)\nconst x = count.value\n</script>")
        .reports(&["3:11"]);
}

/// Given a component with `extends` / `mixins` or TS types in template expressions
/// When undefined / unused property rules run
/// Then inherited members are defined, type names are not properties, an empty `mixins` adds nothing.
#[test]
fn properties_defined_elsewhere() {
    let tpl = "<template><i>{{ ptmi }}</i></template>\n";
    // `extends` / `mixins` merge in options defined elsewhere: their members are defined (upstream
    // reports e.g. every PrimeVue `ptmi` from `extends: BaseComponent`).
    given(
        "inherited options",
        "no-undef-properties",
        json!([]),
        &format!("{tpl}<script>\nimport Base from './Base'\nexport default {{ extends: Base }}\n</script>"),
    )
    .quiet()
    .code(&format!("{tpl}<script>\nimport M from './m'\nexport default {{ mixins: [M], methods: {{ f() {{ return this.fromMixin }} }} }}\n</script>"))
    .quiet()
    // An empty `mixins` adds nothing (ESLint-verified).
    .code(&format!("{tpl}<script>\nexport default {{ mixins: [] }}\n</script>"))
    .reports(&["1:17"])
    // A name in a type position of a template expression is erased by the compiler (upstream reports
    // DOM types such as `HTMLInputElement` as undefined).
    .code("<script setup lang=\"ts\">\nconst onInput = (v: string) => v\n</script>\n<template>\n  <input @input=\"onInput(($event.target as HTMLInputElement).value)\" :ref=\"(el: Element) => el\" />\n  <i>{{ missing }}</i>\n</template>\n")
    .reports(&["6:9"])
    // A mixin may read any property of the component.
    .rule("no-unused-properties", json!([]))
    .code("<script>\nimport M from './m'\nexport default { mixins: [M], props: { mr: Object } }\n</script>")
    .quiet()
    .code("<script>\nexport default { props: { mr: Object } }\n</script>")
    .reports(&["2:27"]);
}

/// Given template `ref`s and a `setup()` whose returned bindings cannot be listed
/// When `no-unused-refs` runs
/// Then such refs count as used, literal returns and other instance properties are still checked.
#[test]
fn template_refs_used_through_unknown_bindings() {
    let tpl = "<template><div ref=\"a\" /><div ref=\"b\" /></template>\n";
    // `setup()` returning a spread (or a non-literal) exposes bindings we cannot list; any of them may
    // be the ref a `ref="x"` binds to (upstream reports every such ref as unused).
    given(
        "unused refs",
        "no-unused-refs",
        json!([]),
        &format!("{tpl}<script>\nexport default {{ setup() {{ const api = useX(); return {{ ...api, c: 1 }} }} }}\n</script>"),
    )
    .quiet()
    .code(&format!("{tpl}<script>\nexport default {{ setup: () => useX() }}\n</script>"))
    .quiet()
    // A literal object is still checked (ESLint-verified).
    .code(&format!("{tpl}<script>\nexport default {{ setup() {{ return {{ a: ref() }} }} }}\n</script>"))
    .reports(&["1:35"])
    // `getCurrentInstance().refs` is the Composition API's `this.$refs` (upstream ignores it).
    .code("<script setup>\nconst instance = getCurrentInstance()\nonMounted(() => draw(instance.refs.map))\n</script>\n<template><div ref=\"map\" /></template>")
    .quiet()
    // Only another property of the instance: refs are still checked.
    .code("<script setup>\nconst app = getCurrentInstance().appContext\n</script>\n<template><div ref=\"map\" /></template>")
    .reports(&["4:20"]);
}

/// Given a type alias reused in several union members of `defineProps<>()`
/// When `require-prop-comment` runs
/// Then each prop of the alias is reported once (ESLint-verified).
#[test]
fn type_props_alias_in_union_counted_once() {
    // ESLint-verified: an alias reused in several union members contributes its props once.
    given(
        "prop comments",
        "require-prop-comment",
        json!([]),
        "<script setup lang=\"ts\">\ntype Base<T> = {\n  items?: T\n  editor: string\n}\ntype Props<T> = (Base<T> & { a?: 1 }) | (Base<T> & { b?: 2 })\nconst p = defineProps<Props<number>>()\n</script>",
    )
    .reports(&["3:3", "4:3", "6:30", "6:54"]);
}
