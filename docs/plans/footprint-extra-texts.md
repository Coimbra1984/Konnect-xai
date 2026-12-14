# Plan: keep, list and optionally remove extra footprint texts on a library refresh

Issue: Coimbra1984/Konnect-xai#8. Base: `main` @ bf13e5f.

## 1. Problem, corrected

The issue says `update_footprints_from_library` keeps every text the library
lacks. It does the opposite: it deletes them and does not say so.

- **Konnect:** `build_updated_instance` rebuilds `definition.items` from the
  library and carries over only instance-only `Field` items. A probe on
  bf13e5f with a converged footprint plus one extra `BoardText "REF**"` gave
  texts before `["${REFERENCE}", "REF**"]`, after `["${REFERENCE}"]`, and
  `changed_domains: [graphics]`. Nothing names the text.
- **KiCad 10.0.8:** `FOOTPRINT::Deserialize` (`pcbnew/footprint.cpp`) calls
  `GraphicalItems().clear()` and adds only the items it was sent, so an item
  Konnect leaves out is gone.
- **KiCad's own dialog** keeps extra texts; "Remove text items which are not in
  library footprint" is off by default (`dialog_exchange_footprints.cpp`,
  `PCB_EDIT_FRAME::ExchangeFootprint`).

So a text someone added to a placed footprint on purpose is lost in a refresh,
and the stray `REF**` texts of the issue can be removed only as an unreported
side effect. The motivating board has 22 footprints with a stray `REF**` on
silkscreen and the same 22 with a stray copy of the value text on a fab layer.
The libraries define neither as user text.

**Decision (user, 2026-12-14):** behave like KiCad. Keep by default, remove on
request, list both. This replaces the issue's acceptance item "without the
option, behaviour is unchanged", which rested on the wrong premise.

## 2. Scope

1. `update_footprints_from_library`: new boolean `remove_extra_texts`, default
   `false`; new response lists `extra_texts`, `reset_texts` and
   `texts_not_evaluated`.
2. `audit_manufacturing`: a finding for visible `REF**` placeholders on a
   silkscreen layer, because DRC reports them only when they collide.

No new tool, no change to tool counts.

Out of scope:

- Custom fields the library lacks stay preserved, also with the option. KiCad's
  checkbox deletes them too; the issue asks for fields to stay unchanged, and
  here they carry schematic data (`Konnect:schematic_fields`). Documented.
- Text boxes and other non-text graphics the library lacks are still replaced
  by the library's, as in KiCad's dialog.
- A library text that was moved, restyled or reworded on the board is still
  reset to the library version, as today. KiCad keeps such edits unless its
  reset boxes are ticked. Changing that is not part of this issue, but the
  reset is now reported (`reset_texts`) when it changes content, layer or
  position. A change of style alone (size, stroke, angle) is reset as before
  and shows only as a `graphics` change.
- Legacy `%R` / `%V` in old project libraries. KiCad converts them on load,
  Konnect sends them literally. Existing behaviour; the KiCad 10 libraries
  contain none.
- Removing a single text without refreshing the footprint (issue #2).

## 3. Which texts are extra

Compare the `BoardText` items of the placed footprint with the `BoardText`
items of the rebuilt one. Both are then in absolute board coordinates, flipped
and mirrored for the side. Each library text can account for at most one board
text.

A board text **is** the library's text when, in this order,

1. both are equal after `normalized_layer_text` (untouched),
2. they have the same layer and content (moved or restyled on the board),
3. they have the same layer and position, within 1 µm in x and y (reworded), or
4. they have the same content on different layers (layer changed).

All candidate pairs are sorted by (rule number, squared distance, board index,
library index) and taken greedily, so a later rule only sees texts the earlier
ones left over. Board texts left over at the end are extra.

Rule 4 is needed for the ordinary refresh: when the library moves "PIN1" from
silkscreen to fab, the old silkscreen text must go. A stray copy next to an
intact library text is still extra, because rules 1 and 2 use up the library
text first.

A matched text is listed in `reset_texts` when the refresh changes its content,
its layer, or its position by more than 1 µm.

Why not KiCad's rule: `matchItemsBySimilarity` pairs any two texts whose score
is above zero, which most texts with a common letter reach. If a user deleted
`${REFERENCE}`, KiCad pairs the stray `REF**` with it, and the stray text is
then neither removed as extra nor kept. Here it stays in the list, unless it
sits exactly at the position of the missing library text (rule 3, reported as
reset).

Consequences:

- A library text that the library both reworded and moved leaves the old text
  on the board as extra: kept by default and listed. The same holds if the
  library reworded it and it was moved on the board.
- A second copy of a library text is extra; the copy closest to the library
  position is taken as the original.
- Repeated refreshes against an unchanged library add nothing.
- A text item that cannot be decoded, or that lacks its text or position
  message, makes the plan a conflict (`footprint_update_conflict`) before any
  write. An empty string is valid content.

## 4. Behaviour

| `remove_extra_texts` | extra text | `changed_domains` |
|---|---|---|
| `false` (default) | carried into the update byte for byte, same UUID | not changed by it |
| `true` | left out of the update | `graphics` |

A footprint that matches its library except for an extra text is now `noop` by
default; before it was `ready` and the text disappeared. (Parts placed in the
KiCad GUI can still show a `graphics` change for another, existing reason:
KiCad loads footprint texts with `keep_upright`, Konnect builds them without.)

Kept texts are added after the back-side mirroring loop, as
`merge_custom_properties` does with fields, so they are not mirrored twice.

New response fields, filled in every plan response including `conflict`:

```json
"extra_texts": [
  { "reference": "D1", "text": "REF**", "layer": "F.SilkS",
    "uuid": "095c25ef-…", "x_mm": 87.0, "y_mm": 69.4, "action": "remove" } ],
"reset_texts": [
  { "reference": "J2", "text": "A+ 3V3", "layer": "F.SilkS", "uuid": "…",
    "x_mm": 10.0, "y_mm": 20.0,
    "library_text": "ANODE", "library_layer": "F.SilkS",
    "library_x_mm": 10.0, "library_y_mm": 20.0 } ],
"texts_not_evaluated": [
  { "reference": "J1", "uuid": "…", "reason": "unsupported_library_footprint" } ]
```

- `action` is `keep` or `remove`. The top-level `status` says whether it was
  planned or applied; on `conflict` nothing happened.
- The lists cover every selected, linked footprint that could be evaluated,
  changed or not, sorted by reference, layer, text and UUID.
- `texts_not_evaluated` has one entry for every selected, linked footprint for
  which no comparison was made, with the code of the diagnostic as `reason`.
  `reference` and `uuid` are `null` when the footprint message itself could not
  be decoded (`invalid_board_footprint`). Unlinked footprints are counted in
  `skipped_unlinked`. Without this list an empty list would look like "no stray
  texts". One unsupported footprint turns the whole plan into a conflict (the
  motivating board has a USB-C receptacle with `pad_prop_mechanical` pads), so
  the lists must survive a conflict to be useful.
- When KiCad could not be read at all (`preflight_conflict`), the three fields
  are `null`, not empty.
- A layer KiCad reports that Konnect has no name for is listed as
  `unknown:<number>`.

- `remove_extra_texts` must be a boolean, otherwise `invalid_argument`.
- It is part of `UpdateFilters`, which is hashed into `plan_revision`. A
  revision reviewed with one setting cannot be applied with the other.
- Transaction, undo, refusals and loss diagnostics do not change: one commit,
  one undo step.
- The existing readback (`verify_footprint_layer_readback`) compares the exact
  multiset of texts per sent footprint, ignoring UUID and lock. New: after the
  commit, each footprint that was sent is looked up by its own UUID, and within
  it the kept and removed texts are compared as counts per (text UUID,
  normalized content, locked yes/no). Child UUIDs are not searched board-wide,
  because real boards can contain duplicates. The expectation is built before
  the commit. A difference is the existing committed-but-uncertain outcome (`ipc_outcome_unknown`).

### Audit finding

`audit_manufacturing` reads the saved board. For every footprint it reports
visible placeholder text on `F.SilkS` or `B.SilkS`: the content `REF**` in an
`fp_text user`, `fp_text reference` or the `Reference` property, and
`${REFERENCE}` in an `fp_text user` if the footprint's reference is `REF**`.
One finding per text, severity `warning`, category `dfm`, `component` = the
reference, with the text's UUID and position in the message, because `REF**`
may be the reference of several footprints.

- `fp_text user "REF**"`: recommend a dry run of
  `update_footprints_from_library`; if the text is listed in `extra_texts`,
  apply with `remove_extra_texts: true`; if it is in `reset_texts`, a plain
  apply replaces it; if the footprint is unlinked or in `texts_not_evaluated`,
  it could not be compared; otherwise the library itself defines it (the stock
  `SW_Push_1TS009xxxx` does). With duplicate references elsewhere on the board,
  select with `references` (`library_ids` alone does not lift that conflict).
- Otherwise: assign a reference or hide the text.

Visibility uses `text_hidden` from `pcb_components.rs`.
`placeholder_silkscreen_text` is added to the list of performed checks.
`run_design_review` includes this audit, so such a board now gets "NEEDS
ATTENTION"; that goes into the migration notes.

## 5. Tests (written first)

Planner and rebuild:

- default keeps an extra text byte for byte, reports `keep`, stays `noop`;
- the option removes it, reports `remove`, changes only `graphics`; library
  text, fields, pads with nets, position, rotation and side are equal;
- an extra text is kept while another domain changes in the same refresh;
- front and back side at 0, 37, 90, 180 and 270 degrees: a converged footprint
  has no extra texts;
- moved library text (same content): not extra, no duplicate;
- reworded text at the library position: not extra, listed as reset;
- same content on another layer: extra if the library text is also present,
  otherwise matched and listed as reset;
- library changes a text's layer; its wording; wording and position; library
  deletes a text;
- several identical library texts on one layer, and an exact duplicate at the
  same position;
- a kept text on a back-side footprint is sent unchanged, not mirrored again;
- two refreshes in a row with a kept text and another change: same count, same
  UUID;
- second copy on the same layer: exactly one extra, the farther one;
- `REF**` with the library text missing on the board: extra at a different
  position, reset at the same position;
- custom fields survive with the option;
- undecodable text or missing text message: conflict, nothing prepared; empty
  string: kept;
- one unsupported footprint plus one with a stray text: conflict, the stray
  text is listed, the other is in `texts_not_evaluated` with its reason; an
  undecodable footprint message: an entry with `null` reference;
- non-boolean option: `invalid_argument`; the option changes the revision.

Served, against the stateful IPC double:

- dry run lists and opens no commit;
- apply with the option: one commit, one `UpdateItems`, text gone, following
  dry run `noop` with an empty list;
- apply with the default on a footprint with another change: text still there;
- a revision from a dry run without the option is refused with it;
- KiCad keeps a text that was to be removed, drops a kept one, gives it a
  new UUID or loses its lock: committed but uncertain outcome.

Unit test of the check itself, because the IPC double holds one footprint: a
footprint that was not selected shares the removed text's UUID: success.

Audit: stray user text, `Reference` property `REF**`, `${REFERENCE}` with a
hidden `REF**` reference, hidden, fab layer, clean board, and the
warning count of `run_design_review`, from which the verdict follows.

Negative controls: break each matching rule, the carry-over, each of the three
lists, the revision input, the check after the commit (UUID, lock, scope) and
the audit finding in turn; a test must fail each time.

## 6. Acceptance on KiCad 10.0.8

On a copy of the motivating board, opened by the user:

1. The unfiltered default dry run reports a conflict for the USB-C receptacle,
   names it in `texts_not_evaluated`, still lists exactly 44 extra texts
   (22 `REF**` on silkscreen, 22 value texts on fab layers) and changes
   nothing. The expected set is derived from the board file and the
   `.kicad_mod` files by an independent script.
2. Dry run and apply with the option, selected by `library_ids`.
3. Compare before and after over IPC: these texts are gone; `${REFERENCE}`
   texts, fields, pads, nets, placements and tracks are unchanged.
4. One Ctrl+Z restores everything.
5. Default apply on a footprint with a real library change keeps the extra
   text, also one with bold, left-justified, knockout, multi-line or
   custom-font style. Kept
   texts enter the exact comparison after the commit, so a round-trip
   difference in KiCad's API would show here as a false uncertain outcome.
6. DRC: no new violations.

Result (2026-12-14, KiCad 10.0.8, copy of the board as it was before the stray
texts were cleaned up, plus seven styled texts added to the file beforehand):

- Step 1: the listed texts equal the independently derived set (44 + 7 = 51);
  26 footprints in `texts_not_evaluated`, because besides the USB-C receptacle
  25 stock footprints have a `Datasheet` property with `(unlocked yes)`; board
  unchanged.
- Step 5: default apply to 21 footprints with a library change: all 51 texts
  identical including UUID (bold, left-justified, knockout, multi-line, custom
  font, back side), no uncertain outcome.
- Steps 2 and 3: apply with the option to 22 footprints removed exactly the 51
  texts. Nothing outside footprints changed, nor did fields, pads, nets or
  placements. Some SOT-89 outlines were rewritten by the rebuild with the same
  shape (stroke type `default` to `solid`, rectangle corners).
- Step 4: one Ctrl+Z; the live board is byte-identical to the state before.
- Step 6: 65 DRC findings after, 74 before; no type increased.
- Not covered live: a locked extra text (covered by the IPC double only).

## 7. Documentation

Tool schema and description, `tool-directory.md`, skills `kicad-library` and
`kicad-pcb`, and `docs/API_MIGRATIONS.md`: the default changed from silently
removing extra texts to keeping and listing them, resets are listed, and the
manufacturing audit has a new finding.

## 8. Review

Round 1 (separate subagent): one blocker (lists empty on conflict), two major
findings (library layer change left stale text; resets unreported), seven minor
ones. All adopted, except normalising `%R`/`%V`, which is listed as out of
scope.

Round 2: no blocker or major finding, implementation released. Six minor
findings, all adopted: the check after the commit is scoped to the sent
footprint, `texts_not_evaluated` carries UUID and reason, restyling is
described honestly, more negative controls, two test descriptions, audit
advice for duplicate references.

Code review (separate subagent): no blocker or major finding. Adopted: audit
advice for duplicate references and for texts outside `extra_texts`, the served
audit description, documentation of matching rules 3 and 4, more audit tests.
