# KiCad 10 native variant grammar — findings of record

Established empirically on KiCad 10.0.5 (2026-08-26), with `kicad-cli`
acceptance as the ground truth and the emitter format strings in
`_eeschema.dll` as the map. This fixture is the KiCad ecc83 demo with two
minimal, verified edits; the golden CSVs are real `kicad-cli sch export bom`
output over it.

## Where variant data lives

1. **`.kicad_pro`, `schematic.variants`** — an array of objects
   `[{"name": "Full"}, {"description": "…", "name": "Lite"}]`, sorted by
   name, `description` omitted when empty (KiCad 10.0.8 GUI, see
   `gui-10.0.8/`). **Correction (12.12.2026):** this fixture's top-level
   `"variants": ["Lite"]` was hand-authored and is *not* where KiCad keeps the
   registry; it is kept unchanged as the example of that legacy location,
   which Konnect reports (`legacy_registry_location`) and never writes.
   `kicad-cli` does not consult the registry: exports honor a schematic's
   variant clauses without it (verified). The GUI's variant selector does.

2. **`.kicad_sch`, per symbol placement** — inside each symbol's
   `(instances (project "…" (path "/uuid" (reference …) (unit …) …)))`
   block, after `(unit N)`:

   ```
   (variant (name "Lite")
       (dnp yes)
       (field (name "Value") (value "22k"))
   )
   ```

   Emitter sequence in `_eeschema.dll` confirms the shape:
   `(path %s (reference %s) (unit %d)` → `(variant (name %s)` →
   `(field (name %s) (value %s))`.

## What a variant clause can express (verified per token)

| Clause | Result |
|---|---|
| `(dnp yes)` | HONORED — `${DNP}` reports DNP under `--variant`, empty under default |
| `(field (name "Value") (value "22k"))` | HONORED — **arbitrary field overrides are native**; the exported Value changes per variant. MPN/LCSC-style overrides need no sidecar. |
| `(in_bom no)` | 10.0.5: no visible effect. **10.0.8: honored** — the part leaves that variant's BOM |
| `(exclude_from_sim …)`, `(on_board …)`, `(in_pos_files …)` | Written by the 10.0.8 GUI (`gui-10.0.8/lite-full.*`); effect on exports not adjudicated |
| `(exclude_from_bom yes)` | **Parse error** — "Failed to load schematic". The clause grammar is a strict token set, not a bag of symbol attributes |

## Behavioral notes for implementers

- **`kicad-cli --variant` never validates the name.** An undefined variant
  name silently exports the default (verified on a stock demo). Konnect's
  variant tools must do their own name validation against the project
  registry — the exporter will not catch a typo.
- The default variant is implicit and protected: eeschema carries distinct
  "Cannot copy/delete/rename the default variant" errors and a reserved-name
  check.
- A parse error from an unknown clause token means writes must be
  fixture-tested against `kicad-cli` acceptance before shipping — an invalid
  token bricks the schematic for every KiCad tool, not just variants.

## Fixture provenance

Base files are KiCad's own ecc83 demo (KiCad-authored serialization,
CRLF + tabs preserved). The two edits (the `"variants"` array; R1's variant
clause) were hand-authored and then adjudicated by `kicad-cli sch export bom`
— see the goldens:

- `bom_default.golden.csv` — no `--variant`: `R1, 1.5K, fitted`
- `bom_lite.golden.csv` — `--variant Lite`: `R1, 22k, DNP`

A GUI-authored re-save pass (open in eeschema, save) is still wanted to
confirm KiCad's own serialization of these clauses byte-for-byte; until
then, CLI acceptance is the standing evidence.

## KiCad 10.0.8 GUI goldens (`gui-10.0.8/`)

Saved by eeschema 10.0.8 on copies of this demo (12.12.2026), byte evidence
for Konnect's writer (`variant_parser.rs`, `variant_edits.rs`):

- `base.*` — this fixture without the clause and without the top-level key.
- `lite-full.*` — `Lite` (description "Testbeschreibung") and `Full`; R1 in
  `Lite`: Value `22k`, DNP and all four other attributes. KiCad writes the
  clause multi-line in the order `name, dnp, exclude_from_sim, in_bom,
  on_board, in_pos_files, field…`; `Full` has no overrides and no clause.
- `lite-1.5k.*` — R1 in `Lite`: only Value `1.5k` (base `1.5K`; the
  comparison is case-sensitive, so the override is kept).
- `lite-reset.*` — Value set back to `1.5K`: KiCad removes the whole clause.

The eeschema 10.0.8 parser accepts exactly `dnp, exclude_from_sim, field,
in_bom, in_pos_files, name, on_board` in a clause; variant names are matched
case-sensitively by `kicad-cli --variant`.
