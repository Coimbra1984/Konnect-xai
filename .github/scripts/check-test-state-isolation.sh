#!/usr/bin/env bash
# Issue #199: a plain `cargo test` with no KONNECT_STATE_DIR must keep Konnect
# state (lock files above all) out of the user's data directory. Runs the
# workspace tests under an empty HOME and fails if Konnect state lands there.
set -euo pipefail

cd "$(dirname "$0")/../.."
state="$PWD/target/konnect-test-state"
home="$(mktemp -d)"
trap 'rm -rf "$home"' EXIT
rm -rf "$state"

run_tests() {
  env -u KONNECT_STATE_DIR \
    HOME="$home" \
    XDG_DATA_HOME="$home/.local/share" \
    CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" \
    RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" \
    cargo test --workspace --locked "$@"
}

run_tests --lib --tests
run_tests --doc

leaked="$(find "$home" \( -name konnect -o -name .konnect \) -print)"
if [ -n "$leaked" ]; then
  echo "error: tests wrote Konnect state into the user data directory:" >&2
  echo "$leaked" >&2
  exit 1
fi

locks=0
if [ -d "$state/locks" ]; then
  locks="$(find "$state/locks" -name '*.lock' | wc -l | tr -d ' ')"
fi
if [ "$locks" -eq 0 ]; then
  echo "error: no lock files under $state/locks; the tests never used the isolated state directory" >&2
  exit 1
fi
echo "ok: $locks lock files stayed in $state/locks"
