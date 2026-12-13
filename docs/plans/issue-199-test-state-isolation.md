# Issue #199: keep `cargo test` out of the user's state directory

Tracker: https://github.com/takurot/Konnect-xai/issues/199

## Premise as found on this fork (e96ce00)

- `StateDir::resolve` (`crates/konnect-sexp/src/state.rs`) uses an absolute,
  non-empty `KONNECT_STATE_DIR`, otherwise `dirs::data_local_dir()/konnect`.
- The cooperative document lock (`document_lock_path_in`,
  `crates/konnect-sexp/src/writer.rs`) creates one `locks/<sha256>.lock` per
  written path and never deletes it. Tests write into fresh temporary
  directories, so every run adds new lock files.
- The same root also holds `config.json`, `templates`, `jlcpcb.db`, the run
  registry and observability data.
- CI (`Reliability contract`, `Test`, `Doctests`) and `flake.nix` `preCheck`
  set `KONNECT_STATE_DIR` explicitly. The local gate commands in CLAUDE.md,
  AGENTS.md and `docs/TESTING_AND_RELEASE.md` do not, so they write into the
  developer's real data directory.

## Decision

1. `.cargo/config.toml` gets
   `[env] KONNECT_STATE_DIR = { value = "target/konnect-test-state", relative = true }`.
   - `relative = true` resolves against the directory holding `.cargo/`, the
     workspace root, so the value is absolute as `StateDir::resolve` requires.
     It does not follow `CARGO_TARGET_DIR`; each checkout or worktree gets its
     own `<checkout>/target/konnect-test-state`, which `.gitignore` already
     covers.
   - No `force`: a `KONNECT_STATE_DIR` already in the environment (CI, Nix,
     a developer) wins.
   - Child `konnect` processes spawned by tests inherit it.
2. `cargo run` decision. Cargo's `[env]` cannot be scoped to `cargo test`, so
   `cargo run` gets the same default. We keep that. A development build should
   not read or rewrite the installed Konnect's `config.json`, `jlcpcb.db` or
   run registry. The cost: a `cargo run` server does not see the user's real
   preferences or the native bridge registrations the KiCad plugin writes
   under the real root (`KONNECT_BRIDGE_DIR` overrides that alone), and its
   cooperative locks do not exclude an installed Konnect
   writing the same file at the same moment (the revision check in
   `write_atomic_if_unchanged` still refuses a change made since the read).
   To use real state, export `KONNECT_STATE_DIR` or run the built binary
   directly. This is documented in DEV.md.
3. Regression check: `.github/scripts/check-test-state-isolation.sh` runs
   `cargo test --workspace --locked --lib --tests` and `--doc` with
   `KONNECT_STATE_DIR` removed and `HOME` / `XDG_DATA_HOME` pointing at an
   empty temporary directory. It fails when anything named `konnect` or
   `.konnect` appears under that home, and also when no lock file appeared
   under `target/konnect-test-state/locks` (so a run that never reached the
   lock path cannot pass). It deletes `<checkout>/target/konnect-test-state`
   first, so leftover lock files from earlier runs or a restored cache cannot
   satisfy that check, and it pins `CARGO_HOME` / `RUSTUP_HOME` to their
   values before `HOME` moves, so the toolchain and registry stay put. CI runs
   it as a separate step on `ubuntu-latest` only, which adds roughly one more
   test run (about two minutes) to that lane. The existing steps keep their
   explicit `KONNECT_STATE_DIR`, so all lanes keep proving the explicit
   override.
   Known gaps, documented rather than fixed: an empty but set
   `KONNECT_STATE_DIR` blocks the Cargo default and `StateDir::resolve`
   treats it as unset, and Cargo running outside the checkout
   (`--manifest-path`) does not read `.cargo/config.toml`.
4. Docs: CLAUDE.md and AGENTS.md (identical), `docs/TESTING_AND_RELEASE.md`
   and DEV.md say where tests keep state, how to clear lock files already
   left in the real data directory, and what `cargo run` uses.

## Rejected alternatives

- Adding the variable to the documented gate commands only: a bare
  `cargo test` would still pollute.
- A `#[cfg(test)]` branch in `StateDir::resolve`: applies only to
  `konnect-sexp`'s own unit tests, not to `konnect-core`, `konnect` or spawned
  child processes.
- A Rust test asserting the resolved root is not the platform data directory:
  CI sets `KONNECT_STATE_DIR` explicitly, so the test would pass in CI even
  with the `[env]` entry removed.

## Out of scope

Production lock files are still never deleted (one per edited path). Safe
removal needs an inode recheck after locking; that is a separate issue.

## Acceptance

- With `KONNECT_STATE_DIR` unset and `HOME` / `XDG_DATA_HOME` redirected to an
  empty directory, the workspace `--lib --tests` and `--doc` runs create no
  `konnect` directory under that home, and create lock files under
  `target/konnect-test-state/locks`.
- An explicit `KONNECT_STATE_DIR` receives the lock files instead.
- Removing the `[env]` entry makes the check script fail.
