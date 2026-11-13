//! Stories: what `--fix` must never break — rendered text, attribute values, Vue compile rules,
//! comments, line endings, convergence. Each fix step also checks the fix invariants (output parses,
//! nothing lost, a second `--fix` changes nothing): see `common::Sfc::run_fix`.

use crate::common::*;

/// Given an element whose only content is whitespace
/// When `--fix` makes it self-closing
/// Then only ASCII whitespace outside `<pre>`/`<textarea>` counts as empty: U+00A0 / U+3000 are text
/// for Vue (JS `trim()` would drop them).
#[test]
fn self_closing_keeps_rendered_whitespace() {
    // U+00A0 / U+3000 are text for Vue (its whitespace is ASCII only); JS `trim()` drops them.
    given(
        "self-closing",
        "html-self-closing",
        json!([]),
        "<template><div>\u{a0}</div></template>",
    )
    .no_fix()
    .code("<template><div>\u{3000}</div></template>")
    .no_fix()
    .code("<template><pre> </pre></template>")
    .no_fix()
    .code("<template><textarea>\n</textarea></template>")
    .no_fix()
    .code("<template><pre><code v-html=\"x\">\n</code></pre></template>")
    .no_fix()
    // ASCII whitespace only: the element is empty for Vue.
    .code("<template><div> \n</div></template>")
    .fixes_to("<template><div /></template>")
    .quiet();
}

/// Given siblings without blank lines between them
/// When `--fix` adds the lines
/// Then nothing inside `<pre>` changes, and spaces Vue renders (`</b> <i>`, `<br />` before text) stay:
/// those are reported but never fixed.
#[test]
fn padding_between_tags_keeps_rendered_spaces() {
    given(
        "padding-between-tags",
        "padding-line-between-tags",
        json!([]),
        "<template>\n  <pre><span>a</span>\n<span>b</span></pre>\n  <div></div>\n  <p></p>\n</template>",
    )
    // Inside `<pre>` a blank line is rendered: only the siblings outside get one.
    .fixes_to(
        "<template>\n  <pre><span>a</span>\n<span>b</span></pre>\n\n  <div></div>\n\n  <p></p>\n</template>",
    )
    .quiet()
    // `</b> <i>`: a line break there makes Vue drop the space; one after `<br />` before text adds a
    // space to the text. Both are still reported, never fixed.
    .code("<template>\n  <p><b>a</b> <i>b</i></p>\n  <p>x<br />y<br />z</p>\n</template>")
    .reports_n(3)
    .fixes_to("<template>\n  <p><b>a</b> <i>b</i></p>\n\n  <p>x<br />y<br />z</p>\n</template>")
    .reports_n(2)
    .no_fix();
}

/// Given a mustache holding only a string literal
/// When `--fix` inlines it
/// Then it does so only where the text renders the same (`<b>\n  {{ 'a' }}\n</b>` renders "a", the
/// inlined `<b>\n  a\n</b>` would render " a ").
#[test]
fn useless_mustache_keeps_dropped_whitespace_dropped() {
    // `<b>\n  {{ 'a' }}\n</b>` renders "a"; `<b>\n  a\n</b>` renders " a ".
    given(
        "useless-mustaches",
        "no-useless-mustaches",
        json!([]),
        "<template><b>\n  {{ 'a' }}\n</b></template>",
    )
    .reports_n(1)
    .no_fix()
    .code("<template><b>x {{ 'a' }} y</b></template>")
    .fixes_to("<template><b>x a y</b></template>")
    .quiet();
}

/// Given a mustache ending in a `//` comment
/// When `--fix` removes the spaces before `}}`
/// Then the comment keeps its line break (joining it with `}}` would comment out the mustache end).
#[test]
fn line_comments_keep_their_line_break() {
    // Joining `// comment` with `}}` comments out the end of the mustache.
    given(
        "mustache spacing",
        "mustache-interpolation-spacing",
        json!(["never"]),
        "<template>\n  {{\n    message\n    // comment\n  }}\n</template>",
    )
    .fix_if_any("keeps `// comment\\n`", |o| o.contains("// comment\n"));
}

/// Given dynamic attribute values without quotes
/// When spacing rules report inside them
/// Then nothing is fixed: a space would end the value (`:class=foo + "bar"`).
#[test]
fn unquoted_values_get_no_spaces() {
    given(
        "unquoted value",
        "space-infix-ops",
        json!([]),
        "<template><div :class=foo+'bar'></div></template>",
    )
    .reports_n(1)
    .no_fix()
    .rule("key-spacing", json!([]))
    .code("<template><div :style={height:1}></div></template>")
    .reports_n(1)
    .no_fix();
}

/// Given attribute values whose fix would need their own delimiter
/// When `dot-notation` / `html-closing-bracket-spacing` could fix them
/// Then nothing is fixed: `["default"]` would end `v-if="…"`, `foo=a/>` would make the value `a/`.
#[test]
fn values_keep_their_delimiters() {
    given(
        "dot notation in attribute",
        "dot-notation",
        json!([{ "allowKeywords": false }]),
        "<template><div v-if=\"$slots.default\" /></template>",
    )
    .no_fix()
    .rule(
        "html-closing-bracket-spacing",
        json!([{ "selfClosingTag": "never" }]),
    )
    .code("<template><div foo=a /></template>")
    .no_fix();
}

/// Given two attributes glued without a space (`b="1"#x"`, a parse error)
/// When `attributes-order` reorders them
/// Then they are never merged into one attribute.
#[test]
fn glued_attributes_stay_apart() {
    given(
        "glued attributes",
        "attributes-order",
        json!([]),
        "<template><MyComp v-slot=\"s\" b=\"1\"#x\" /></template>",
    )
    .fix_if_any("glued attributes stay apart", |o| {
        !o.contains("\"#x\"b=") && !o.contains("\"b=")
    });
}

/// Given duplicate class names in static and dynamic `class` bindings
/// When the file is linted and fixed
/// Then fragments glued to an interpolation are not names, whole names are reported, and the fix keeps
/// the template literal delimiters.
#[test]
fn duplicate_class_names_in_dynamic_classes() {
    let f = given(
        "duplicate classes",
        "no-duplicate-class-names",
        json!([]),
        // `hover:text-X-600` and `focus-visible:text-X-600` differ: no `-600` class exists.
        "<template><a :class=\"`text-${c}-500 hover:text-${c}-600 focus:text-${c}-600`\" /></template>",
    )
    .quiet();
    // A class-name fragment glued to an interpolation or a concatenated operand is not a class name.
    let f = [
        "<template><a :class=\"`btn-${a} btn-${b}`\" /></template>",
        "<template><a :class=\"'p-' + s + ' m-' + s\" /></template>",
        "<template><a class=\"x\" :class=\"`${a}x`\" /></template>",
    ]
    .iter()
    .fold(f, |f, c| f.code(c).quiet());
    // Whole names next to an interpolation are still checked and fixed.
    f.code("<template><a :class=\"`a ${x} a`\" /></template>")
        .reports(&["1:22"])
        .code("<template><a :class=\"'foo ' + 'foo'\" /></template>")
        .reports(&["1:22"])
        // `${x}y y y`: one `y` is duplicated, but the raw-text fix would drop the fragment too.
        .code("<template><a :class=\"`${x}y y y`\" /></template>")
        .reports(&["1:26"])
        .no_fix()
        // The fix keeps the template literal's `}` / `${` delimiters (upstream writes `` `${x} b} ``).
        .code("<template><a :class=\"`${x} b b`\" /><a :class=\"`b b ${x}`\" /></template>")
        .fixes_to("<template><a :class=\"`${x} b`\" /><a :class=\"`b ${x}`\" /></template>")
        .quiet()
        // Static `class`: plain strings, multiple spaces collapse to the kept separator.
        .code("<template><a class=\"a b a c\" /><b class=\"foo foo\" /></template>")
        .fixes_to("<template><a class=\"a b c\" /><b class=\"foo\" /></template>")
        .quiet();
}

/// Given component names in the wrong casing
/// When `--fix` renames them
/// Then no rename produces an HTML element (`<address>`) or an invalid identifier key.
#[test]
fn casing_fixes_produce_valid_names() {
    // `<Address>` in kebab-case would be the HTML `<address>` element.
    given(
        "kebab casing",
        "component-name-in-template-casing",
        json!(["kebab-case", { "registeredComponentsOnly": false }]),
        "<template><Address /><MyComp /></template>",
    )
    .fixes_to("<template><Address /><my-comp /></template>")
    // `Fio.fio` is no identifier and still not PascalCase: no fix. `'foo-bar'` → `FooBar`.
    .rule("component-options-name-casing", json!([]))
    .code("<script>\nexport default { components: { 'fio.fio': A, 'foo-bar': B } }\n</script>")
    .fixes_to("<script>\nexport default { components: { 'fio.fio': A, FooBar: B } }\n</script>")
    .reports_n(1)
    .no_fix();
}

/// Given a deprecated `.sync` binding
/// When `--fix` rewrites it as `v-model:x`
/// Then only on components with an assignable value: elsewhere Vue 3 rejects `v-model:x`.
#[test]
fn v_bind_sync_becomes_v_model_only_where_it_compiles() {
    // Vue 3: `v-model:x` on a plain element (also `<tr :is>`) or with a non-assignable value is a
    // compile error.
    given(
        "v-bind.sync",
        "no-deprecated-v-bind-sync",
        json!([]),
        "<template><div :foo.sync=\"bar\" /></template>",
    )
    .reports_n(1)
    .no_fix()
    .code("<template><tr :is=\"row\" :foo.sync=\"bar\" /></template>")
    .no_fix()
    .code("<template><MyComp :foo.sync=\"bar()\" /></template>")
    .no_fix()
    .code("<template><MyComp :foo.sync=\"a.b\" /></template>")
    .fixes_to("<template><MyComp v-model:foo=\"a.b\" /></template>")
    .quiet();
}

/// Given a `v-bind` of a string literal
/// When `--fix` turns it into a static attribute
/// Then only where that leaves one valid attribute (not next to a static `class`, not a dynamic name).
#[test]
fn useless_v_bind_keeps_one_valid_attribute() {
    // Static `class` next to `:class` is merged by Vue; two `class` attributes are an error.
    given(
        "useless v-bind",
        "no-useless-v-bind",
        json!([]),
        "<template><div class=\"a\" :class=\"'b'\" /></template>",
    )
    .no_fix()
    // A dynamic name has no static spelling.
    .code("<template><div :[k]=\"'v'\" /></template>")
    .no_fix()
    .code("<template><div :title=\"'a'\" /></template>")
    .fixes_to("<template><div title=\"a\" /></template>")
    .quiet();
}

/// Given an arrow-function handler with option `inline`
/// When `--fix` inlines its body
/// Then only bodies Vue compiles inline: statements separated by `;`, no declarations.
#[test]
fn inline_handler_fix_compiles() {
    // Vue wraps a handler in `{ }` only when it has a `;`: two statements without one do not compile.
    given(
        "inline handler",
        "v-on-handler-style",
        json!(["inline"]),
        "<template><b @click=\"() => {\n  f()\n  g()\n}\" /></template>",
    )
    .no_fix()
    // Vue does not scope declarations in an inline handler: `g(x)` would read `_ctx.x`.
    .code("<template><b @click=\"() => { const x = f(); g(x) }\" /></template>")
    .no_fix()
    .code("<template><b @click=\"() => { f(); g() }\" /></template>")
    .fixes_to("<template><b @click=\" f(); g() \" /></template>")
    .quiet();
}

/// Given parentheses around a sequence expression in a mustache
/// When `--fix` removes extra parens
/// Then one pair stays: `{{ a, b }}` is not a single expression for Vue.
#[test]
fn extra_parens_keep_template_sequences() {
    // `{{ a, b }}` is not a single expression: Vue would put `a, b` in an argument list.
    given(
        "extra parens",
        "no-extra-parens",
        json!([]),
        "<template>{{ (a, b) }}</template>",
    )
    .no_fix()
    .code("<template>{{ ((a, b)) }}</template>")
    .fixes_to("<template>{{ (a, b) }}</template>")
    .quiet();
}

/// Given template expressions without `this` and option `always`
/// When `--fix` adds `this.`
/// Then globals (`Math`), object shorthands (`{ a }` → `{ a: this.a }`) and TS types stay valid.
#[test]
fn this_in_template_always_keeps_globals_shorthands_and_types() {
    given(
        "this always",
        "this-in-template",
        json!(["always"]),
        "<template><div @click=\"f({ a }, Math.max(b))\" /></template>",
    )
    .fixes_to("<template><div @click=\"this.f({ a: this.a }, Math.max(this.b))\" /></template>")
    .quiet()
    .code("<script setup lang=\"ts\"></script>\n<template><b @click=\"(e: MouseEvent) => g(e)\" /></template>")
    .fixes_to(
        "<script setup lang=\"ts\"></script>\n<template><b @click=\"(e: MouseEvent) => this.g(e)\" /></template>",
    )
    .quiet();
}

/// Given `defineProps()` assigned to a non-standard name
/// When `--fix --fix-suggestions` applies the rename suggestion
/// Then every use follows, and there is no suggestion where the name is taken or a shorthand key
/// would change.
#[test]
fn macro_variable_rename_follows_uses() {
    given(
        "macro variable",
        "require-macro-variable-name",
        json!([]),
        "<template>{{ p.a }}</template>\n<script setup>\nconst p = defineProps(['a'])\nconsole.log(p.a)\n</script>",
    )
    .reports_n(1)
    .fix_suggestions()
    .fixes_to(
        "<template>{{ props.a }}</template>\n<script setup>\nconst props = defineProps(['a'])\nconsole.log(props.a)\n</script>",
    )
    // The name is taken: renaming would declare it twice.
    .code("<script setup>\nconst slots = defineSlots()\nconst s = useSlots()\n</script>")
    .reports_n(1)
    .no_fix()
    // `{ p }` would change the key.
    .code("<script setup>\nconst p = defineProps(['a'])\nexport const x = { p }\n</script>")
    .reports_n(1)
    .no_fix();
}

/// Given an `export default {}` holding only a comment and no `name`
/// When `--fix --fix-suggestions` adds the name
/// Then the comment stays after it.
#[test]
fn name_suggestion_keeps_comments() {
    given(
        "name property",
        "require-name-property",
        json!([]),
        "<script>\nexport default {\n  // todo\n}\n</script>",
    )
    .reports_n(1)
    .fix_suggestions()
    .fixes_to("<script>\nexport default {\n  name: 't',\n  // todo\n}\n</script>")
    .quiet();
}

/// Given a block holding only a comment
/// When the file is linted and fixed
/// Then the block is reported as empty but not removed.
#[test]
fn comment_only_block_is_not_removed() {
    given(
        "empty block",
        "no-empty-component-block",
        json!([]),
        "<template><!-- later --></template>\n<script>\nexport default {}\n</script>\n",
    )
    .reports_n(1)
    .no_fix();
}

/// Given a `:class` array with static strings and a comment between them
/// When `--fix` moves the static names to `class`
/// Then the comment stays in the binding.
#[test]
fn separate_static_class_keeps_comments() {
    given(
        "static class",
        "prefer-separate-static-class",
        json!([]),
        "<template><div :class=\"[\n  'a',\n  // why\n  'b',\n  { c: d },\n]\" /></template>",
    )
    .fixes_so("keeps `// why`", |o| {
        o.contains("// why") && o.contains("class=\"a b\"")
    });
}

/// Given component options with comment lines and a blank line between single-line properties
/// When `--fix` groups single-line properties (default)
/// Then the two comment lines are not a blank line; the real blank line before `default` goes.
#[test]
fn component_padding_keeps_comment_lines() {
    given(
        "component padding",
        "padding-lines-in-component-definition",
        json!([]),
        "<script>\nexport default {\n  props: {\n    data: {\n      required: true,\n      // one\n      // two\n      type: Number,\n\n      default: 1,\n    },\n  },\n}\n</script>",
    )
    .fixes_to("<script>\nexport default {\n  props: {\n    data: {\n      required: true,\n      // one\n      // two\n      type: Number,\n      default: 1,\n    },\n  },\n}\n</script>")
    .quiet();
}

/// Given mis-indented comments at the start of `<script>` blocks
/// When `script-indent` reports and fixes
/// Then leading comments are indented like the code, a trailing one is left alone, and with two
/// blocks the range starts at the `<script>` text or the first statement, whichever is first.
#[test]
fn script_indent_checks_leading_comments() {
    given(
        "script indent",
        "script-indent",
        json!([]),
        "<script>\n  // line\n    /* b */\nconst a = 1\n  // trailing\n</script>",
    )
    .reports(&["2:1", "3:1"])
    .fixes_to("<script>\n// line\n/* b */\nconst a = 1\n  // trailing\n</script>")
    .quiet()
    .code("<script>\n  /* a */ const a = 1\n</script>")
    .reports(&["2:1"])
    .code("<script>\n  // line\nconst a = 1\n</script>\n<script setup>\n  // s\nconst b = 2\n</script>")
    .reports(&["2:1", "6:1"])
    .code("<script setup>\n  // s\nconst b = 2\n</script>\n<script>\n   // line\nexport default {}\n</script>")
    .reports(&["6:1"]);
}

/// Given `export default defineComponent({...})` next to `<script setup>`
/// When `--fix` moves the options into `defineOptions()`
/// Then the blank lines above the removed export stay (ESLint-verified).
#[test]
fn moving_options_into_define_options() {
    // ESLint-verified: the removed `export default` starts at the end of the previous line, one line
    // terminator only — blank lines above it stay.
    given(
        "prefer-define-options",
        "prefer-define-options",
        json!([]),
        "<script>\nimport { defineComponent } from 'vue'\n\nexport default defineComponent({ inheritAttrs: true })\n</script>\n<script setup>\nconst a = 1\n</script>\n",
    )
    .reports_n(1)
    .fixes_to("<script>\nimport { defineComponent } from 'vue'\n\n</script>\n<script setup>\ndefineOptions(defineComponent({ inheritAttrs: true }))\n\nconst a = 1\n</script>\n")
    .quiet();
}

/// Given a CRLF file
/// When `--fix` inserts line breaks
/// Then they are CRLF too, and an LF file gets LF only.
#[test]
fn line_endings_survive_fixes() {
    let crlf = "<template>\r\n  <div a=\"1\" b=\"2\"></div>\r\n</template>\r\n<script>\r\nexport default {}\r\n</script>\r\n";
    given("CRLF file", "max-attributes-per-line", json!([]), crlf)
        .fixes_so("CRLF only", |o| !o.replace("\r\n", "").contains('\n'))
        .code(crlf)
        .rule("padding-line-between-blocks", json!([]))
        .fixes_so("blank line as CRLF", |o| {
            o.contains("</template>\r\n\r\n<script>")
        })
        // LF files stay LF.
        .code(&crlf.replace("\r\n", "\n"))
        .rule("max-attributes-per-line", json!([]))
        .fixes_so("LF only", |o| !o.contains('\r'));
}

/// Given inputs where fixes could undo each other
/// When `--fix` runs to a stable result
/// Then it converges and a second run changes nothing.
#[test]
fn reorder_and_spacing_fixes_converge() {
    // Two `defineSlots()` (a compile error): the moves would undo each other.
    given(
        "macro order",
        "define-macros-order",
        json!([]),
        "<script setup>\nconst a = 1\ndefineSlots()\ndefineProps()\ndefineSlots()\n</script>",
    )
    .fix_suggestions()
    .fix_if_any("converges", |_| true);
    // A `// @vue/component` object inside `components` is checked once, as a component.
    given(
        "component padding",
        "padding-lines-in-component-definition",
        json!([{ "betweenOptions": "always", "withinOption": "never" }]),
        "<script>\nexport default {\n  components: {\n    // @vue/component\n    Foo: {\n      emits: ['foo'],\n      setup() {}\n    }\n  },\n  emits: ['bar'],\n}\n</script>",
    )
    .fixes_so("converges", |_| true);
    // `v-bind()` in `<style>`: a broken expression is left alone, a string gets its spaces.
    given(
        "style v-bind spacing",
        "space-in-parens",
        json!(["always"]),
        "<template></template>\n<style>\na { color: v-bind(color.); b: v-bind('x y'); }\n</style>",
    )
    .fixes_so("formats only the valid v-bind", |o| {
        o.contains("v-bind(color.)") && o.contains("v-bind( 'x y' )")
    });
}
