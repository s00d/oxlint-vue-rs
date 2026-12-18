#!/bin/sh
# `npm test` in Docker under xvfb: no VS Code window on the host. Arguments go to vscode-test (e.g.
# `--label oxc`). Linux-only state lives in named volumes (node_modules, fixture node_modules, the VS Code
# download, cargo's registry and target), never over the host's. The run's log is its output.
set -eu
cd "$(dirname "$0")/../.."
repo=$(cd ../.. && pwd)
image=oxlint-vue-rs-vscode-test
docker build -q -t "$image" test/docker >/dev/null
w=/repo/editors/vscode
exec docker run --rm --init \
  -v "$repo:/repo" \
  -v oxlint-vue-rs-vscode-node-modules:$w/node_modules \
  -v oxlint-vue-rs-vscode-fixture-node-modules:$w/test/fixture-ox/node_modules \
  -v oxlint-vue-rs-vscode-download:$w/.vscode-test \
  -v oxlint-vue-rs-cargo-registry:/usr/local/cargo/registry \
  -v oxlint-vue-rs-cargo-target:/cargo-target \
  -w "$w" -e CARGO_TARGET_DIR=/cargo-target -e OXLINT_VUE_RS_BIN=/cargo-target/debug/oxlint-vue-rs \
  "$image" sh -c '(cd /repo && cargo build -q) && npm ci --no-audit --no-fund >/dev/null && xvfb-run -a npm test -- "$@"' sh "$@"
