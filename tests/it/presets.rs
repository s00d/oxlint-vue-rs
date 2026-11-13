//! Stories: the shipped presets (`npm/configs/*.json`) as a user enables them.

use crate::common::*;

use std::path::Path;

fn preset(name: &str) -> Value {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("npm/configs");
    serde_json::from_str(&std::fs::read_to_string(root.join(format!("{name}.json"))).unwrap())
        .unwrap()
}

/// Given a project that extends a Vue 2 preset
/// When a file uses Vue 2-only syntax upstream still checks there (`v-model` argument, deprecated
/// `.sync` misuse)
/// Then those deprecated rules report, as eslint-plugin-vue's vue2 presets do; and the Vue 3
/// recommended presets enable `v-on-event-hyphenation` with autofix.
#[test]
fn vue2_presets_keep_the_deprecated_rules_upstream_enables() {
    for p in [
        "vue2-essential",
        "vue2-strongly-recommended",
        "vue2-recommended",
    ] {
        let v = preset(p);
        for r in [
            "no-v-for-template-key",
            "no-v-model-argument",
            "valid-model-definition",
            "valid-v-bind-sync",
        ] {
            assert_eq!(v["rules"][format!("vue-rs/{r}")], "error", "{p} {r}");
        }
    }
    let proj = Project::new("vue2-preset");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("npm/configs/vue2-essential.json");
    proj.file(
        ".oxlintrc.json",
        &json!({ "extends": [path.to_str().unwrap()] }).to_string(),
    )
    .file(
        "a.vue",
        "<template><MyComp v-model:foo=\"bar\" /></template>\n",
    );
    let r = proj.run("", &["-f", "unix"]);
    assert!(
        r.unix()
            .iter()
            .any(|l| l.ends_with("vue-rs/no-v-model-argument")),
        "{r:?}"
    );
    for p in ["strongly-recommended", "recommended"] {
        assert_eq!(
            preset(p)["rules"]["vue-rs/v-on-event-hyphenation"],
            json!(["warn", "always", {"autofix": true}]),
            "{p}"
        );
    }
}

/// Given any preset
/// When oxlint loads it
/// Then it is the whole upstream config: the `vue` plugin and every rule oxlint implements natively
/// (`tests/rules-inventory.json`) are listed next to ours.
#[test]
fn presets_include_native_rules() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let inv: Value = serde_json::from_str(
        &std::fs::read_to_string(root.join("tests/rules-inventory.json")).unwrap(),
    )
    .unwrap();
    for p in [
        "essential",
        "recommended",
        "vue2-strongly-recommended",
        "settings/recommended",
    ] {
        let v = preset(p);
        assert_eq!(v["plugins"], json!(["vue"]), "{p}");
        for n in inv["native"].as_array().unwrap() {
            assert!(
                v["rules"]
                    .get(format!("vue/{}", n.as_str().unwrap()))
                    .is_some(),
                "{p} {n}"
            );
        }
    }
}
