# Reference rename refuses unreadable sheets with `plan_blocked`

This change fixes [Issue #203](https://github.com/takurot/Konnect-xai/issues/203),
the follow-up that [#189](issue-189-annotate-unreadable-sheets.md) left out of
scope.

## Problem

`edit_schematic_component` with a `uuid` and `new_reference` calls
`rename_instance_reference` in `sch_annotate.rs`. It surveys the project's
sheets with `inspect_sheets`, the same survey `annotate_schematic` uses, to
reserve the designators already in use. When any sheet lands in
`survey.unreadable`, it refuses, which is correct: a new reference could
duplicate one on the unreadable sheet. But the refusal is a kind-less plain
error, "Could not verify the selected project files. Inspect them before
retrying.", which names no sheet and no fix. The same branch also covers a
target that changed between two reads, so the two causes are indistinguishable.

`annotate_schematic` refuses the same situation with `plan_blocked` and one
`"<sheet>: <why>"` reason per sheet (`SheetSurvey::unreadable_reasons`).

## Decision

Split the branch in `rename_instance_reference`:

- `survey.unreadable` not empty: return `isError: true`,
  `error.kind: "plan_blocked"`, `error.operation: "edit_schematic_component"`
  (the tool the caller called, as `sch_field_edit`'s refusals use), and
  `error.reasons = survey.unreadable_reasons()`. The reasons are the same set
  #189 documents: `not found`, `cannot be read`, `is not a KiCad schematic`,
  `its symbols cannot be read`, `referenced recursively from <parent>`,
  `nested deeper than 20 sheets below <parent>`. The message names the
  target as unchanged, lists the reasons, says the reference could not be
  checked against those sheets' designators, says how to fix each kind, and
  that nothing was written.
- The unreadable check runs first. When the target itself is unreadable (for
  example it closes a recursive reference), it is listed in `reasons` rather
  than reported as the plain concurrent-change error.
- The target text differing from the survey's copy (a concurrent edit between
  the two reads) keeps its existing plain error. Changing that kind is not part
  of this issue.

No `outcome` is attached: `edit_schematic_component` responses carry no
`outcome` today, and its other `plan_blocked` refusals (`sch_field_edit`) carry
none either.

The refusal stays ahead of the no-op check (`new_reference` equal to the
current one). A no-op answer asserts the instance path resolves in the
project, which cannot be checked while a sheet is unreadable.

Unchanged: the ownership refusal. `rename_instance_reference` requires proven
ownership, and a missing or unparseable sheet usually makes ownership
unprovable. That refusal stays `invalid_argument` on `project` and, since
#189, already lists the unreadable files with "Fix each listed file". So the
`plan_blocked` path is reached when ownership is proven but a sheet still
cannot be used: symbols that cannot be read, a recursive or too-deep sheet
reference, or a sheet that disappears or becomes unreadable after ownership
was resolved.

## Out of scope

- The ownership refusal's kind.
- The concurrent-change branch's kind.
- `annotate_schematic` itself.

## Acceptance criteria

1. With proven ownership and another sheet whose symbols cannot be read, a
   rename returns `plan_blocked`, `operation: "edit_schematic_component"`,
   reasons equal to `unreadable_reasons()`, and the target is byte-identical.
2. A recursive sheet reference is refused the same way with its parent named.
3. After the sheet is repaired, a rename onto a number it holds is refused as
   used, and a free number is written.
4. With `b` unreadable, a rename to the reference the instance already holds
   is also `plan_blocked` and writes nothing.
5. Through the `edit_schematic_component` handler, the refusal arrives as
   `plan_blocked` with the reasons.
6. A missing sheet still gets the ownership refusal naming it; nothing is
   written.
7. `docs/API_MIGRATIONS.md` records the old message, the new kind, operation
   and reasons, and what stays unchanged. The tool description and
   `tool-directory.md` mention the refusal.

## Tests

Unit tests in `sch_annotate.rs` reuse #189's `project_with_b_numbered`
fixture (`b` holds `R1`, rename `a`'s part to `R1`). End to end, the stdio
`konnect` binary drives `edit_schematic_component` on a copy of the
`concurrent_annotate` fixture with `b`'s symbols broken, and `cmp` shows the
target unchanged.

## Spec review

A separate reviewer found no blocking problems. Adopted: criteria 4 and 5
with tests, the check order note, one shared sheet-fix sentence
(`SHEET_FIXES`) for both refusals, and a fuller migration entry. Not adopted
here: the shared ownership refusal says "instance records to annotate", which
reads oddly for a rename; that wording is #189's and stays out of scope.
