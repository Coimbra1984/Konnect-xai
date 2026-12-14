# Issue #210: `remove_fields` / `rename_fields` in `batch_edit_schematic_components`

Tracker: https://github.com/takurot/Konnect-xai/issues/210. Follow-up to
`docs/plans/issue-37-symbol-fields.md`, which added the two keys to
`edit_schematic_component` and made the batch tool refuse them.

## Premise as found (e208a3ce)

- `handle_batch_edit` (`tools/sch_batch.rs`) refuses an item carrying
  `remove_fields` or `rename_fields` with `invalid_argument`, before reading
  the file.
- Its field path rewrites value text per item and commits once with
  `write_schematic_if_unchanged`, without a component readback. Valid items
  land; each refused item is listed in `outcome.failures`.
- When any item sets a native attribute the whole batch is already
  all-or-nothing: any item error refuses the batch, and the write goes through
  `commit_attribute_batch` (`tools/sch_components.rs`), which binds each
  attribute-carrying reference by uuid and runs the shared verified commit
  (`commit_verified_component_mutation`: prospective readback, revision-checked
  write, post-commit readback, `mutation_outcome_uncertain` on a mismatch after
  the write).
- The single tool's request parser (`FieldEditRequest`, takes the two
  argument values), planner (`plan_field_edits`, takes unit blocks) and
  readback check (`verify_field_plan`, takes observations) live in
  `tools/sch_field_edit.rs`; none of them depends on the single handler.
- A native-attribute error inside the loop refuses the batch at once
  (`result.refuse`); the other item errors are collected and refuse the batch
  after planning. Both write nothing.

## Decision: an item with structural edits makes the batch all-or-nothing

When any item carries `remove_fields` or `rename_fields`, the batch follows
the native-attribute contract: if any item is refused (malformed, not found, a
refused field, a structural refusal), nothing is written and the refusal lists
the item(s) by index. Batches without
structural keys or native attributes keep today's per-item contract.

Why, from the evidence:

1. **The tool already has this rule for its other verified write.** Native
   attributes switch the batch to all-or-nothing because their write is
   verified per component. Structural edits need the same verified write. One
   rule ("an item that needs a verified component write makes the batch
   all-or-nothing") is easier to state and test than two contracts that differ
   by key.
2. **The single tool already chose it.** `edit_schematic_component` writes
   nothing when a call with `remove_fields`/`rename_fields` has any other
   refused part, so the caller never has to work out which half landed. A
   batch is that call repeated per item.
3. **Atomicity is free; partial landing is not.** The batch writes one file
   once. All-or-nothing is the natural shape of a single revision-checked
   write. Per-item would land renames next to refused items, and a caller
   whose later items name the new field (for example a follow-up batch that
   sets `fields.PartNumber`) would have to reconcile a half-renamed sheet.
4. **Readback cost does not decide it.** The verified commit reads back every
   bound intent once from one parse of the prospective document and once from
   the committed file, whichever contract is chosen. The structural items add
   one pre-edit observation each (needed to compare renamed placements).
   Planning re-binds a structural item's units by uuid for its plan, its text
   variable scan and each field it assigns, a whole-file parse each; that
   cost is the same under either contract.

Per-item retry stays cheap: the same remove or rename twice is a no-op
(`already_absent`, `already_renamed`), so re-sending a corrected batch is
safe.

## Item rules (same as the single tool)

Each item may carry `remove_fields` (array of names) and `rename_fields`
(`{old: new}`), parsed by the single tool's `FieldEditRequest`:

- Refused with `invalid_argument`: mandatory names (`Reference`, `Value`,
  `Footprint`, `Datasheet`, `Description`, any case), `ki_*` names, new names
  that are empty, contain control characters or are `DNP`, a rename onto its
  own name, chains and swaps, duplicates, empty arrays/objects, wrong JSON
  types, a name also set in the same item's `fields` (any case; two rename
  targets or a target and another source that differ only in case are also
  refused, in both tools), and a rename where
  neither name is present on the component.
- Refused with `plan_blocked`: a rename onto a field the component already
  has (case-insensitive) and removing or renaming a field that a KiCad 10
  variant override names. The message names `batch_edit_schematic_components`.
- The `plan_blocked` refusal names the calling tool: `plan_field_edits` and
  `plan_blocked` take the operation name, so the batch reports
  `error.operation: batch_edit_schematic_components`.
- No-ops: a removed name absent from every unit (`already_absent`), a rename
  already done (`already_renamed` with the value). A batch that changes
  nothing writes nothing (`outcome.written: false`) and succeeds.

Batch-only rules:

- An item with structural keys binds its reference like the single tool
  (`component_target_from_source`): every placed unit by uuid, refusing a
  missing component, duplicate units, or a unit holding one property twice.
- A reference may appear in only one item that carries structural keys, and an
  item carrying structural keys must be the only item naming that reference.
  Two items editing one component around a rename would depend on item order;
  `invalid_argument` naming `edits`.
- Malformed structural keys refuse the whole batch before the file is read.
  The error is `invalid_argument` naming `edits[i].remove_fields` (or
  `rename_fields`, or `edits[i].reference` when a structural item has no
  reference), with item `i` in `outcome.failures`.
- Unannotated references: two `R?` symbols are both unit 1, so binding refuses
  them (`ambiguous_target`). Two unannotated parts whose units differ (`U?`
  unit 1 and `U?` unit 2) bind as one component, as in the single tool; this
  parity limitation is stated, not fixed here.
- A structural item's own `value`, `footprint` and `fields` are written to its
  bound unit blocks (by uuid, re-found in the current text per item). Their
  existence and power-symbol pre-checks still look the reference up by text,
  as for any batch item; binding has already refused a reference that would
  make the two differ. The not-found check runs first so a missing reference
  reports `not_found`.
- Within an item, structural edits apply first, then `value`, `footprint` and
  `fields`, as in the single tool.

## Write and readback

- Each structural item is planned against the current batch text, with its
  unit blocks re-found by uuid, and applied before the next item, so earlier
  items cannot shift its offsets. `text_variable_references` scans the
  original file (a `${R1:MPN}` written by another item of the same batch is
  not reported; it is a warning only).
- The commit path generalises `commit_attribute_batch` into
  `commit_component_batch`: one intent per reference that carries native
  attributes or structural edits.
  - A structural intent is built like the single tool's: the original binding
    with the field plan applied (removed names dropped, renamed values moved),
    plus the item's own field assignments, plus its attribute patch, plus the
    `FieldPlanIntent` (removed/old names absent on every unit, each renamed
    field equal in value and placement to the original, compared with a
    pre-edit observation of the original file). Every other original field
    must survive, so a removal that took a neighbour with it is caught.
  - An attribute-only intent keeps today's expectation.
- When the batch text equals the original, nothing is committed; structural
  items are read back from that unchanged text for `units`.
- Commit failures carry the batch `outcome`: a prospective mismatch or any
  refusal before the write is `status: failed`, `written: false`, empty
  `applied`; a post-commit mismatch keeps `mutation_outcome_uncertain` with
  `status: uncertain`, `written: null` and an unsafe retry
  (`BatchOutcome::uncertain`). This also applies to native-attribute batches,
  whose verified-commit errors had no `outcome` before.
- Refusal kinds: a whole-batch refusal raised by one item keeps that item's
  kind (`invalid_argument`, `plan_blocked`, `ambiguous_target`) at the top
  and in its `outcome.failures` entry. A refusal assembled from collected item
  errors (`not_found`, `invalid_item`) is `batch_failed`. Planning stops at
  the first refusal that has its own kind, as the attribute path does, so
  later items may be unlisted.
- Items without attributes or structural keys are written in the same file
  write but are not read back, as today.

## Response additions

`field_edits`: one entry per item carrying structural keys, in item order:
`{index, reference, removed_fields, renamed_fields, already_absent,
already_renamed, text_variable_references, units}` with the same shapes as the
single tool's response; `units` is the readback of the bound units, also when
nothing was written. A structural item that changed the file appears in
`updated` and counts in `updated_count` like any edited item; a no-op
structural item is applied but not in `updated`. `attributes_observed` still
lists only native-attribute components. The all-or-nothing refusal message
reads "No fields, field removals or renames, or native attributes were
updated" when the batch carries structural keys.

## Acceptance

1. Remove and rename through the batch on a single-unit and a three-unit
   symbol: every unit changes, only the removed blocks and renamed name
   tokens differ from the original bytes; readback in `field_edits`.
2. Each refusal (mandatory, reserved `ki_`, `DNP` target, collision, variant
   override, chain, overlap with `fields`, malformed shapes, neither name
   present, duplicate reference across items) refuses the batch with the
   expected kind and item index; the file is byte-identical.
3. Mixed batch: a valid structural item plus an item that is not found, or an
   item with a refused field, writes nothing; `outcome.applied` is empty and
   `failures` names the bad item.
4. The same structural batch twice: the second writes nothing and reports
   `already_absent` / `already_renamed`.
5. A prospective readback mismatch that only the field-plan check catches
   (the removed property put back) writes nothing and reports
   `status: failed`. A post-commit `mutation_outcome_uncertain` maps to
   `status: uncertain`, `written: null` (unit test of the mapping; there is no
   post-commit fault hook in the shared commit).
6. Batches without structural keys keep their per-item behavior (existing
   tests unchanged).
7. The schema advertises both keys per item, and the handler accepts exactly
   what the single tool accepts.
8. Real `konnect` + `kicad-cli` drive: netlist before/after shows the removed
   field gone and the renamed field under its new name with the same value;
   each refusal leaves the file `cmp`-identical; a mixed batch writes nothing.
9. Parity cases from #37: escaped names (`a"b\c`), a case-only rename, a
   field on only some units, structural plus native attributes in one item
   and in separate items, two `R?` symbols (`ambiguous_target`), and a
   structural item plus a non-structural item on one reference.

## Docs

`docs/API_MIGRATIONS.md` (own section), `tool-directory.md`, the bundled
`kicad-schematic` skill, and the tool description.
