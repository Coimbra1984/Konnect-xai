# Design variants: create, list, rename, delete, and set per-variant state

Upstream reference: mixelpixx/Konnect#717 ("feat(variants): create, list and
delete KiCad 10 design variants and set per-variant component state"). Design
reference only, nothing is ported. Target: KiCad 10.0.8, Windows.

Status: **concept reviewed** (4 rounds, no valid unresolved findings; see
"Review log"). The GUI experiment on KiCad 10.0.8
(12.12.2026) settled the former open points O1–O4; see "GUI experiment".
Preconditions before tests are written: (P1) step-2 golden `lite-1.5k.*`
recaptured 12.12.2026, done: the `1.5k` Value override stays against the
base `1.5K` (case-sensitive comparison confirmed); (P2) IPC save-to-string of a board
with variants, done 12.12.2026: on the sensor copy (variant SEITE, D1 DNP)
the string from `save_document_to_string_in` holds the board-level
`(variants (variant (name "SEITE")))` block and the footprint clause
`(variant (name "SEITE") (dnp yes))`, the same as the file on disk (JLCPCB
path).

## Premise as found on this fork (3dfb4ae)

- No variant tool exists: no `list_variants`, no `variant` argument on any
  export. The only variant-aware code is the read-only override scan in
  `sch_field_edit.rs:286` that blocks removing a field a variant overrides.
- Evidence base: `crates/konnect-sexp/tests/fixtures/variants/` (KiCad 10.0.5,
  kicad-cli adjudicated) and `variant_fixture_test.rs`.
- A user today creates variants by hand in KiCad. Practical case:
  `sensor_pcb` needs three variants (SEITE, OBEN_THT, OBEN_SMD), each with a
  DNP set, keyed by the custom field `Bestueckung`.

## Findings on KiCad 10.0.8 (12.12.2026)

1. **Schematic clause grammar is unchanged from 10.0.5.** `kicad-cli sch
   upgrade --force` on the fixture keeps the clause and re-serializes it in
   KiCad's multi-line style:

   ```
   (path "/28f8…"
       (reference "R1")
       (unit 1)
       (variant
           (name "Lite")
           (dnp yes)
           (field
               (name "Value")
               (value "22k")
           )
       )
   )
   ```

2. **The clause token set is larger than the fixture README knew.** The
   eeschema parser's expectation message reads
   `dnp, exclude_from_sim, field, in_bom, in_pos_files, name, or on_board`.
   `exclude_from_bom` is not in it (hence the README's parse error; kicad-cli
   10.0.8 exits 3, "could not load schematic"). On 10.0.8, `(in_bom no)` in a
   clause **does** drop the part from that variant's BOM (spec review, two
   runs), unlike the 10.0.5 note in the README.
2a. **Variant names are case-sensitive in the schematic.** With registry
   `Lite` and clause `(name "lite")`, `sch export bom --variant Lite` ignores
   the clause and `--variant lite` applies it; `--variant lite` against a
   `Lite` clause exports the default silently (exit 0). pcbnew keeps
   footprint variants in a case-insensitive map, so two names differing only
   in case would merge on the board.
2b. **`sch export netlist --variant X` does not apply the variant** to the
   component entries (same values and DNP as the default); it only adds a
   nested `(variants (variant (name …) (property (name "dnp") …)))` block.
   A loaded netlist is therefore no proof that a variant takes effect.
3. **The project registry is `schematic.variants`, an array of objects.**
   Not top-level as in the fixture (hand-authored, never checked against the
   GUI). See "GUI experiment" for the exact shape.
4. **Variants have descriptions**, stored only in the registry object.
5. **The default variant** is shown as `< Default >` in the variant selector;
   eeschema refuses to rename, copy, delete or describe it and has a
   reserved-name check ("'%s' is a reserved variant name").
6. **The board stores variants too.** pcbnew parses a board-level variant list
   (`name or description`) and a per-footprint clause
   (`name, dnp, exclude_from_bom, exclude_from_pos_files, or field`), filled
   by "Update PCB from Schematic" ("Updating design variants…"). The netlist
   carries them as `(variants (variant (name …) (property (name "dnp")
   (value …)) …))`. Konnect's `pcb_sync` knows none of this.
7. **kicad-cli `--variant`** exists on `sch export bom`, `sch export netlist`,
   `pcb export pos`, `pcb export ipc2581`, `pcb export odb` (repeatable). Not
   on `sch erc`. It does not validate the name: an unknown name silently
   exports the default (fixture README).

## Scope

New toolset **`variants`** (5 tools). The task names `rename_variant`; this
design folds rename and the description edit (which KiCad 10.0.8 has, and
the task did not know about) into one `edit_variant`, so a description can
be changed without a sixth tool. A separate toolset keeps
`sch_components` (19/20) and `protocol_stdio.rs`'s hard-coded count
untouched, and lets `kicad-manufacture` load it on its own.

| Tool | Kind |
|---|---|
| `list_variants` | read-only, saved files |
| `create_variant` | write |
| `edit_variant` | write (rename and/or description) |
| `delete_variant` | write |
| `set_variant_component_state` | write, batch |

Plus an optional `variant` argument on `export_bom`,
`export_position_file`, `export_manufacturing_package`.

### Out of scope (follow-ups)

- Writing board-side variant data (`.kicad_pcb`) and carrying variants
  through `pcb_sync`. The board is updated by KiCad's "Update PCB from
  Schematic". See "Exports" for how the position export guards this.
- Variant clauses `exclude_from_sim`, `in_bom`, `on_board`, `in_pos_files`
  as **writable** states. They are read, resolved and reported (finding 2),
  and kept byte-for-byte, but not written: the task asks for `dnp` and
  fields, and only `dnp`, `field` and (on 10.0.8) `in_bom` are adjudicated by
  kicad-cli output. A follow-up adjudicates the rest and offers them.
- Variant support in ERC (kicad-cli has none).
- Copying a variant (KiCad has "copy variant"; not requested).

## Data model (one parser, shared by every tool)

New module `konnect-sexp`-level parser (no tool logic) that, for one
`.kicad_sch` source, returns per placed symbol block and per
`(instances (project P (path I …)))` row:

- symbol uuid, unit, `project`, instance `path`, `reference`;
- base attributes of the placement: `dnp`, `in_bom`, `on_board`,
  `in_pos_files`, `exclude_from_sim`, fields;
- the ordered list of variant clauses in that row, each with name, `dnp`
  (yes/no/absent), field overrides, other known tokens, and **unknown tokens**
  (kept as raw byte ranges);
- byte ranges of the row, of each clause, and of the insertion point after
  `(unit N)` (or after the last existing clause).

It is parsed from the tree, string-aware, never by substring. The parser
returns rows of **every** project, each tagged with its project name. The
existing scan in `sch_field_edit.rs` moves onto it and keeps looking at all
projects (behavior unchanged, its tests pin that).

The variant tools act only on rows whose `project` equals the current
project name. Rows of other projects (a sheet shared with another project)
are never written, also not by rename or delete, and `list_variants` reports
them as `foreign_project_rows`.

"Units of one symbol" means: rows with the same instance path and the same
reference on placed symbol blocks with the same `lib_id` and different
`unit` numbers.

The hierarchy walk reuses `sch_project_netlist::collect_sheets`. It is
private today and keeps no raw sources; it is made `pub(crate)` and extended
to return each sheet file's source text once (keyed by path), which the
transaction needs as before-images and dependencies.

## Name rules (create, edit, every `variant` argument)

- Trimmed must be non-empty and equal to the input (no leading/trailing
  whitespace); no control characters; at most 255 chars.
- Not the default variant's name `< Default >` and not `Default`
  (case-insensitive; the latter avoids a name that reads like the default in
  exports and `${VARIANT}`).
- **Matching is exact (case-sensitive)** everywhere, as in the schematic
  (finding 2a): edit, delete, `set_variant_component_state` and exports match
  a name byte-for-byte.
- **Creating or renaming to a name that differs only in case from an
  existing name is refused** (`plan_blocked`), because pcbnew would merge the
  two on the board. A case-only rename of the same variant is allowed.
- If the project already holds two names that differ only in case,
  `list_variants` reports `case_collisions` and every write tool refuses
  (`plan_blocked`), except an `edit_variant` rename or a `delete_variant` of
  one of the colliding names, which resolves the collision.
- A name that matches a known name only case-insensitively is never treated
  as "absent": `delete_variant("lite")` with only `Lite` known is
  `invalid_argument` naming `Lite` (a typo must not look like an idempotent
  success). The same holds for `edit_variant`'s retry rule and for
  `set_variant_component_state`.
- Written with `konnect_sexp::escaped_string`; JSON via serde.
- An export's `variant` must name a known variant exactly (registry or
  clause), else `invalid_argument` listing the known names; a case-only
  mismatch names the canonical spelling. This is the guard kicad-cli lacks.

## `list_variants`

Input: `schematic` (root or any sheet; resolved to the project as other
tools do), optional `variant`.

Loads the saved hierarchy (`sch_project_netlist::collect_sheets` walker, so
every sheet instance gets its instance path), never the live editor.

Output:

- `variants: [{name, description?, in_registry, in_clauses, components_overridden}]`.
  The names are exactly what the `variant` argument of the exports accepts.
- With `variant` (or for the default when omitted): `components:` one entry
  per reference (multi-unit merged), with `value`, `footprint`, `fields`
  (resolved: base overlaid with the variant's field overrides), `dnp`,
  `in_bom`, `on_board`, `in_pos_files`, `exclude_from_sim` (resolved), and
  `overrides: {dnp?, fields?, …}` (what the variant changes), plus
  `instance_paths`.
- `diagnostics:`
  - `registry_only` / `clauses_only` names;
  - `orphan_clauses`: clause rows whose instance path no longer exists in the
    hierarchy;
  - `conflicting_units`: units of one reference whose clauses for one variant
    disagree;
  - `override_of_missing_field`: an override for a field the symbol lacks
    (known to make BOM and netlist disagree, see #37 plan);
  - `unverified_clauses`: `on_board`, `in_pos_files`, `exclude_from_sim`
    present (written by the GUI, effect on exports not adjudicated);
    `in_bom` is resolved as honored (finding 2);
  - `unknown_tokens`: anything else (KiCad cannot load the file);
  - `case_collisions`: names differing only in case;
  - `legacy_registry_location`: a top-level `"variants"` key (read only);
  - `foreign_project_rows`.
- `source: "saved_files"` and a note when an editor lock exists (the saved
  state may lag the editor).

Behavioral reference: the installed Konnect-EDA v0.25 `list_variants`, run
read-only against the same project copy during acceptance; differences are
listed in the PR, not copied blindly.

## Write tools: common rules

- **Editor lock:** before planning, check the KiCad lock of the root sheet,
  every sheet file of the hierarchy and the `.kicad_pro`, not only the files
  that will be written (the transaction itself lock-checks only its targets,
  transaction.rs:926, and eeschema may lock only the root). Any lock: code
  `conflict`, nothing written. The transaction's own check stays as the
  last-moment guard. Precedent: `pcb_sync` refuses on a root lock
  (pcb_sync.rs:3800). The full check (root, all sheets, `.kicad_pro`) runs
  **twice**: before planning, and again right before
  `commit_file_transaction_with_dependencies`, after the kicad-cli
  verification (which takes seconds, long enough for eeschema to open the
  project). Tested with a lock on the root only while a sub-sheet or only
  the `.kicad_pro` is the target, and with a fake verifier that creates the
  root lock while it runs.
- **Project root:** every affected file must lie inside the project
  directory (the transaction refuses targets outside its journal root,
  transaction.rs:893). A hierarchy with a sheet outside it is refused up
  front (`plan_blocked`), for every write tool.
- **Atomicity:** every changed file (all affected `.kicad_sch` sheets and the
  `.kicad_pro`) is one `commit_file_transaction_with_dependencies` call;
  unchanged sheets of the hierarchy and the `.kicad_pro` (when unchanged) are
  dependencies, so a concurrent edit anywhere is a `conflict`. Roll-forward
  journal; `konnect transaction status|recover` is the recovery path, named in
  `mutation_outcome_uncertain`.
- **Byte discipline:** edits are byte-range splices: insert a clause, delete a
  clause (with its leading indentation and newline), replace a clause's name
  token or a single child. Every other byte is unchanged. New clauses use
  KiCad 10.0.8's own multi-line layout (finding 1), indented one level below
  `(path`, using the indent character and the line ending of the enclosing
  `(path …` line (files can mix CRLF and LF, as the original fixture does).
- **.kicad_pro:** `serde_json` read-modify-write of `schematic.variants`
  only, written like the other `.kicad_pro` writers (`to_string_pretty` +
  `\n`). Entries are `{name, description?}`, sorted by name, description
  omitted when empty, keys in KiCad's order (alphabetical). Key-order caveat:
  the release binary has `preserve_order`; tests assert on the parsed JSON,
  not on bytes. A missing `schematic` object is created; a project file
  without the `schematic.variants` key gets it. A project with no
  `.kicad_pro` (bare schematic) is refused for create/edit/delete
  (`invalid_argument`: the registry has nowhere to live).
- **Normalization (as KiCad, see GUI experiment):** a clause token equal to
  the base value is not written; a clause left with only its name is
  removed; new clauses use KiCad's token order and layout.
- **Unknown tokens:** while any clause in the project's hierarchy holds an
  unknown token, every write tool refuses (`plan_blocked`, naming file,
  instance path and token). Such a file already fails to load in KiCad
  (finding 2); Konnect does not write into it. Manual step: remove the token
  in a text editor. `list_variants` still reads it.
- **Verification, prospective:** the new sources are parsed with the shared
  parser and every intended effect is asserted (names, clause contents, no
  other byte changed outside the spliced ranges) before committing.
- **Verification, by KiCad (required):** the prospective files (all sheets
  with their relative layout and the `.kicad_pro`, under their real file
  names, since the project name selects the `instances` rows) are written
  to a staging directory. For each variant the call touches, and for the
  default, `kicad-cli sch export bom --variant <name> --group-by ""
  --fields "Reference,Value,${DNP},<every field the call touches>"` must load
  them, and the rows must equal what the shared resolver predicts for that
  variant (reference, each listed field, DNP, and presence given `in_bom`).
  The `${DNP}` column is localized ("Nicht bestücken" on a German install):
  any non-empty value means DNP; the literal text is never compared. A load
  failure or mismatch is `plan_blocked` with the details; nothing is
  committed. What this proves per tool: `set_variant_component_state` and
  `edit_variant` (rename) — the variant takes effect as predicted;
  `delete_variant` — the files load, the default BOM is unchanged, and the
  parser finds no clause with that name (a BOM for the deleted name proves
  nothing, kicad-cli silently exports the default); `create_variant` and
  description edits change only the `.kicad_pro` — the files load and the
  default BOM is unchanged. Without kicad-cli the write tools refuse
  (`kicad_cli_unavailable`); they never report an unverified write as
  success. Handler tests inject a fake verifier; real kicad-cli runs in the
  `#[ignore]` tests.
- **Readback:** after commit, read every written file back and assert its
  bytes equal the staged bytes (so the kicad-cli check covers the real
  files) and re-run the parser assertions. A mismatch is
  `mutation_outcome_uncertain`.
- **Idempotency:** a call that changes nothing writes nothing and succeeds
  (`written: false`). The no-op decision is made before verification, so a
  no-op succeeds without kicad-cli (nothing is written, nothing to prove).

## `create_variant`

Input: `schematic`, `name`, optional `description`.

- Adds `{name, description?}` to the registry. Writes no schematic clause:
  an empty variant equals the default, and KiCad writes none either (GUI
  experiment, `Full`). Only the `.kicad_pro` changes.
- Name exists in registry (exact): success no-op
  (`already_exists: true`) when the description matches or is not given;
  a different description is `plan_blocked` pointing at `edit_variant`.
  Name exists only in clauses: adds it to the registry (repairs
  `clauses_only`).

## `edit_variant`

Input: `schematic`, `name`, and at least one of `new_name`, `description`
(`""` or `null` clears it).

- `name` must be known (registry or clauses); `new_name` must pass the name
  rules and not collide (a case-only rename is allowed).
- Rename rewrites the registry entry and the name token of every clause with
  `name` (matched exactly, like the schematic) in every sheet file, in one
  transaction; the description moves with it. Description-only edits change
  only the `.kicad_pro`.
- Retry: `name` absent and `new_name` present: no-op, `already_renamed`.
  Neither present: `invalid_argument`.
- Text variables like `${VARIANT}` are not rewritten. The response lists
  strings in the hierarchy that contain the old name literally, as a warning.
- The board's variant list is not touched; when the saved `.kicad_pcb` lists
  the old name, the response says that "Update PCB from Schematic" is needed.

## `delete_variant`

Input: `schematic`, `name`.

- Removes the registry entry and every clause with that name in every
  sheet, in one transaction. Reports `clauses_removed` per file.
- Unknown name: success no-op (`already_absent: true`).
- Board-side variant data is **not** touched (out of scope). When the
  project's `.kicad_pcb` still lists the variant, the response warns that
  the next "Update PCB from Schematic" is needed to drop it there.

## `set_variant_component_state` (batch)

Input: `schematic`, `items: [{variant, reference, dnp?, fields?}]`, at most
200 items.

- `variant` must be known (registry or clauses). The tool does not create
  variants implicitly (a typo must not create a variant).
- `dnp`: `"yes"` / `"no"` sets the variant's effective state;
  `"inherit"` removes the `dnp` child. Normalized like KiCad: the token is
  written only when it differs from the base placement's `dnp` (so `"no"` on
  a fitted part writes nothing and removes a stale `(dnp no)`; `"no"` on a
  base-DNP part writes `(dnp no)`).
- `fields: {Name: "value" | "" | null}`: a string sets the override; `""` or
  `null` removes it. A value equal to the base value (case-sensitive) is not
  written, and an existing override is removed. Field names must exist on the symbol (base fields), else
  `invalid_argument` (an override for a missing field is the BOM/netlist
  mismatch from the #37 plan). `Reference` is refused (the instance
  reference is not a variant property). `Value`, `Footprint`, `Datasheet`,
  `Description` and custom fields are allowed.
- An item with neither `dnp` nor `fields` is `invalid_argument`.
- A clause left with only `(name …)` after the edit is removed entirely
  (KiCad does the same, GUI experiment step 3).
- Existing tokens the tool does not write (`exclude_from_sim`, `in_bom`,
  `on_board`, `in_pos_files`, written by the GUI) are kept byte-for-byte in
  a clause the tool edits; they keep the clause alive.
- **Resolution:** `reference` matches the saved `(instances … (path …
  (reference R)))` rows of the current project across the whole hierarchy.
  Every row with that reference is targeted: all units of a multi-unit
  symbol, and every instance path that carries that reference. A reused
  sheet gives each instance its own reference, so each instance is
  addressed by its own reference. Unannotated references (`R?`) are refused
  (`invalid_argument`). A reference that maps to rows on two different
  symbol uuids that are not units of one symbol (a duplicate annotation) is
  refused as `ambiguous_target`, naming the paths.
- **Batch semantics:** all items are validated first. If any item fails
  validation, nothing is written and the response lists each failure (same
  shape as `outcome.failures` in the other batch tools; the tool adopts the
  shared batch outcome and is added to `ADOPTED_OUTCOME_TOOLS` and the
  reliability inventory). Two items for the same (variant, reference) that
  set the same key differently are refused. One transaction covers all
  files.
- Response per item: `changed: bool`, `before`/`after` of the clause state.

## Exports: `variant` argument

- `export_bom`: passes `--variant <name>` to `kicad-cli sch export bom`.
- `export_position_file`: passes `--variant <name>` to `kicad-cli pcb export
  pos`. kicad-cli reads the **board's** variant data (finding 6), which only
  KiCad's "Update PCB from Schematic" refreshes. So before exporting, the
  tool compares, on the **same board bytes it exports**, the board's variant
  state with the schematic resolver's:
  - the top-level `(variants (variant (name X)))` must list X;
  - for every footprint whose `(path …)` maps to a resolver row of the
    current project, the board's effective DNP for X (footprint base `dnp`
    overlaid with its `(variant (name X) (dnp …))` clause) must equal the
    resolver's DNP for that reference;
  - footprints without a `(path …)` (no schematic symbol, e.g. mounting
    holes H1–H4 on `ampel`) are not compared: their state comes from the
    board alone, and they are listed in the response as `board_only`.
    Footprints whose `(path …)` points to a symbol that no longer exists are
    listed as `unmatched_path` with the hint "run Update PCB from
    Schematic"; neither list blocks the export;
  - every reference the resolver says is fitted in X must exist on the
    board, except references whose resolved `on_board` or `in_pos_files` is
    `no` (never on the board or never in a position file).
  Any difference is `plan_blocked` listing the references and "run Update
  PCB from Schematic in KiCad and save". This prevents a stale or silent
  default-variant position file. (Board-side field overrides do not affect
  the position file and are not compared.)
- `export_manufacturing_package` with `variant`:
  - BOM: `--variant` to `sch export bom` (generic and JLCPCB paths).
  - Generic positions (`export_generic_positions`, manufacturing.rs:516):
    the DNP filter today uses the netlist's base `dnp`
    (`pcb_sync::linked_netlist_components`), and `sch export netlist
    --variant` does not change it (finding 2b). With a variant, the filter
    uses the resolver's DNP set for that variant instead; `pcb export pos`
    gets `--variant` and the board check above.
  - JLCPCB path: the snapshot is the whole board text KiCad serializes
    itself (`save_document_to_string_in`, jlcpcb_midpoints.rs:28), staged
    as a `.kicad_pcb` (manufacturing.rs:209) and exported by kicad-cli
    (`export_jlcpcb_cpl`, manufacturing.rs:640). So the board check runs on
    `snapshot.contents`, and `pcb export pos` on the staged snapshot gets
    `--variant X` next to `--exclude-dnp`; a base-DNP part that is fitted in
    X therefore stays in the CPL. Precondition P2 confirmed that the
    `(variants …)` block and the footprint clauses are in the IPC string
    (KiCad 10.0.8). If a snapshot nevertheless lacks a `(variants …)` entry
    for the requested name, the JLCPCB path refuses the `variant`
    (`plan_blocked`) instead of guessing.
  - The BOM-vs-CPL designator cross-check (`jlcpcb_designator_mismatch`)
    runs on the variant BOM and the variant CPL.
  - The manifest records the variant name.
- Without `variant`, every export behaves exactly as today (default variant).
- Output file names are not changed by the tool; the caller picks
  `output`/`output_dir`.

## GUI experiment (KiCad 10.0.8, 12.12.2026)

Done by the user in eeschema/pcbnew on copies; originals untouched. The saved
files become test fixtures (GUI-authored goldens).

1. `ecc83-pp`: created `Lite` (description "Testbeschreibung") and `Full`;
   on R1 in `Lite` set Value `22k` and all five attributes. Result:

   `.kicad_pro`:
   ```json
   "schematic": { …, "variants": [
       { "name": "Full" },
       { "description": "Testbeschreibung", "name": "Lite" }
   ] }
   ```
   Sorted by name (created in the order Lite, Full); an empty description is
   omitted; object keys alphabetical (KiCad's JSON writer).

   `.kicad_sch` (R1's instance row):
   ```
   (variant
       (name "Lite")
       (dnp yes)
       (exclude_from_sim yes)
       (in_bom no)
       (on_board no)
       (in_pos_files no)
       (field
           (name "Value")
           (value "22k")
       )
   )
   ```
   Token order: `name, dnp, exclude_from_sim, in_bom, on_board,
   in_pos_files, field…`. `Full` (no overrides) has **no clause at all**.
2. Cleared the five attributes, set Value `1.5k` (base is `1.5K`): the
   attribute tokens disappear; the field override stays (`1.5k` ≠ `1.5K`,
   compared case-sensitively). KiCad writes **only what differs from the
   base**. Golden `lite-1.5k.*` (recaptured: base → Lite, Value `1.5k`).
3. Set Value back to `1.5K`: the **whole clause is removed**
   (golden `lite-reset.*`, R1's row identical to `base`).
4. `sensor` (has a board): created `SEITE`, D1 DNP, Update PCB, saved both.
   - `.kicad_sch`: `(variant (name "SEITE") (dnp yes))` in D1's row.
   - `.kicad_pro`: `"variants": [{"name": "SEITE"}]`.
   - `.kicad_pcb`: board-level block after `(setup …)`:
     `(variants (variant (name "SEITE")))`; per footprint, after the pads
     and before `(embedded_fonts …)`: `(variant (name "SEITE") (dnp yes))`.
     Footprints without a difference get no clause.
   - Side finding: the real `sensor_pcb` board lacks R6, U2, D1, D2, C2 and
     U3 (the variant-only parts); Update PCB added them. Variant position
     files for that project need those footprints placed first.

Consequences for this design:

- The `.kicad_pro` registry is `schematic.variants: [{name, description?}]`,
  sorted by name. The fixture's top-level `"variants": ["Lite"]` is wrong;
  the fixture and its README are corrected, and `list_variants` reports a
  top-level key as `legacy_registry_location` (read, never written).
- Konnect normalizes like KiCad: a token equal to the base is not written; a
  clause left with only its name is removed; new clauses use KiCad's token
  order and multi-line layout. Then a file written by Konnect and the same
  edit done in the GUI produce the same clause bytes (tested against the GUI
  goldens).

## Acceptance (from the task, refined)

1. Fixture `ecc83-pp`: create a variant, set DNP and a Value override;
   `kicad-cli sch export bom --variant <name>` equals the expected golden CSV;
   the default BOM is unchanged.
2. Rename and delete leave no orphan clause and no orphan registry entry;
   `list_variants` then reports no diagnostics.
3. Refused with files byte-identical: unknown clause tokens anywhere in the
   hierarchy (all write tools); unknown references and unknown variants in
   `set_variant_component_state` and the exports; invalid names in
   `create_variant`/`edit_variant`; case-only mismatches in every tool.
   Idempotent no-ops (success, `written: false`): `delete_variant` of a
   name absent in every spelling, `edit_variant` retry (`name` gone,
   `new_name` present), `create_variant` of an existing name with the same
   or no description (a different description is `plan_blocked`).
4. KiCad GUI 10.0.8: created variants appear in the variant selector; DNP
   marks show per variant (manual check by the user, recorded in the PR).
5. End-to-end on a copy of `sensor_pcb`: create SEITE, OBEN_THT, OBEN_SMD per
   the table; the variant BOMs (`--exclude-dnp`) contain exactly
   - SEITE: J1, Q1, R1–R5, C1, U1
   - OBEN_THT: J1, Q1, R1–R6, C1, C2, D1, U2
   - OBEN_SMD: J1, Q1, R1–R6, C1, C2, D2, U3
6. ERC result unchanged by the clauses (same violations before and after).
7. `export_position_file` with a variant the board does not know, or whose
   per-footprint DNP is stale after `set_variant_component_state`, is
   refused; after GUI "Update PCB" it exports the variant's positions.
   `export_manufacturing_package` (generic) with a variant whose DNP differs
   from the base leaves the variant's DNP parts out of the positions.
7a. Hierarchy with a sheet used twice: setting DNP by the reference of one
   instance changes only that instance path's row; a duplicate annotation
   is refused as `ambiguous_target`; a sheet shared with another project
   keeps that project's rows untouched (handler-level, not only parser).
7b. Case: an export with `variant: "lite"` when only `Lite` exists is
   refused naming `Lite`; creating `lite` next to `Lite` is refused.
7c. Without kicad-cli every write tool refuses; nothing is written.
8. Editor lock on the root sheet, any sheet or the `.kicad_pro`, including
   a lock that appears during verification: `conflict`, nothing written.
8a. JLCPCB package with a variant where a base-DNP part is fitted: the part
   is in the CPL and the BOM, and the cross-check passes.
8b. A board with a board-only footprint (mounting hole) exports a variant
   position file; the hole is reported as `board_only`, not refused. A
   footprint whose path points to a deleted symbol is reported as
   `unmatched_path`.
9. A prospective kicad-cli load failure (fault injection: a staged token
   kicad-cli rejects) writes nothing.
10. Docs updated: tool descriptions, `tool-directory.md` (+ `cargo xtask
    fix-doc-counts`), `docs/API_MIGRATIONS.md`, skills `kicad-schematic` and
    `kicad-manufacture` (BOM per variant), fixture README.

## Tests

GUI goldens (KiCad's demo, safe to commit):
`crates/konnect-sexp/tests/fixtures/variants/gui-10.0.8/` with `base.*`
(no variants), `lite-full.*` (step 1), `lite-1.5k.*` (step 2, to be
recaptured) and `lite-reset.*` (step 3). `base.kicad_sch` is the KiCad 9
fixture (LF), the goldens are KiCad 10 files (CRLF): the writer tests
compare the produced clause text with the golden clause after line-ending
normalization, and compare `.kicad_pro` only as parsed `schematic.variants`
(`base.kicad_pro` is the original fixture minus the top-level key, not
GUI-saved).
The `sensor` project is the user's own design: its GUI result and the
end-to-end run stay local (outside the repo); the PR reports the outcome
only.

- `konnect-sexp`: parser unit tests on the fixture, on the 10.0.8 re-saved
  fixture (multi-line clause), on a hierarchical/reused-sheet fixture, and
  property-style round trips (insert/remove/rename leaves all other bytes).
- `konnect-core`: handler tests per tool, refusal paths first (lock,
  unknown names, collisions, unknown tokens, ambiguous references), then
  success paths; batch outcome tests; transaction conflict test (a sheet
  changed between read and commit).
- `#[ignore]` kicad-cli tests (run locally here): fixture BOM goldens per
  variant; sensor end-to-end BOM lists; ERC before/after; staged-load fault
  injection.
- Router tests pick up the new toolset (counts, uniqueness, schema parameter
  usage, `invalid_argument` on `{}`).

## Review log

Round 1 (independent subagent, 12.12.2026): 13 findings, all accepted.

| # | Finding | Disposition |
|---|---|---|
| 1 | `lite-cleared` golden was the step-3 state | Renamed `lite-reset`; step-2 golden `lite-1.5k` to be recaptured in the GUI |
| 2 | `--variant` is case-sensitive | Verified (clause `lite` vs registry `Lite`); exact matching, case-only collisions refused |
| 3 | netlist `--variant` does not change DNP | Verified by reviewer; generic positions filter on the resolver's variant DNP set |
| 4 | name-only board check misses stale DNP | Per-footprint DNP comparison on the exported board bytes; JLCPCB snapshot rule |
| 5 | lock check only on targets | Lock check on root, all sheets and `.kicad_pro` before planning |
| 6 | sheets outside project root | Refused up front |
| 7 | unverified write reported as success | kicad-cli required; staged BOM compared with resolver; staged bytes == committed bytes |
| 8 | rename on unknown tokens writes unloadable file | Every write refused while unknown tokens exist |
| 9 | `in_bom` acts on 10.0.8 | Findings and diagnostics updated; still not writable (scope) |
| 10 | parser filter changes field-edit guard | Parser returns all projects; guard unchanged |
| 11 | mixed line endings, KiCad 9 base | Line ending of enclosing `(path`; normalized comparison |
| 12 | naming, units, foreign rows, `collect_sheets` | Rationale for `edit_variant`; units defined; foreign rows untouched; API change noted |
| 13 | no reused-sheet acceptance item | Acceptance 7a |

Round 2 (same reviewer): 2 major, 6 minor, all accepted.

| # | Finding | Disposition |
|---|---|---|
| N1 | JLCPCB snapshot is full KiCad board text | Verified (jlcpcb_midpoints.rs:28, manufacturing.rs:209/640); board check on snapshot, `--variant` to staged export; precondition P2 confirmed 12.12.2026 |
| N2 | lock check too early | Full lock check repeated right before commit; test with lock appearing during verification |
| N3 | `${DNP}` localized | Non-empty = DNP; `--group-by ""` explicit |
| N4 | only Value verified | All touched fields in `--fields` |
| N5 | `on_board no` parts refused | Excluded from the board-presence check |
| N6 | typo looks like success; collisions block their fix | Case-only mismatch is `invalid_argument`; rename/delete that resolves a collision allowed |
| N7 | acceptance out of sync | Acceptance 3 and 8 rewritten, 8a added |
| N8 | create/delete verification overstated | Per-tool statement of what the kicad-cli check proves |
| 1 | step-2 golden missing | Listed as precondition P1 |

Round 3 (same reviewer): 1 major, 2 minor, all accepted.

| # | Finding | Disposition |
|---|---|---|
| R3-1 | board-only footprints would block variant exports | Compared only when `(path)` maps to a resolver row; others reported `board_only`; acceptance 8b |
| R3-2 | acceptance 3 vs `create_variant` description rule | Acceptance 3 reworded |
| R3-3 | no-op without kicad-cli unclear | No-op decided before verification; succeeds without kicad-cli |

Round 4 (same reviewer): no valid unresolved findings. Optional points taken:
board-check bullets split, acceptance 8b moved after 8a, footprints with a
stale `(path)` reported as `unmatched_path` instead of `board_only`.

## Deviations found during implementation (13.12.2026)

| Concept said | Implemented | Why |
|---|---|---|
| hierarchy via `sch_project_netlist::collect_sheets` | `sch_hierarchy::instances::reference_sources` | It already returns project name, project file and each document with its instance paths, which is what the resolver needs |
| missing kicad-cli → `kicad_cli_unavailable` | `editor_unavailable` naming `kicad-cli` | Reuses an existing `ToolErrorKind`; no new error code in the public contract |
| correct the legacy fixture's registry location | legacy fixture kept, test renamed to `project_file_keeps_the_legacy_registry_location`; the GUI golden carries `schematic.variants` | The legacy file is the reader's backwards-compatibility case |
| staged BOM compared row by row | `#`-references (power symbols, flags) excluded from the comparison | kicad-cli 10.0.8 leaves them out of every BOM, even with `in_bom yes` |
| variant position export | `--variant X` always together with `--exclude-dnp` | A variant DNP part must not appear in the placement file |
| verification BOM with explicit `--group-by ""` | kicad-cli's default (no `--group-by`) | 10.0.8 already writes one row per reference without it; if a future version grouped rows, the check would refuse the write, never accept a wrong one |
| `sch_field_edit` moved onto the shared parser | not moved | Out of this change's risk budget; follow-up |
| duplicate annotation: same instance path and unit | same unit number anywhere in the hierarchy, or different lib_ids | Units of one symbol may sit on different sheets; two rows with one unit number are always two symbols (found in the independent code review) |

Known limits (independent code review, 13.12.2026):

- Sheet-level `dnp`/`in_bom`/`on_board` on a sheet symbol are not folded into
  the resolver. A DNP sheet makes the staged BOM check refuse writes (safe),
  but `list_variants` reports its parts as fitted. Follow-up.
- A touched field whose name contains `,`, `$`, `{` or `}` cannot be named in
  a kicad-cli `--fields` list; it is left out of the staged comparison (the
  other checks still run).
