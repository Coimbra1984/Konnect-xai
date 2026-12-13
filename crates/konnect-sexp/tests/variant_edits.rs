//! Clause edit planning (docs/plans/issue-design-variants.md,
//! `set_variant_component_state`): KiCad's normalization and byte discipline,
//! checked against the KiCad 10.0.8 GUI goldens.

use konnect_sexp::apply_edits;
use konnect_sexp::variants::{
    plan_clause_state, scan_schematic_variants, ClauseFlag, ClauseState, DnpChange, StateChange,
};
use std::path::PathBuf;

fn golden(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/variants/gui-10.0.8")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

/// R1's row text after applying `change` for `variant` to `source`, plus the
/// plan's before/after states. Asserts that no byte outside the row changed.
fn edit_r1(source: &str, variant: &str, change: StateChange) -> (String, ClauseState, ClauseState) {
    let scan = scan_schematic_variants(source).unwrap();
    let (symbol, row) = scan
        .symbols
        .iter()
        .flat_map(|symbol| symbol.rows.iter().map(move |row| (symbol, row)))
        .find(|(_, row)| row.reference == "R1")
        .unwrap();
    let plan = plan_clause_state(row, symbol, variant, &change);
    let edited = apply_edits(source.to_owned(), plan.edits);
    let tail = source.len() - row.span.1;
    assert_eq!(
        &edited[..row.span.0],
        &source[..row.span.0],
        "bytes before the row"
    );
    assert_eq!(
        &edited[edited.len() - tail..],
        &source[row.span.1..],
        "bytes after the row"
    );
    let row_text = edited[row.span.0..edited.len() - tail].to_owned();
    (row_text, plan.before, plan.after)
}

fn r1_row(source: &str) -> String {
    let scan = scan_schematic_variants(source).unwrap();
    let row = scan
        .symbols
        .iter()
        .flat_map(|symbol| &symbol.rows)
        .find(|row| row.reference == "R1")
        .unwrap();
    source[row.span.0..row.span.1].to_owned()
}

fn fields(pairs: &[(&str, Option<&str>)]) -> StateChange {
    StateChange {
        dnp: DnpChange::Keep,
        fields: pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.map(str::to_owned)))
            .collect(),
    }
}

fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[test]
fn new_field_override_matches_gui_step_2() {
    let (row, before, after) = edit_r1(
        &golden("base.kicad_sch"),
        "Lite",
        fields(&[("Value", Some("1.5k"))]),
    );
    assert_eq!(row, lf(&r1_row(&golden("lite-1.5k.kicad_sch"))));
    assert!(!before.exists);
    assert!(after.exists);
    assert_eq!(after.fields, [("Value".to_owned(), "1.5k".to_owned())]);
}

#[test]
fn override_equal_to_base_removes_the_clause_like_gui_step_3() {
    let source = golden("lite-1.5k.kicad_sch");
    let reset = r1_row(&golden("lite-reset.kicad_sch"));
    for change in [
        fields(&[("Value", Some("1.5K"))]),
        fields(&[("Value", None)]),
    ] {
        let (row, before, after) = edit_r1(&source, "Lite", change);
        assert_eq!(row, reset);
        assert!(before.exists && !after.exists);
    }
}

#[test]
fn base_comparison_is_case_sensitive() {
    let source = golden("base.kicad_sch");
    let (row, _, after) = edit_r1(&source, "Lite", fields(&[("Value", Some("1.5K"))]));
    assert_eq!(row, r1_row(&source), "equal to base: nothing written");
    assert!(!after.exists);
}

#[test]
fn replacing_a_field_value_touches_only_the_value_string() {
    let source = golden("lite-1.5k.kicad_sch");
    let (row, _, after) = edit_r1(&source, "Lite", fields(&[("Value", Some("22k"))]));
    assert_eq!(row, r1_row(&source).replace("\"1.5k\"", "\"22k\""));
    assert_eq!(after.fields, [("Value".to_owned(), "22k".to_owned())]);
}

#[test]
fn dnp_is_inserted_after_the_name_in_kicad_order() {
    let source = golden("lite-1.5k.kicad_sch");
    let change = StateChange {
        dnp: DnpChange::Set(true),
        fields: Vec::new(),
    };
    let (row, _, after) = edit_r1(&source, "Lite", change);
    let expected = r1_row(&source).replace(
        "(name \"Lite\")\r\n",
        "(name \"Lite\")\r\n\t\t\t\t\t\t(dnp yes)\r\n",
    );
    assert_eq!(row, expected);
    assert_eq!(after.flags, [(ClauseFlag::Dnp, true)]);
}

/// Clearing dnp and the field keeps the GUI-written tokens the tool does not
/// write, byte for byte, and with them the clause.
#[test]
fn unwritten_tokens_keep_the_clause_alive() {
    let source = golden("lite-full.kicad_sch");
    let change = StateChange {
        dnp: DnpChange::Inherit,
        fields: vec![("Value".into(), None)],
    };
    let (row, before, after) = edit_r1(&source, "Lite", change);
    let original = r1_row(&source);
    let expected = original
        .replace("\r\n\t\t\t\t\t\t(dnp yes)", "")
        .replace(
            "\r\n\t\t\t\t\t\t(field\r\n\t\t\t\t\t\t\t(name \"Value\")\r\n\t\t\t\t\t\t\t(value \"22k\")\r\n\t\t\t\t\t\t)",
            "",
        );
    assert_ne!(expected, original);
    assert_eq!(row, expected);
    assert_eq!(before.flags.len(), 5);
    assert_eq!(after.flags.len(), 4);
    assert!(after.fields.is_empty() && after.exists);
}

#[test]
fn dnp_normalizes_against_the_base() {
    let base = golden("base.kicad_sch");
    // Fitted part: "no" writes nothing, "yes" writes a clause.
    for (dnp, written) in [(false, false), (true, true)] {
        let change = StateChange {
            dnp: DnpChange::Set(dnp),
            fields: Vec::new(),
        };
        let (row, _, after) = edit_r1(&base, "Lite", change);
        assert_eq!(row != r1_row(&base), written, "dnp {dnp}");
        assert_eq!(after.exists, written);
    }
    // A stale (dnp no) on a fitted part is removed by "no".
    let stale = golden("lite-1.5k.kicad_sch").replace(
        "(name \"Lite\")\r\n",
        "(name \"Lite\")\r\n\t\t\t\t\t\t(dnp no)\r\n",
    );
    let change = StateChange {
        dnp: DnpChange::Set(false),
        fields: Vec::new(),
    };
    let (row, before, after) = edit_r1(&stale, "Lite", change);
    assert_eq!(row, r1_row(&golden("lite-1.5k.kicad_sch")));
    assert_eq!(before.flags, [(ClauseFlag::Dnp, false)]);
    assert!(after.flags.is_empty());
}

#[test]
fn base_dnp_part_can_be_fitted_in_a_variant() {
    let source = golden("base.kicad_sch").replacen(
        "(dnp no)\n\t\t(uuid \"00000000-0000-0000-0000-00004549f38a\")",
        "(dnp yes)\n\t\t(uuid \"00000000-0000-0000-0000-00004549f38a\")",
        1,
    );
    assert_ne!(source, golden("base.kicad_sch"), "R1 made base-DNP");
    let change = StateChange {
        dnp: DnpChange::Set(false),
        fields: Vec::new(),
    };
    let (row, _, after) = edit_r1(&source, "Lite", change);
    assert!(
        row.contains("(variant\n\t\t\t\t\t\t(name \"Lite\")\n\t\t\t\t\t\t(dnp no)\n\t\t\t\t\t)")
    );
    assert_eq!(after.flags, [(ClauseFlag::Dnp, false)]);
}

#[test]
fn other_variants_clauses_are_untouched() {
    let source = golden("lite-1.5k.kicad_sch");
    let (row, before, after) = edit_r1(&source, "Full", fields(&[("Value", Some("2k"))]));
    let original = r1_row(&source);
    assert!(row.starts_with(&original[..original.len() - "\r\n\t\t\t\t)".len()]));
    assert!(row.contains("(name \"Full\")"));
    assert!(!before.exists && after.exists);
}

#[test]
fn a_no_op_plans_no_edits() {
    let source = golden("lite-1.5k.kicad_sch");
    let scan = scan_schematic_variants(&source).unwrap();
    let symbol = scan
        .symbols
        .iter()
        .find(|symbol| symbol.rows.iter().any(|row| row.reference == "R1"))
        .unwrap();
    let plan = plan_clause_state(
        &symbol.rows[0],
        symbol,
        "Lite",
        &fields(&[("Value", Some("1.5k"))]),
    );
    assert!(plan.edits.is_empty());
    assert_eq!(plan.before, plan.after);
}
