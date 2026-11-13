//! Stories: disable comments in templates and unused-directive reports. The line / next-line /
//! block semantics over random files are the model in `tests/model_directives.rs`.

use crate::common::*;

/// Given disable comments in a template
/// When the CLI lints the file
/// Then they silence the listed rules (lists split on whitespace, `--` starts a description), and
/// `comment-directive` reports the directives and rule names that silenced nothing.
#[test]
fn template_directives_and_unused_directive_reports() {
    let tpl = "<template>
  <!-- eslint-disable-next-line vue/mustache-interpolation-spacing -->
  <div>{{a}}</div>
  <div>{{b}}</div>
  <div>{{c}}</div><!-- eslint-disable-line vue/mustache-interpolation-spacing -->
</template>
";
    // Each `{{x}}` reports twice (after `{{` and before `}}`).
    given("template directives", "mustache-interpolation-spacing", json!([]), tpl)
        .reports(&["4:11", "4:8"])
        // Rule lists split on whitespace in the template, `--` starts a description.
        .code("<template>\n  <!-- eslint-disable-next-line vue/a vue/mustache-interpolation-spacing -- why -->\n  <div>{{a}}</div>\n  <!-- eslint-disabled -->\n  <div>{{b}}</div>\n  <!-- oxlint-disable -->\n  <div>{{c}}</div>\n</template>\n")
        .reports(&["5:11", "5:8"]);
    // `comment-directive` reports directives that silenced nothing, and only the rules among them that
    // silenced nothing.
    given(
        "unused directives",
        "comment-directive",
        json!([{ "reportUnusedDisableDirectives": true }]),
        "<template>\n<!-- eslint-disable -->\n<div id id=\"a\"></div>\n</template>",
    )
    .also("no-duplicate-attributes", json!([]))
    .quiet()
    .code("<template>\n<!-- eslint-disable -->\n<div id=\"a\"></div>\n</template>")
    .reports(&["2:1"])
    .code("<template>\n<!-- eslint-disable vue/no-duplicate-attributes, vue/other -->\n<div id id></div>\n</template>")
    .reports(&["2:50"])
    .code("<template>\n<div id id></div><!-- eslint-disable-line vue/no-duplicate-attributes -->\n</template>")
    .quiet();
}

/// Given script and template directives with descriptions after a tab or on the next line, a rule
/// name glued to `--x`, a multi-line `-next-line` comment, and JS comments inside template
/// expressions
/// When three rules run
/// Then `\s-{2,}\s` starts a description (`--x` is part of the name, so that directive names an
/// unknown rule), a multi-line `-next-line` comment is ignored, and JS comments in template
/// expressions are directives.
#[test]
fn directive_descriptions_and_comment_forms() {
    given(
        "directive forms",
        "no-bare-strings-in-template",
        json!([]),
        "<template>
  <div>
    <!-- eslint-disable-next-line vue/no-bare-strings-in-template vue/foo -->
    <p>a</p>
    <!-- eslint-disable-next-line vue/no-bare-strings-in-template
         -- multi-line -->
    <p>b</p>
    <p>{{ a == b /* eslint-disable-line vue/eqeqeq */ }}</p>
    <p :x=\"c == d // eslint-disable-line vue/eqeqeq\n\"></p>
    <p>{{ e == f }}</p>
  </div>
</template>
<script>
export default {
  props: {
    /* eslint-disable-line vue/no-boolean-default
    */ a: { type: Boolean, default: true },
    b: { type: Boolean, default: true }, // eslint-disable-line vue/no-boolean-default\t-- tab
    c: { type: Boolean, default: true }, // eslint-disable-line vue/no-boolean-default --x
  }
}
</script>
",
    )
    .also("eqeqeq", json!([]))
    .also("no-boolean-default", json!([]))
    .reports(&["11:13", "18:37", "20:34", "7:8"]);
}
