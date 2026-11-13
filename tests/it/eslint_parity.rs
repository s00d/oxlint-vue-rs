//! Stories: report positions and syntax as ESLint + eslint-plugin-vue 10.12.1 give them for the same
//! input, except deliberate differences (docs/compatibility.md §5) that follow Vue's compiler.

use crate::common::*;

/// Given templates with HTML parse errors
/// When `no-parsing-error` runs
/// Then only the error codes eslint-plugin-vue reports appear, with ESLint positions.
#[test]
fn parsing_errors_only_upstream_codes() {
    given(
        "parsing errors",
        "no-parsing-error",
        json!([]),
        "<template><div>{{ </div></template>",
    )
    .quiet()
    .code("<template><div>{{ a }</div></template>")
    .quiet()
    .code("<template><div></span></div></template>")
    .reports(&["1:16"])
    .code("<template><div/></template>")
    .quiet()
    .rule(
        "no-parsing-error",
        json!([{ "non-void-html-element-start-tag-with-trailing-solidus": true }]),
    )
    .reports(&["1:11"]);
}

/// Given files with U+2028, lone CR and CRLF line terminators
/// When position-sensitive rules report
/// Then lines are counted like ESLint (`getLocFromIndex` breaks on CR and U+2028/9, parser locations
/// only on `\n`).
#[test]
fn line_terminators_follow_eslint() {
    let ls = "<template>\n  <div title=\"a\u{2028}b\">\n    <!--a\u{2028}b-->\n  </div>\n</template>\na\u{2028}b stray\n";
    given("U+2028", "html-comment-content-spacing", json!([]), ls)
        .reports(&["4:9", "5:2"])
        .rule("no-irregular-whitespace", json!([]))
        .reports(&["2:16", "4:10"])
        .rule("no-content-outside-block", json!([]))
        .reports(&["8:1"])
        .rule("block-tag-newline", json!([]))
        .code("<template>a\u{2028}b<div/>a\u{2028}b</template>\n<script>a\u{2028}b\nconst a = 1\na\u{2028}b</script>")
        .reports(&["1:11", "1:23", "2:9", "4:4"])
        // max-len walks ESLint `sourceCode.lines` (CR-only lines are separate lines) but takes block
        // line ranges from parser locations, so here only ESLint line 1 is "in the template".
        .rule("max-len", json!([{ "code": 40, "template": 40 }]))
        .code("<template>\r  <div title=\"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"></div>\r</template>\n")
        .quiet()
        // A `//` comment right before `</script>` is not trailing (ESLint: 2:31).
        .code("<script>\nexport default {} // inline comment xxxxxxxx</script>\n")
        .rule("max-len", json!([{ "code": 30, "ignoreTrailingComments": true }]))
        .reports(&["2:31"])
        .rule("max-len", json!([{ "code": 30, "ignoreComments": true }]))
        .reports(&["2:31"])
        // CRLF is one line break for `skipBlankLines` (SourceCode.splitLines).
        .rule(
            "max-lines-per-block",
            json!([{ "template": 1, "skipBlankLines": true }]),
        )
        .code("<template>\r\n  <div/>\r\n  <div/>\r\n</template>\r\n")
        .reports(&["1:1"]);
}

/// Given template syntax where Vue's compiler and vue-eslint-parser disagree
/// When rules read it
/// Then it is understood as Vue compiles it: a TS union is not a filter, a bare `#` / `:` / `@` is a
/// directive (checked with @vue/compiler-dom 3.5).
#[test]
fn template_syntax_vue_compiles_differently() {
    // A TS union inside a template cast is not a Vue 2 filter (vue-eslint-parser splits it; we don't).
    given(
        "filters",
        "no-deprecated-filter",
        json!([]),
        "<script setup lang=\"ts\">\nconst attrs = useAttrs()\n</script>\n<template>\n  <input :style=\"attrs.style as string | undefined\">\n  <i :a=\"x satisfies A | B\" :b=\"f<A | B>(y)\" />\n  <p>{{ msg | upper }}</p>\n</template>\n",
    )
    .reports(&["7:9"])
    // Plain JS: `|` is still a filter, `||` is not.
    .code("<template>\n  <p>{{ msg | upper }}</p>\n  <p>{{ a || b }}</p>\n</template>\n")
    .reports(&["2:9"]);
    // Vue compiles a bare `#` / `:` / `@` as `v-slot` / `v-bind` / `v-on` without an argument (checked
    // with @vue/compiler-dom 3.5); vue-eslint-parser keeps them as plain attributes.
    given(
        "bare shorthand",
        "no-undef-properties",
        json!([]),
        "<template>\n  <Popover #=\"{ open, close }\">\n    <div :class=\"{ a: open }\" :=\"attrs\" @=\"handlers\" />\n  </Popover>\n</template>\n<script>\nexport default { props: ['attrs', 'handlers'] }\n</script>\n",
    )
    // `open` is the slot's scope variable, not an undefined component property.
    .quiet()
    // `close` is declared by the slot scope and never used.
    .rule("no-unused-vars", json!([]))
    .reports(&["2:23"])
    // `attrs` / `handlers` are used by `:=` / `@=`.
    .rule("no-unused-properties", json!([{ "groups": ["props"] }]))
    .quiet();
}

/// Given `no-restricted-syntax` selectors over template and script nodes
/// When the file is linted
/// Then they match like esquery on ESTree (attributes, optional chains, literal values, regex and
/// type() matchers).
#[test]
fn esquery_selectors_match_estree() {
    let t = "<template>\n  <div :a=\"foo(1)\" :b=\"{ x: 1, y, m() {} }\" :c=\"a.b?.c\" :d=\"f?.(2)\" :e=\"a?.[0]\" />\n</template>\n<script>\nfoo(2)\n</script>";
    let sel =
        |f: Sfc, s: &str, want: &[&str]| f.rule("no-restricted-syntax", json!([s])).reports(want);
    let f = given("esquery", "no-restricted-syntax", json!(["Program"]), t);
    let f = [
        ("Program", &["1:1"][..]),
        ("Program:exit", &["1:1"]),
        ("VDocumentFragment > VElement", &["1:1", "4:1"]),
        ("Property[shorthand=true]", &["2:32"]),
        ("Property[method=false]", &["2:26", "2:32"]),
        ("MemberExpression[optional=true]", &["2:49", "2:73"]),
        ("CallExpression[optional=true]", &["2:61"]),
        ("CallExpression[arguments.0.value=1]", &["2:12"]),
        ("Identifier[name.0=f]", &["2:12", "2:61"]),
        (
            ":first-child",
            &["1:1", "1:11", "2:16", "2:26", "2:65", "2:8", "4:9"],
        ),
    ]
    .iter()
    .fold(f, |f, (s, w)| sel(f, s, w));
    let f = f.code("<template><p :a=\"a /* c */ + b\" @click=\"a = /* x */ b\" :c=\"- /* c */ a\" :d=\"x++\" /></template>");
    let f = [
        ("BinaryExpression[operator=\"+\"]", &["1:18"][..]),
        ("AssignmentExpression[operator=\"=\"]", &["1:41"]),
        ("UnaryExpression[operator=\"-\"]", &["1:60"]),
        ("UpdateExpression[prefix=false]", &["1:77"]),
    ]
    .iter()
    .fold(f, |f, (s, w)| sel(f, s, w));
    let f = f.code("<template><p :a=\"true\" :b=\"null\" :c=\"/re/gi\" :d=\"1n\" :e=\"'s'\" :f=\"0x1Fn\" :g=\"2\" :h=\"'10'\" :i=\"false\" :j=\"''\" :k=\"1_000\" /></template>");
    [
        ("Literal[regex.flags=gi]", &["1:38"][..]),
        ("Literal[bigint=\"31\"]", &["1:67"]),
        (
            "Literal[value>0]",
            &["1:114", "1:18", "1:50", "1:67", "1:78", "1:85"],
        ),
        (
            "Literal[value<=1]",
            &["1:106", "1:18", "1:28", "1:50", "1:95"],
        ),
        ("Literal[value=/^\\d+$/]", &["1:85"]),
        (
            "Literal[value!=/^\\d+$/]",
            &["1:106", "1:18", "1:28", "1:38", "1:58", "1:95"],
        ),
        ("Literal[value=type(bigint)]", &["1:50", "1:67"]),
        (
            "Literal[value>\"1\"]",
            &["1:114", "1:58", "1:67", "1:78", "1:85"],
        ),
        ("Literal[value=1.0]", &["1:50"]),
        ("Literal[value=\"1.0\"]", &[]),
    ]
    .iter()
    .fold(f, |f, (s, w)| sel(f, s, w));
}

/// Given `ignores` selectors on `html-indent` / `script-indent`
/// When the file is linted
/// Then the selected nodes are skipped exactly as with esquery.
#[test]
fn indent_ignores_take_esquery_selectors() {
    let hi = |f: Sfc, sel: &str, want: &[&str]| {
        f.rule("html-indent", json!([2, { "ignores": [sel] }]))
            .reports(want)
    };
    let f = given(
        "html-indent ignores",
        "html-indent",
        json!([2]),
        "<template>\n<div>\n<span>\n  y\n</span>\n  <b>\nx</b>\n</div>\n</template>",
    );
    let f = hi(f, "VElement[name=span]", &["2:1", "6:1", "7:1", "8:1"]);
    let f = hi(f, "VElement[name=template] VElement", &[]);
    let f = hi(f, "VElement:not([name=span]) > VElement", &[]);
    let f = hi(
        f,
        "VElement:has(VText) ~ VElement, VElement[rawName=B]",
        &["2:1", "3:1", "4:1", "5:1", "8:1"],
    );
    let f = hi(
        f.code("<template>\n<div\n:a=\"1\"\n   :b=\"2\"\n/>\n</template>"),
        "VAttribute[directive=true][key.argument.name=b]",
        &["2:1", "3:1", "5:1"],
    );
    let si = |f: Sfc, sel: &[&str], want: &[&str]| {
        f.rule("script-indent", json!([2, { "ignores": sel }]))
            .reports(want)
    };
    let f = si(
        f.code("<script>\nconst q = gql(\n      \"a\",\n   \"b\"\n)\nfoo(\n      1\n)\n</script>"),
        &["CallExpression[callee.name=\"gql\"] *"],
        &["7:1"],
    );
    let f = si(
        f.code("<script>\nfoo(\n      1,\n   a?.b(\n  2)\n)\n</script>"),
        &[
            "CallExpression[optional=true] > *",
            "CallExpression[arguments.0.value=1] > Literal",
        ],
        &[],
    );
    si(
        f.code("<script>\nconst a = 1 +\n      2\nlet b = c ||\n         d\n</script>"),
        &[
            "BinaryExpression[operator=\"+\"] > *",
            "VariableDeclaration[kind=let] *",
        ],
        &[],
    );
}

/// Given an SFC with a lone CR or U+2028 inside the template
/// When the CLI reports positions
/// Then only `\n` breaks lines in an SFC (vue-eslint-parser); lone CR and U+2028 do not.
#[test]
fn sfc_lines_break_on_lf_only() {
    given(
        "SFC lines",
        "html-self-closing",
        json!([]),
        "<template>\r  <div title=\"x\"><div></div></div>\r</template>\n",
    )
    .reports(&["1:34"])
    .code("<template>\n  <p title=\"\u{2028}\"><div></div></p>\n</template>\n")
    .reports(&["2:21", "2:3"]);
}
