//! The only integration-test binary: one link of the crate (and oxc) instead of one per file.
//! Modules are the test files; see tests/README.md.

#[path = "../fixcheck/mod.rs"]
pub mod fixcheck;

mod common;

mod cli;
mod component_analysis;
mod config;
mod directives;
mod eslint_parity;
mod fix_corpus;
mod fix_safety;
mod lsp;
mod model_directives;
mod model_lsp_text;
mod model_project;
mod oxlint;
mod parser_fixtures;
mod presets;
mod robustness;
mod upstream;
