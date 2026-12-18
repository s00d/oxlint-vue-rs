//! Stories: config files the CLI reads — plugin aliases, `extends`, misnamed keys, rules in
//! `settings`, JS configs it cannot read. Severities, JSONC syntax, overrides, ignores and nested
//! configs are the model in `tests/model_project.rs`.

use crate::common::*;

const VFOR: &str = "<template>\n  <div v-for=\"x in y\"></div>\n</template>\n";

/// Given the plugin registered under an alias (`jsPlugins: [{ name: "vx", specifier: … }]`)
/// When rules and disable comments use that alias
/// Then `vx/…` rules run, a directive naming `vx/…` silences them (one naming `vue-rs/…` does not),
/// and rules of other plugins or of oxlint's own `vue/` set are not ours.
#[test]
fn plugin_alias_is_the_rule_prefix() {
    let p = Project::new("alias");
    p.file(
        ".oxlintrc.json",
        r#"{ "jsPlugins": [{ "name": "vx", "specifier": "oxlint-vue-rs" }, { "name": "other", "specifier": "eslint-plugin-foo" }, "some-plugin"],
             "rules": { "vx/require-v-for-key": "error", "other/no-bare-strings-in-template": "error", "vue/no-dupe-keys": 2 } }"#,
    )
    .file("a.vue", "<template>\n  <div v-for=\"x in y\" />\n  <p>hi</p>\n</template>\n")
    .file(
        "b.vue",
        "<template>\n  <!-- eslint-disable-next-line vx/require-v-for-key -->\n  <div v-for=\"x in y\"></div>\n</template>\n",
    )
    // Under an alias the default `vue-rs/` prefix names nothing of ours: this directive is inert.
    .file(
        "c.vue",
        "<template>\n  <!-- eslint-disable-next-line vue-rs/require-v-for-key -->\n  <div v-for=\"x in y\" />\n</template>\n",
    );
    let r = p.run("", &["-f", "unix"]);
    assert_eq!(
        r.unix(),
        [
            "a.vue:2:3 vx/require-v-for-key",
            "c.vue:3:3 vx/require-v-for-key"
        ],
        "{r:?}"
    );
    // A path specifier is ours too; a bare string specifier keeps the default prefix.
    p.file(
        ".oxlintrc.json",
        r#"{ "jsPlugins": [{ "name": "x", "specifier": "./node_modules/oxlint-vue-rs/index.js" }], "rules": { "x/require-v-for-key": "error" } }"#,
    );
    assert_eq!(
        p.run("", &["-f", "unix", "a.vue"]).unix(),
        ["a.vue:2:3 x/require-v-for-key"]
    );
    p.file(
        ".oxlintrc.json",
        r#"{ "jsPlugins": ["oxlint-vue-rs"], "rules": { "vue-rs/require-v-for-key": "error" } }"#,
    );
    assert_eq!(
        p.run("", &["-f", "unix", "a.vue"]).unix(),
        ["a.vue:2:3 vue-rs/require-v-for-key"]
    );
}

/// Given a config that `extends` another
/// When both set the same rule, and `settings["vue-rs"].rules` in each
/// Then the extending config wins per rule, settings merge, a chain up to 17 configs deep works, and
/// a deeper chain, an `extends` loop or a missing file is a config error (exit 2).
#[test]
fn extends_chain() {
    let p = Project::new("extends");
    p.file(
        "base.json",
        r#"{ "rules": { "vue-rs/require-v-for-key": "warn" }, "settings": { "vue-rs": { "rules": { "html-self-closing": "error" } } } }"#,
    )
    .file(
        ".oxlintrc.json",
        r#"{ "extends": ["./base.json"], "rules": { "vue-rs/require-v-for-key": "error" }, "settings": { "other": 1 } }"#,
    )
    .file("a.vue", VFOR);
    let r = p.run("", &["-f", "unix"]);
    assert_eq!(
        r.reports()
            .iter()
            .map(|x| (x.rule.as_str(), x.error))
            .collect::<Vec<_>>(),
        [
            ("vue-rs/require-v-for-key", true),
            ("vue-rs/html-self-closing", true)
        ],
        "{r:?}"
    );
    p.file(".oxlintrc.json", r#"{ "extends": ["./.oxlintrc.json"] }"#);
    assert_eq!(p.run("", &[]).code, 2);
    p.file(".oxlintrc.json", r#"{ "extends": ["./missing.json"] }"#);
    let r = p.run("", &[]);
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.err.contains("missing.json"), "{r:?}");
    // A chain 17 configs deep is fine; one more level is too deep.
    let chain = |levels: usize| {
        for i in 0..levels {
            let name = if i == 0 {
                ".oxlintrc.json".to_string()
            } else {
                format!("l{i}.json")
            };
            let text = if i + 1 < levels {
                format!(r#"{{ "extends": ["./l{}.json"] }}"#, i + 1)
            } else {
                r#"{ "rules": { "vue-rs/require-v-for-key": "error" } }"#.to_string()
            };
            p.file(&name, &text);
        }
        p.run("", &["-f", "unix", "a.vue"])
    };
    let r = chain(17);
    assert_eq!(r.unix(), ["a.vue:2:3 vue-rs/require-v-for-key"], "{r:?}");
    assert_eq!(chain(18).code, 2);
}

/// Given rules keyed `vue/<our rule>`, unknown names under our alias, and rules in
/// `settings["vue-rs"].rules` (setup without the JS plugin)
/// When the CLI loads the config
/// Then misnamed keys (in `rules` and in `overrides`) are warned about with the alias to use,
/// unknown names are warned about with the user's prefix, oxlint's native `vue/` rules are not
/// mentioned, and settings rules run in every spelling.
#[test]
fn misnamed_unknown_and_settings_rules() {
    let p = Project::new("misnamed");
    p.file(
        ".oxlintrc.json",
        r#"{ "jsPlugins": [{ "name": "vx", "specifier": "oxlint-vue-rs" }],
             "rules": { "vue/html-indent": "warn", "vue/no-dupe-keys": "error", "vx/not-a-rule": "error" },
             "overrides": [{ "files": ["*.vue"], "rules": { "vue/html-quotes": "off" } }],
             "settings": { "vue-rs": { "rules": {
                 "require-v-for-key": "warn",
                 "vue-rs/no-bare-strings-in-template": ["error", { "allowlist": [] }],
                 "vx/html-self-closing": 1 } } } }"#,
    )
    .file("a.vue", "<template>\n  <div v-for=\"x in y\"></div>\n  <p>hi</p>\n</template>\n");
    let r = p.run("", &["-f", "unix"]);
    assert_eq!(r.code, 1, "{r:?}");
    assert!(r.err.contains("\"vx/html-indent\""), "{r:?}");
    assert!(r.err.contains("\"vx/html-quotes\""), "{r:?}");
    assert!(!r.err.contains("no-dupe-keys"), "{r:?}");
    assert!(r.err.contains("vx/not-a-rule"), "{r:?}");
    let rules: Vec<String> = r.reports().into_iter().map(|x| x.rule).collect();
    assert_eq!(
        rules,
        [
            "vx/require-v-for-key",
            "vx/html-self-closing",
            "vx/no-bare-strings-in-template"
        ],
        "{r:?}"
    );
}

/// Given an `oxlint.config.ts` (which we cannot read) and no JSON config
/// When the CLI runs
/// Then it warns and fails (exit 2) unless the command line enables a rule of ours; adding a
/// `.oxlintrc.json` makes it a clean run.
#[test]
fn js_config_without_json_config() {
    let p = Project::new("jscfg");
    p.file("oxlint.config.ts", "export default {}\n")
        .file("src/a.vue", VFOR);
    let r = p.run("", &["src"]);
    assert_eq!(r.code, 2, "{r:?}");
    assert!(r.err.contains("oxlint.config.ts"), "{r:?}");
    assert_eq!(p.run("", &["-D", "require-v-for-key", "src"]).code, 1);
    p.file(".oxlintrc.json", "{}");
    let r = p.run("", &["src"]);
    assert_eq!((r.code, r.err.as_str()), (0, ""), "{r:?}");
}

/// Given a config file cut off or broken where a JSONC reader can slip: inside a string after a
/// backslash, inside a block comment, after a comma, in a multi-byte character, a stray `/`
/// When the CLI loads it
/// Then each is a config error (exit 2), never a crash; only a block comment left open at the very
/// end is accepted (the comment simply runs to the end of the file).
#[test]
fn broken_config_files_are_errors() {
    let p = Project::new("broken-config");
    p.file("a.vue", "<template><p>hi</p></template>\n");
    for text in [
        "{ \"rules\": { \"a\\",
        "{ \"rules\": {} } /",
        "{ \"rules\": {} }, // tail",
        "{ \"rules\": {} }, /* tail",
        "{ \"rules\": {} }, /* tail *",
        "{ \"rules\": {} /x }",
        "{ \"rules\": { \"vue-rs/html-indent\": \"error\",",
        "{ \"rules\": {}, \"x\": \"é",
        "{ \"rules\": {}, \"x\": \"\\é\" }",
    ] {
        p.file(".oxlintrc.json", text);
        let r = p.run("", &["-f", "unix"]);
        assert_eq!(r.code, 2, "{text:?}\n{r:?}");
        assert!(!r.err.contains("panicked"), "{text:?}\n{r:?}");
    }
    p.file(
        ".oxlintrc.json",
        "{ \"rules\": { \"vue-rs/no-bare-strings-in-template\": \"error\" } } /* open",
    );
    let r = p.run("", &["-f", "unix"]);
    assert_eq!(
        r.unix(),
        ["a.vue:1:14 vue-rs/no-bare-strings-in-template"],
        "{r:?}"
    );
}

/// Given a nested config (found only while collecting files) with a misnamed key, and a root
/// config with another
/// When the CLI lints
/// Then each warning is printed once, the root config's first (it is read first); `--print-config`
/// prints the root config's warning too.
#[test]
fn nested_config_warnings_are_printed_once() {
    let p = Project::new("nested-warnings");
    p.file(
        ".oxlintrc.json",
        r#"{"rules": {"vue/html-indent": "warn"}}"#,
    )
    .file(
        "sub/.oxlintrc.json",
        r#"{"rules": {"vue/html-quotes": "warn"}}"#,
    )
    .file("sub/a.vue", "<template><div></div></template>\n");
    let r = p.run("", &["--no-oxlint", "sub/a.vue"]);
    let at = |w: &str| {
        assert_eq!(r.err.matches(w).count(), 1, "{w} {r:?}");
        r.err.find(w).unwrap()
    };
    assert!(
        at("\"vue-rs/html-indent\"") < at("\"vue-rs/html-quotes\""),
        "{r:?}"
    );
    let r = p.run("", &["--print-config"]);
    assert!(r.err.contains("\"vue-rs/html-indent\""), "{r:?}");
}
