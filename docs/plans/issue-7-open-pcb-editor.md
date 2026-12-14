# Issue 7: Open the PCB Editor when KiCad runs without it

Fork issue: Coimbra1984/Konnect-xai#7. Branch `feat/open-pcb-editor`, based on `origin/main` @ e96ce00.

## Findings on KiCad 10.0.8, Windows 11 (13.12.2026)

The probe was a scratch `nng` client that sent raw `ApiRequest`s to `ipc://%TEMP%\kicad\api.sock`. It was run against KiCad started by the agent on a project copy.

| # | State | Request | Answer |
|---|---|---|---|
| 1 | Project manager only | `Ping` | `AS_OK` |
| 2 | Project manager only | `GetOpenDocuments` (PCB, schematic) | `AS_UNHANDLED` |
| 3 | Project manager only | `RunAction kicad.Control.editPCB` | `AS_UNHANDLED` |
| 4 | Project manager plus standalone `pcbnew.exe <board>` | `GetOpenDocuments` (PCB) on `api.sock` | `AS_UNHANDLED`, because the manager still owns `api.sock` |
| 5 | Same as 4 | dial `api-<pcbnew pid>.sock` | connection refused; no other KiCad pipe exists |
| 6 | Project manager plus Schematic Editor | `GetOpenDocuments` (schematic) | `AS_OK`, lists `sensor.kicad_sch` |
| 7 | Same as 6 | `GetOpenDocuments` (PCB) | `AS_UNHANDLED` |
| 8 | Same as 6 | `RunAction eeschema.EditorControl.showPcbNew` | `AS_UNHANDLED`, and no PCB Editor opened (polled for 10 s) |

Binary inspection (RTTI strings) agrees with these answers:
- `kicad.exe` registers only `API_HANDLER_COMMON`.
- `_eeschema.dll` registers `API_HANDLER_SCH` and `API_HANDLER_EDITOR`.
- `_pcbnew.dll` registers `API_HANDLER_PCB`, `API_HANDLER_EDITOR` and `API_HANDLER_COMMON`.

The action names `kicad.Control.editPCB` and `eeschema.EditorControl.showPcbNew` exist in the binaries, but no handler serves `RunAction` for them in these states.

Further observations:
- A second `kicad.exe` opens the last project even while another KiCad holds that project. It shows no "already running" prompt and rewrites `~<project>.kicad_pro.lck`. This happens even for `kicad.exe --help`.
- A standalone `pcbnew.exe <board>` opens a board of a project that the running manager holds, without any prompt. This gives two processes with the same project open, and Konnect cannot reach the second one.

**Conclusion:** KiCad 10.0.8 offers no IPC path that opens a board in the running instance. Starting another process is unsafe, and that process is unreachable anyway. Proposal path 3 of the issue applies: make the refusal actionable, and stop `launch_kicad_ui` from starting a second KiCad.

Follow-up test on the same day: a standalone `pcbnew.exe <board>` writes `~<board>.kicad_pcb.lck` next to the board, together with `~<project>.kicad_pro.lck`, and removes both when it closes cleanly. So the board lock is the evidence that remains when an editor holds the board but cannot be reached over IPC.

## Today's behaviour (main @ e96ce00)

In this state `find_open_board` fails with `ApiStatusError(AS_UNHANDLED)`. `with_bound_board_ipc_classified` (`tools/mod.rs`) is the only place that types the failure, as `BoardBinding::Unserved { absence: NoPcbEditor, message }`. `message` is the raw `KiCad IPC error: no handler available for request of type kiapi.common.commands.GetOpenDocuments (AS_UNHANDLED)`. Everything downstream embeds it:

- **`attempt_ipc_write` (group A).** 16 live board writers, plus `update_pcb_from_schematic` and `update_footprints_from_library`. Message: "KiCAD rejected the {what} over IPC: {raw}. The board file was not modified …".
- **`with_board_ipc_classified` (group C).** It flattens `Unserved` into `IpcFailure::Rejected(raw)`. About 13 call sites then word it themselves, several of them raw only:
  - `list_board_footprint_graphics`, `edit_board_footprint_graphic`, `delete_component`, `duplicate_component`;
  - `get_component_pads`, `score_placement`, `check_clearance`.
- **Direct `Unserved` users (group D).**
  - The `ipc!` macro in `pcb_routing.rs`: route_trace, route_pad_to_pad, add_via, modify_trace, route_differential_pair.
  - `get_board_stackup` and `set_placed_footprint_models`.
- **`read_board` with `board_source='live'`.** `not_live_enough` embeds the raw text.
- **Direct client users.** `save_project` returns "Tool error: KiCad IPC error: … (AS_UNHANDLED)", and `export_specctra_dsn` returns "Specctra export refused: {raw}".
- **`refuse_if_board_open_in_kicad` (group B).** It does not refuse here: `Unserved` returns `None`, and the file edit proceeds. That is right while only the project manager runs. When a standalone `pcbnew.exe` holds the board, the atomic writer refuses because of the board lock (`ensure_kicad_design_document_is_closed`, writer.rs), and the `.kicad_pro` writers refuse because of the project lock. Data is safe only when the project lock is present too. With only a board lock, `set_design_rules` and the other `.kicad_pro` writers write the project file today, even though an editor may hold the board. Where a refusal happens, it comes late, after the stale file was read, and with mixed kinds. Callers: `set_board_title_block`, `create_netclass`, `delete_netclass`, `assign_net_to_class`, `place_decoupling_caps`, `refine_placement_force_directed`, `set_design_rules`, `set_predefined_sizes`.
- **`launch_kicad_ui`.** It spawns `kicad` whenever `project` is given (or no `board`), without checking for a running instance. `is_kicad_running()` (tasklist / `ps`) exists in `verification.rs`, but only `check_kicad_ui` uses it.

## Design (revision 3, after reviews 1–3; no open findings)

Proposal path 3 of the issue. No tool opens anything, because no safe and reachable path exists in 10.0.8.

### D1. Typed, lock-aware "no PCB Editor" state

`BoardBinding::Unserved` and `LiveBoard::Unserved` carry three things instead of only the raw message:
- `absence`, which they carry today;
- `remedy`, a prose sentence built from the requested board path;
- `detail`, which is short and stable: `absence.reason_code()` plus the status name taken from `ApiStatusError.code_name`, never from KiCad's text.

`BoardEditorAbsence::from_error` becomes `pub(crate)`.

`remedy` for `NoPcbEditor` depends on `live_board::editor_lock(board)`. That is a stat call, made inside the blocking closure.

| Lock | Remedy (prose) |
|---|---|
| absent | "KiCad is running, but no PCB Editor is reachable at this IPC endpoint (GetOpenDocuments: AS_UNHANDLED). Open `<board>` in KiCad's PCB Editor (open its project in the project manager first if needed) and retry. Konnect cannot open it: KiCad's IPC API has no command for that." |
| present / unreadable | "KiCad's IPC endpoint has no PCB Editor, but `<lock>` shows that an editor outside this endpoint (for example a standalone pcbnew) may hold `<board>`. Close that editor, then open the board from the KiCad project manager and retry." |

For `OpenDocumentsUnimplemented` the remedy is "KiCad is running but " followed by `observed()`, which is a clause. It gives no manual step, because that status says nothing about editors.

### D1a. Callers use the remedy, not a prefix that contradicts it

The `Unserved` arms get their own wording; the remedy is the message, and each caller adds at most what it alone knows:

| Place | Unserved message |
|---|---|
| `attempt_ipc_write` (pcb_board.rs:314) | `NoPcbEditor`: `{remedy} The board file was not modified.` `OpenDocumentsUnimplemented` and `Rejected` keep today's "may hold this board open … could be silently overwritten" text, which is the true reason there. |
| `ipc!` in pcb_routing.rs:37 | `{remedy}` |
| `board_stackup.rs:116` | `{remedy} The stackup is read from the live board only; there is no file fallback.` |
| `placed_footprint_models.rs:139` | `{remedy}` |
| `not_live_enough` (board_source.rs) | `board_source='live' requires the exact board open in a reachable KiCad. {remedy} Or ask for board_source='saved'.` |

`with_board_ipc_classified` flattens `Unserved` into `IpcFailure::Rejected(remedy)`. Callers that print `{message}` raw then print the remedy:
- `list_board_footprint_graphics`, `edit_board_footprint_graphic`, `delete_component`, `duplicate_component`, `get_component_pads`, `score_placement`, `check_clearance`;
- `place_component_array` and `align_components`, with their prefix;
- `generate_manufacturing` / `midpoint_failure`, `apply_fanout`, `delete_trace`;
- `drc.rs` `target_failure`;
- the two `plan_specctra_ses_import` / `apply_specctra_ses` arms.

These prefixes say only "refused" or "error", so they do not contradict the remedy. `delete_trace` is the exception: it says "KiCAD must be running with the board loaded (IPC error: …)", and I reword it the same way as the `ipc!` macro.

**`EditorUnavailable.reason`** (`not_live_enough`, board_stackup, placed_footprint_models, drc `target_failure`) becomes `detail`, which is short and stable, for example `no_pcb_editor_at_endpoint (AS_UNHANDLED)`. The remedy goes only into the prose. This changes the content of the field, so it is recorded in API_MIGRATIONS. `drc.rs` moves `refill` (:89) and `run` (:155) to `with_bound_board_ipc_classified`; both closures already ignore the document. It then matches `Unserved` for `reason: detail`. `IpcFailure` in konnect-ipc stays unchanged.

### D2. Tools that call the client directly

- **`export_specctra_dsn`** (pcb_export.rs:912). The first call becomes `with_bound_board_ipc_classified`, which gives D1, `observe_live` and one GetOpenDocuments fewer. On `Unserved` the result is `editor_unavailable { editor: "pcb", reason: detail }` with message `Specctra export needs the live board. {remedy}`. The second `with_ipc` (945) runs only after a successful bind and stays.
- **`save_project`** (project.rs:417). It has no arguments and calls `ipc.save_board()` → `get_board_document`. The error is classified with `BoardEditorAbsence::from_error`. On `NoPcbEditor` the result is `editor_unavailable { editor: "pcb", reason: detail }`, with the message "KiCad is running, but no PCB Editor is reachable … Open the board in KiCad's PCB Editor and retry." It says "the board", with no path, because the tool has none. This is a kind change from `handler_error` and is recorded. Moving `save_board` off the async thread is a follow-up.
- **`open_project`** (project.rs:316–353). `open_boards_error` and `requested_check_error` are classified the same way. With `NoPcbEditor`, the headline says "KiCad is running, but no PCB Editor is reachable at this endpoint", with the remedy for the requested board, instead of "the requested board is not open". The two `*_error` fields then hold `detail`, and `requested_open` is `null`, not `false`, as `observe_launch` does for `unsupported`: a standalone pcbnew may hold the board.

### D3. Group B: early, uniform refusal when an editor lock exists

`refuse_if_board_open_in_kicad`, `LiveBoard::Unserved { observed_live, .. }`:
- **`observed_live` true** → ask `ctx.board_session.authorize_file_fallback(board_path)`. That is the clean-close release: the board was observed with its lock, and the lock is gone now.
  - true → `board_lock_refusal(board_path)`. This is the normal "close the board in KiCad and retry" path, and it must keep working. `board_lock_refusal` is kept there for the race in which the lock reappears between the two stat calls; a code comment says so.
  - false → `lost_board_refusal(board_path, "Konnect previously reached KiCad with this board open, and KiCad now {absence.observed()}.", false)`.
- **Otherwise** → `board_lock_refusal(board_path)`, the same as `NeverReached`.

This is a consistency and early-refusal change, not a fix for data loss: the writer and the project-lock checks already refuse later. What changes for callers:
- the refusal now comes before the stale file is read;
- the kind becomes `unsafe_file_fallback / kicad_lock_present` for the `.kicad_pro` tools. It was `conflict` when the project lock was present too; with only a board lock, the file used to be written. This is recorded in API_MIGRATIONS.

`read_board`'s `Unserved { observed_live: true }` arm (`board_source.rs:229-238`) asks `authorize_file_fallback` the same way, so reads and group-B writes no longer depend on which tool ran first after a clean close.

`Rejected` and `NotOpen` stay unchanged (upstream #577). The docstring of `the_file_only_guard_still_lets_an_unserved_endpoint_through` is updated.

### D4. `launch_kicad_ui` does not start a second KiCad

There is a check only in the branch that would spawn, bounded by the launch deadline:
- **Running process:** `is_kicad_running()`.
- **Endpoint answers:** a Ping on the configured endpoint answers `AS_OK`.

If either is true, nothing is spawned. The result is **not an error**:

```json
{"launched": false, "already_running": true, "ipc_ready": …, "requested_board": …, "requested_open": …, "note": "…"}
```

- After that, the existing `wait_ready` observation runs exactly as in board-only mode. So `launch_kicad_ui` stays an idempotent "make sure KiCad is up".
- With `board`, it observes that board.
- With `project`, the note says: "KiCad is already running; Konnect did not start a second instance, which would open the project again without a prompt. Open `<project>` in the running KiCad (and `<board>` in its PCB Editor), then call open_project with the board path to verify."
- The `~<project>.kicad_pro.lck` lock, if present, is named in the note.
- When `already_running` and `wait_ready` time out together, the `already_running` note wins and the result carries `timed_out: true`; the note-match keys on `already_running` before `child.is_some()`.

**Known limit:** on Windows, `tasklist` also lists other users' KiCad processes. A KiCad belonging to another user therefore also suppresses the spawn. That is the safe direction, and it is documented in the description.

**Seam.** The handler body moves to `launch_with(args, ctx, running: impl Fn() -> bool)`. The closure replaces only the process check; the Ping always goes to `ctx.config.ipc_address`, so each test sets either an absent socket or a mock that answers Ping with AS_OK. The launch tests stay Unix-only, like the existing one (`verification.rs:1844`); there is no spawner seam. `protocol_stdio.rs` `Session::start` gets an optional extra config line for the absent `ipc_address`.
- `launching_an_immediately_failed_process_reports_exit_and_diagnostic` uses `|| false`.
- The stdio test `gui_child_leaves_mcp_stdout_and_eof_independent_of_its_lifetime` (Unix only) gets an `ipc_address` that points at an absent socket, so the Ping fails. It now depends explicitly on no KiCad process running on the test machine; a comment says so. CI E2E lanes install KiCad but do not start the GUI.

The Ping goes through the deadline-bounded blocking pool. `a_slow_board_observation_cannot_exceed_the_launch_wait_budget` and `kicad_launch.rs` (board-only mode, no spawn branch) stay unaffected.

### D5. Docs

- **Tool descriptions:**
  - `launch_kicad_ui`: it never starts a second instance; the Windows limit.
  - `save_project`: the new kind.
- **`tool-directory.md`** (repo root): the `launch_kicad_ui` row (line 415).
- **`docs/KICAD_INTEGRATION.md:330`:** the launch flow.
- **`docs/TROUBLESHOOTING.md`:**
  - line 287 (`launch_kicad_ui`);
  - a new entry "PCB Editor not open / KiCad running with only the project manager", with the manual step and the standalone-pcbnew note.
- **`docs/API_MIGRATIONS.md`** records:
  - `EditorUnavailable.reason` content;
  - `save_project`, which moves from `handler_error` to `editor_unavailable`;
  - the group-B kind change for the `.kicad_pro` tools, from `conflict` (or a write, with only a board lock) to `unsafe_file_fallback`;
  - `open_project`: the content of `open_boards_error` and `requested_check_error`, the headline, and `requested_open: null` when no PCB Editor answers;
  - `launch_kicad_ui` with `already_running`.
- **Skills:** none reference `launch_kicad_ui`, so there is no skill change.
- **`reliability-legacy-inventory.json`:** unchanged.

## Tests (TDD, mock IPC only)

Helpers:
- `MockIpcServer` with the `no_board_editor_response` pattern;
- `board_mock::ctx_talking_to`;
- `spawn_kicad_serving_no_board` in `pcb_board.rs`.

Tests 1–6: the message names the board path and "PCB Editor", and does not contain `kiapi.common.commands`. For the `editor_unavailable` tools the test also checks that `reason` equals `no_pcb_editor_at_endpoint (AS_UNHANDLED)`.

1. `add_mounting_hole` (`attempt_ipc_write`): with AS_UNHANDLED, the remedy and "The board file was not modified", without "may hold this board open". With AS_UNIMPLEMENTED, the "may hold" sentence stays.
2. `delete_component` (the `ipc!` macro in pcb_components.rs).
3. `add_via` (the `ipc!` macro in pcb_routing.rs): no "must be running with the board loaded".
4. `get_layer_list` with `board_source='live'` (`not_live_enough`).
5. `save_project`: kind `editor_unavailable`.
6. `export_specctra_dsn`: `editor_unavailable`, `reason` = detail. The fixture must pass the output-path checks (`pcb_export.rs:880-910`) before the IPC call.
7. Lock variant: the same as test 1, but with `~<board>.kicad_pcb.lck` beside the board. The message names the lock and "standalone".
8. AS_UNIMPLEMENTED: the remedy promises no manual step (extend the test at `board_source_contract_tests.rs:733`).
9. `open_project`, with a mock that answers Ping AS_OK and GetOpenDocuments AS_UNHANDLED (the pattern from `verification.rs:1914-1960`): the headline is "no PCB Editor is reachable", the `*_error` fields hold `detail`, and `requested_open` is null.

Group B:

10. Unserved without a lock: the file is written. The existing test at `pcb_board.rs:4322` stays.
11. Unserved with only `~<board>.kicad_pcb.lck`, through `set_design_rules`, which writes the `.kicad_pro`:
    - the result is `unsafe_file_fallback / kicad_lock_present`, and the files are byte-identical;
    - negative control: with the D3 arm reverted, the `.kicad_pro` is written (recorded in the PR). This also shows the gap that D3 closes.
12. Unserved with `observed_live`, two cases, mirroring `clean_close_recovers_consumers` (`live_board.rs:200-235`):
    - observed with its lock, and the lock is still present → refused;
    - observed with its lock, and the lock was then removed (clean close) → the file is written.
    - read side: `get_layer_list` after a clean close answers from the saved file (`no_pcb_editor_at_endpoint`), not with `lost_live_board`.

`launch_kicad_ui` via the seam (Unix only: the fake GUI script from the `protocol_stdio.rs` pattern writes a marker):

13. Running is true and a `project` is given: no spawn, a non-error result with `already_running`, and the note names the project. A second case makes "running" false and uses the Ping-OK mock; the Ping alone also suppresses the spawn.
14. Running is false: it spawns as before.
15. Board-only mode: unchanged (no spawn), whatever "running" says.
16. Negative control for D4: with the check neutralised, test 13 fails because of the spawn (recorded in the PR).

## Gates and evidence

- The four cargo gates from AGENTS.md, and line and branch coverage of at least 80 % for the changed files.
- The PR-template behaviour table, with the negative controls from tests 11 and 16.
- **Live check by hand on KiCad 10.0.8**, on agent-owned instances and project copies:
  - project manager only: the message from `add_via`, `save_project` and `open_project`;
  - a standalone pcbnew holding a copy: `set_design_rules` gives `unsafe_file_fallback`, and the `add_via` message is the lock variant;
  - `launch_kicad_ui(project)` with KiCad running: `already_running`, and no second window.

## Out of scope / follow-ups

- Actually opening the board. That needs a KiCad API command; watch upstream KiCad and check 10.0.9 / nightly.
- Typed `editor_unavailable` for the roughly 20 tools that return untyped errors today.
- The selection and cross-probe tools that report `unsupported_capability` / `stale_target` without a PCB Editor.
- The `Rejected` / `NotOpen` asymmetry between groups A and B (upstream #577).
- `save_board` running blocking IPC on the async thread.
- `edit_footprint_fields` (branch `feat/edit-footprint-field`) inherits D1/D1a after a rebase, provided it uses `with_bound_board_ipc_classified` or `attempt_ipc_write`.

## Result (13.12.2026)

- **Gates:**
  - `cargo fmt --all -- --check` and `cargo clippy --workspace --locked --all-targets -- -D warnings` pass.
  - `cargo test --workspace --locked --lib --tests` and `cargo test --workspace --locked --doc` together ran 3654 tests: 3654 passed, 0 failed.
  - Line coverage of the changed lines is 90.0 %. Branch coverage needs a nightly toolchain and was not measured.
- **Negative controls:**
  - Test 11: with the D3 arm neutralised, the `.kicad_pro` is written.
  - Test 16: with the D4 check neutralised, the fake launcher is spawned.
- **Independent code review:** no important findings. Its nits were fixed:
  - `already_running: false` on the early-exit result, and tests 14 and 15 now assert `false`;
  - the API_MIGRATIONS group-B entry now covers `kicad_lock_unreadable` and `board_previously_observed_live`;
  - stale doc comments were updated;
  - the note's wording now covers a standalone editor.
- **Live check on KiCad 10.0.8, Windows 11.** All runs used agent-owned instances and the project copy `scratchpad/live7`, and drove the debug build over MCP stdio.

| Scenario | Call | Result |
|---|---|---|
| Project manager only | `add_via` | "KiCad is running, but no PCB Editor is reachable … Open '<board>' in KiCad's PCB Editor …" |
| Project manager only | `save_project` | `editor_unavailable`, reason `no_pcb_editor_at_endpoint (AS_UNHANDLED)` |
| Project manager only | `open_project(board)` | `requested_open: null`, both `*_error` = detail, headline with remedy |
| Project manager running | `launch_kicad_ui(project, board)` | `launched: false`, `already_running: true`, note names the project lock; still exactly one kicad process |
| Plus standalone pcbnew on the board | `set_design_rules` | `unsafe_file_fallback / kicad_lock_present`; `.kicad_pro` hash unchanged |
| Plus standalone pcbnew on the board | `add_via` | lock variant: "… an editor outside this endpoint (for example a standalone pcbnew) may hold '<board>' …" |

**Accepted and deferred:**
- `save_project` also classifies an AS_UNHANDLED from `SaveDocument` itself as "no PCB Editor". In practice this is unlikely.
- `open_project` can mix fields: "no PCB Editor" with `requested_open: false` when only one of its two lookups fails. This is theoretical.
- After a clean close, a saved-file read in auto mode does not say that the board was live earlier.
- There is no test for a running/Ping check that itself exceeds the launch deadline.
- `board_lock_refusal` shows the lock path with the `\\?\` prefix. This predates the change.

## Revision 4: follow-ups pulled into this branch (user decision, 13.12.2026)

These items are in scope now: the former follow-ups for typed errors, the selection tools and `save_board`, plus all "accepted and deferred" points. Still out of scope:
- actually opening the board, because KiCad has no command for it;
- the group A/B asymmetry, an upstream decision (#577);
- `edit_footprint_fields` on the other branch.

### F1. Typed `editor_unavailable` for every tool in the "no PCB Editor" state (former follow-up 2)

**Rule:** when a board-targeted tool ends in `Unserved`, the result is `editor_unavailable { editor: "pcb", reason: detail }`. This applies to both absences (`NoPcbEditor`, `OpenDocumentsUnimplemented`), as `board_stackup` already does. The message is `remedy`, plus at most a sentence of the tool's own context, for example "The board file was not modified."

**One shared helper**, `unserved_result(absence, remedy, detail, context: Option<&str>) -> CallToolResult`, in `tools/mod.rs`. The existing typed `Unserved` arms switch to it: `board_stackup`, `placed_footprint_models`, `drc` `unserved_failure`, specctra export, `not_live_enough` and `save_project`.

**The flattening problem.** `with_board_ipc_classified` turns `Unserved` into `IpcFailure::Rejected(remedy)`, so its callers cannot tell. Every call site of that function moves to `with_bound_board_ipc_classified` and matches `Unserved` explicitly. When no caller is left, `with_board_ipc_classified` is removed; if one remains, the reason is documented. The bound, happy path does not change: the same document, one GetOpenDocuments, the same `observe_live`.

**Tools that are untyped today** (from the inventory; the implementer re-greps and lists every site it changed):
- **`attempt_ipc_write`, group A:** 16 writers. They currently return a plain error; with `NoPcbEditor` they get `unserved_result(.., Some("The board file was not modified."))`. `OpenDocumentsUnimplemented` is typed too, with context "KiCad is reachable and may hold this board open, so editing the file directly could be silently overwritten. The board file was not modified." `Rejected` keeps its plain text, because that is not this state.
- **`ipc!` in `pcb_components.rs`:** `list_board_footprint_graphics`, `edit_board_footprint_graphic`, `delete_component`, `duplicate_component`.
- **Other `pcb_components.rs` tools:** `get_component_pads`, `place_component_array`, `align_components`.
- **`ipc!` in `pcb_routing.rs`:** route_trace, route_pad_to_pad, add_via, modify_trace, route_differential_pair. Also `delete_trace`.
- **`pcb_routing.rs`:**
  - `plan_specctra_ses_import`: `handler_error` becomes `editor_unavailable`.
  - `apply_specctra_ses`: the same change.
- **`placement.rs`:** `score_placement`, and `plan_bga_fanout` in apply mode.
- **`verification.rs`:** `check_clearance`.
- **`manufacturing.rs`:** `midpoint_failure`. The kind changes from `handler_error { reason: "native_midpoint_unavailable: …" }` to `editor_unavailable`. The message keeps "JLCPCB assembly requires native midpoint geometry …; no package was exported."
- **`update_pcb_from_schematic`** (pcb_sync.rs): its preflight `conflict_result` keeps its JSON shape for every other refusal. With `Unserved`, the result is `editor_unavailable` via `unserved_result`.
- **`update_footprints_from_library`** (pcb_footprint_update.rs): it currently returns `is_error: false` for a preflight conflict. With `Unserved` it returns `editor_unavailable` with `is_error: true`; other preflight conflicts are unchanged.
- **`confirm_live_value`** and **`get_board_info`:** unchanged. They are not refusals in this state; the inventory explains why.

The kind change is recorded in API_MIGRATIONS for these tools: from untyped `handler_error`, or from a `conflict` diagnostic, to `editor_unavailable`.

### F2. Selection and cross-probe tools (former follow-up 3)

`get_editor_selection`, `resolve_navigation_target`, `mutate_editor_selection` and `resolve_cross_probe_target` report `unsupported_capability` today, or `stale_target` for the cross-probe, when the requested editor has no handler. "The KiCad build does not support selection" and "the editor is not open" must be told apart by **which request** failed, never by message text.

- When the editor's own `GetOpenDocuments` (PCB or schematic) answers `AS_UNHANDLED`, the result is `editor_unavailable { editor: "pcb" | "schematic", reason: "no_<editor>_editor_at_endpoint (AS_UNHANDLED)" }`. The message: "KiCad is running, but no <PCB|Schematic> Editor is reachable at this IPC endpoint. Open <document_path or the project's schematic> in KiCad's <…> Editor and retry."
  - The schematic variant gets a new reason code, `no_schematic_editor_at_endpoint`.
- If the code path does not already issue that lookup first, the implementer adds a typed preflight. That is one GetOpenDocuments for the requested editor kind, inside the same blocking call.
- `AS_UNHANDLED` or `AS_UNIMPLEMENTED` on the selection command itself stays `unsupported_capability`. The existing test `unsupported_selection_mutation_maps_to_a_typed_capability_refusal` (editor_navigation.rs:1684) keeps passing.
- `get_editor_state` already reports this state correctly and stays unchanged.

### F3. `save_project` classifies only the document lookup (nit 4)

`save_project` resolves the board document first: the `get_open_documents` / `get_board_document` step. Only a failure of that step is classified as `Unserved`. A status error from `SaveDocument` itself stays a save failure with KiCad's text. The test: the mock answers GetOpenDocuments with one board and SaveDocument with `AS_UNHANDLED`, so the result is not "no PCB Editor".

### F4. `open_project`: consistent fields (nit 5)

`open_project` makes one classified lookup. If the open-documents list is `NoPcbEditor` or `OpenDocumentsUnimplemented`, the requested-board check is skipped: `requested_open: null`, and `requested_check_error` is the same detail. So the headline and the fields can no longer disagree.

### F5. Disclose the clean close in the saved-file answer (nit 6)

When `read_board` answers from the saved file after `authorize_file_fallback` released a board observed live, the `source_evidence` keeps its reason code (`no_pcb_editor_at_endpoint`), and its `detail` adds: "Konnect saw this board open in KiCad earlier; its lock has since been removed (clean close), so the saved file is authoritative." The reason vocabulary does not change.

### F6. Test for a launch check that runs out the deadline (nit 7)

A test calls `launch_with` with a `running` closure that sleeps longer than `timeout_seconds: 1`. Expected:
- nothing is spawned (the marker file is absent);
- `already_running: true`, `timed_out: true`, and `wait_ready` was skipped;
- the call returns within the budget plus a small margin.

### F7. Lock paths without `\\?\` (nit 8)

`board_lock_refusal_from` and any other lock message use `konnect_sexp::paths::display_path` instead of `.display()`. The test checks that the refusal text does not contain `\\?\` on Windows; the assertion is a no-op on Unix.

### F8. `save_project` off the async thread (former follow-up 5)

The IPC part of `save_project` runs in `blocking_work::spawn_tracked_blocking`, because it is a mutation. It must not run in `spawn_read_only_blocking`. The result is unchanged.

### Tests for revision 4 (TDD)

- **F1:** one test per helper family, each asserting `editor_unavailable`, the reason detail and a message with the board path:
  - `attempt_ipc_write`;
  - the `ipc!` macro in pcb_components;
  - the `ipc!` macro in pcb_routing;
  - one former `with_board_ipc_classified` site (`check_clearance`);
  - `apply_specctra_ses`;
  - `midpoint_failure`;
  - `update_pcb_from_schematic`;
  - `update_footprints_from_library` (`is_error` true).
- A guard test that greps the source for remaining `with_board_ipc_classified` call sites; if any is kept on purpose, it carries an allowlist with the reason.
- F2 to F7 have one test each, as described above. F8 is covered by the existing `save_project` tests plus the F3 test.
- **Negative control:** F1, by neutralising `unserved_result` in `attempt_ipc_write`; the evidence is recorded.
- **Gates:** the same four cargo gates, coverage of the changed lines, and the line-ending rule (keep the repo's LF in the index; do not change the working-copy EOL style of untouched files).
- **Live re-check by hand:** `add_via`, `check_clearance` and `get_editor_selection(editor=pcb)` with only the project manager open.

### Revision 4: corrections after review (binding where they differ from F1–F8 above)

**F1**

Call sites to move to `with_bound_board_ipc_classified`:

| File:line | Tools |
|---|---|
| `manufacturing.rs:184` | midpoint |
| `pcb_board.rs:1891` | `get_board_info` |
| `pcb_components.rs:34` | the `ipc!` macro |
| `pcb_components.rs:2950` | `confirm_live_value` |
| `pcb_components.rs:3778` | `get_component_pads` |
| `pcb_components.rs:4171` | `place_component_array` |
| `pcb_components.rs:4275` | `align_components` |
| `pcb_routing.rs:736` | `plan_specctra_ses_import` |
| `pcb_routing.rs:909` | `apply_specctra_ses` |
| `placement.rs:245` | `score_placement` |
| `placement.rs:1035` | `plan_bga_fanout` (apply) |
| `verification.rs:1645` | `check_clearance` |

The three tests at `pcb_board.rs:4014/4407/4467` are ported as well. Then `with_board_ipc_classified` is removed, so the compiler guarantees that no caller is left; the source-grep guard test is dropped.

Two tools keep today's behaviour explicitly:
- `get_board_info`: `Unserved` falls back to the file, as any failure does today.
- `confirm_live_value`: `Unserved` after a sent write stays `ipc_uncertain`.

`update_pcb_from_schematic` / `update_footprints_from_library`: add `"editor_unavailable"` to the `matches!` pass-through lists of their `BoardWrite::Refused` arms (`pcb_sync.rs:595-613`, `pcb_footprint_update.rs:369-385`). Other typed refusals buried there (`unsafe_file_fallback`, `ambiguous_open_board`) stay as they are and are recorded as known.

The writer count "16" is dropped; the implementer re-greps and lists every `attempt_ipc_write` caller.

**F2**

There is no extra preflight. All four tools already resolve the document through konnect-ipc `resolve_selection_document` (client.rs ~1745). Only the `get_open_documents_for(requested.editor)` failure there is wrapped in a new typed error, `IpcEditorDocumentsUnavailable { editor, status: ApiStatusError }`.

- **Not tagged inside `get_open_documents_for`:** `get_editor_state` keeps its "AS_UNHANDLED" `unavailable_reason`, which `mock_server_test.rs:245` asserts.
- **Where the tag is checked:** core checks it first in `selection_error_result`, `selection_mutation_error_result`, the `:144` path, and `cross_probe_error_result`. The cross-probe resolves the source and the destination editor separately, and the tag names whichever editor is missing.
- **Reason strings:** `no_pcb_editor_at_endpoint (AS_UNHANDLED)`, or `no_schematic_editor_at_endpoint (…)`. The schematic one has its own builder; `BoardEditorAbsence` stays PCB-only.
- **Editor closing mid-call:** that readback is re-wrapped as `StaleEditorState` and stays `stale_target`.
- **Tests:**
  - they use a mock that answers Ping and GetVersion with AS_OK and the editor's GetOpenDocuments with AS_UNHANDLED (the pattern from `verification.rs:1914-1960`);
  - `unsupported_selection_mutation_maps_to_a_typed_capability_refusal` (:1684) and `legacy_schematic_identity_is_unsupported_without_hiding_the_pcb_editor` (:1395) must keep passing.

**F3**

konnect-ipc gets two public methods:
- `resolve_board_document()`, the current private `get_board_document`;
- `save_document_in(&DocumentSpecifier)`.

`save_board` stays as a thin wrapper around the two. `save_project` classifies only the `resolve_board_document` failure; a SaveDocument status error stays a save failure with KiCad's text.

`open_project` (F4) maps both absences, `NoPcbEditor` and `OpenDocumentsUnimplemented`; the headline and the remedy follow the absence.

**F5**

The sentence is appended where `read_board`'s final `LiveBoard::Unserved { absence, observed_live, .. } => BoardRead::Saved(no_live_board(..))` arm builds the detail argument (board_source.rs ~243-247). In that arm `observed_live: true` can only mean "released by clean close". The reason code stays as it is.

**F6**

The `running` closure in `launch_with` runs via `spawn_read_only_blocking`, not `spawn_tracked_blocking`. Tracked work holds the FIFO slot past the deadline: `blocking_work.rs:89-91` and `stdio.rs:239-247`. The F6 test measures only the `launch_with` future.

**F8**

`save_project` IPC runs in `spawn_tracked_blocking`, which is correct for a mutation; the `JoinError` is mapped with `?`. `open_project`'s IPC (ping, open boards, requested check) moves to `spawn_read_only_blocking` as well.

## Result of revision 4 (13.12.2026)

- **Implementation:** F1–F8 are implemented, plus the fixes from the second code review:
  - `confirm_live_value` gives no "retry" advice inside `ipc_uncertain`;
  - refill-specific wording for `refill_zones`;
  - `display_path` in the selection messages;
  - an honest note when the launch check itself times out;
  - the Unix stdio launch test skips when a KiCad process runs;
  - API_MIGRATIONS completed.
- **Gates:**
  - fmt and clippy are clean.
  - Workspace tests: 3658 passed, 0 failed. Doc tests: 10 passed.
  - The full run on my side showed the known load flake `pcb_sync::issue_474_apply_preserves_every_board_only_object` once (fork issue 6). Rerun alone, it passed 3 of 3 times.
- **Coverage:** 87.6 % of the changed lines (rounds 1 and 4).
- **Negative control F1:** with `unserved_result` neutralised in `attempt_ipc_write`, `add_mounting_hole` reports `handler_error` instead of `editor_unavailable`.
- **Live re-check, KiCad 10.0.8, project manager only:** `add_via`, `check_clearance`, `get_editor_selection(editor=pcb)` and `save_project` all return `editor_unavailable`, reason `no_pcb_editor_at_endpoint (AS_UNHANDLED)`, with the board path and the manual step. `save_project` says "the board", because it has no path.

**Known and left as is:**
- `check_kicad_ui` runs its process and Ping checks in `spawn_tracked_blocking`. That predates this change.
- If the editor disappears on the readback after `mutate_editor_selection` has sent its command, the result is `editor_unavailable`, not an uncertain-outcome kind. This is documented in API_MIGRATIONS.
- `update_pcb_from_schematic` and `update_footprints_from_library` still fold other typed refusals into their conflict wrappers. This is documented.
- The new skip in the Unix-only stdio test was not compiled on Windows; it needs a Unix CI run.

## Upstream outlook (research 13.12.2026)

- KiCad master (towards 11.0) has `OpenDocument`, `CloseDocument`, `CloseAllDocuments`, `SaveDocument` and `CreateDocument` in `project_commands.proto`. According to its comment, `OpenDocument` is "currently supported only in CLI api-server mode", which is headless `kicad-cli`, not the running GUI.
- KiCad 10.0 has none of these. The dev-docs contain no roadmap for opening documents in the GUI.
- Third parties report that on macOS a standalone pcbnew serves `api-<pid>.sock` (Copperpour #23, PR #684). On Windows the probe (finding 5) found no such endpoint. This is unverified and a possible follow-up investigation.
