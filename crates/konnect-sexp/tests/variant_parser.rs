//! Shared design-variant parser (docs/plans/issue-design-variants.md, "Data
//! model"), pinned against the KiCad 10.0.8 GUI goldens in
//! fixtures/variants/gui-10.0.8/.

use konnect_sexp::variants::{
    format_variant_clause, scan_schematic_variants, ClauseFlag, ClauseSpec, InstanceRow,
    VariantScan,
};
use std::path::PathBuf;

const R1_PATH: &str = "/28f865a0-4433-4a53-bbd7-b62f276848e4";
const R1_UUID: &str = "00000000-0000-0000-0000-00004549f38a";

fn golden(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/variants/gui-10.0.8")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn rows<'a>(scan: &'a VariantScan, reference: &str) -> Vec<&'a InstanceRow> {
    scan.symbols
        .iter()
        .flat_map(|symbol| symbol.rows.iter())
        .filter(|row| row.reference == reference)
        .collect()
}

fn r1(scan: &VariantScan) -> &InstanceRow {
    let found = rows(scan, "R1");
    assert_eq!(found.len(), 1, "R1 has one instance row");
    found[0]
}

#[test]
fn base_has_placed_symbols_and_no_clauses() {
    let source = golden("base.kicad_sch");
    let scan = scan_schematic_variants(&source).unwrap();
    // Library definitions under (lib_symbols …) are not placed symbols.
    assert!(scan.symbols.iter().all(|symbol| symbol.uuid.is_some()));
    assert!(!scan.symbols.is_empty());
    assert!(scan
        .symbols
        .iter()
        .flat_map(|symbol| &symbol.rows)
        .all(|row| row.clauses.is_empty()));

    let symbol = scan
        .symbols
        .iter()
        .find(|symbol| symbol.uuid.as_deref() == Some(R1_UUID))
        .unwrap();
    assert_eq!(symbol.lib_id, "ecc83-pp:R");
    assert_eq!(symbol.unit, Some(1));
    assert!(!symbol.base.dnp && symbol.base.in_bom && symbol.base.on_board);
    assert!(symbol.base.in_pos_files && !symbol.base.exclude_from_sim);
    assert_eq!(symbol.field("Value"), Some("1.5K"));
    assert_eq!(&source[symbol.span.0..symbol.span.0 + 7], "(symbol");

    let row = r1(&scan);
    assert_eq!(row.project, "ecc83-pp");
    assert_eq!(row.path, R1_PATH);
    assert_eq!(row.unit, Some(1));
    assert_eq!(row.path_indent, "\t\t\t\t");
    // base is the KiCad 9 fixture (LF); the GUI goldens are CRLF.
    assert_eq!(row.newline, "\n");
    assert!(source[..row.insert_at].ends_with("(unit 1)"));
    assert!(source[row.span.0..row.span.1].starts_with("(path \"/28f865a0"));
}

#[test]
fn gui_clause_with_every_token_is_read() {
    let source = golden("lite-full.kicad_sch");
    let scan = scan_schematic_variants(&source).unwrap();
    let row = r1(&scan);
    assert_eq!(row.clauses.len(), 1);
    let clause = &row.clauses[0];
    assert_eq!(clause.name, "Lite");
    assert_eq!(&source[clause.name_span.0..clause.name_span.1], "\"Lite\"");
    assert_eq!(clause.flag(ClauseFlag::Dnp), Some(true));
    assert_eq!(clause.flag(ClauseFlag::ExcludeFromSim), Some(true));
    assert_eq!(clause.flag(ClauseFlag::InBom), Some(false));
    assert_eq!(clause.flag(ClauseFlag::OnBoard), Some(false));
    assert_eq!(clause.flag(ClauseFlag::InPosFiles), Some(false));
    assert_eq!(clause.field("Value"), Some("22k"));
    assert!(clause.unknown_tokens().is_empty());
    let text = &source[clause.span.0..clause.span.1];
    assert!(text.starts_with("(variant") && text.ends_with(')'));
    // The removal range takes the clause's own line with it.
    assert!(source[clause.removal.0..clause.removal.1].starts_with("\r\n\t\t\t\t\t(variant"));
    // No other symbol carries a clause.
    let clauses: usize = scan
        .symbols
        .iter()
        .flat_map(|symbol| &symbol.rows)
        .map(|row| row.clauses.len())
        .sum();
    assert_eq!(clauses, 1);
}

#[test]
fn field_only_clause_is_read() {
    let scan = scan_schematic_variants(&golden("lite-1.5k.kicad_sch")).unwrap();
    let clause = &r1(&scan).clauses[0];
    assert_eq!(clause.name, "Lite");
    assert_eq!(clause.field("Value"), Some("1.5k"));
    for flag in ClauseFlag::ALL {
        assert_eq!(clause.flag(flag), None, "{flag:?}");
    }
}

/// Removing the clause by its removal range gives R1's row as KiCad itself
/// wrote it after the override was reset (GUI step 3).
#[test]
fn removing_a_clause_matches_the_gui_reset() {
    let with = golden("lite-1.5k.kicad_sch");
    let reset = golden("lite-reset.kicad_sch");
    let scan = scan_schematic_variants(&with).unwrap();
    let row = r1(&scan);
    let removal = row.clauses[0].removal;
    let removed = format!("{}{}", &with[..removal.0], &with[removal.1..]);
    let reset_scan = scan_schematic_variants(&reset).unwrap();
    let reset_row = r1(&reset_scan);
    let new_row_end = row.span.1 - (removal.1 - removal.0);
    assert_eq!(
        &removed[row.span.0..new_row_end],
        &reset[reset_row.span.0..reset_row.span.1]
    );
}

/// A new clause formatted for R1's row is byte-identical to KiCad's own.
#[test]
fn formatted_clauses_match_the_gui_goldens() {
    let base = golden("base.kicad_sch");
    let scan = scan_schematic_variants(&base).unwrap();
    let row = r1(&scan);

    let cases = [
        (
            "lite-full.kicad_sch",
            ClauseSpec {
                name: "Lite".into(),
                flags: ClauseFlag::ALL
                    .into_iter()
                    .map(|flag| {
                        (
                            flag,
                            flag == ClauseFlag::Dnp || flag == ClauseFlag::ExcludeFromSim,
                        )
                    })
                    .collect(),
                fields: vec![("Value".into(), "22k".into())],
            },
        ),
        (
            "lite-1.5k.kicad_sch",
            ClauseSpec {
                name: "Lite".into(),
                flags: Vec::new(),
                fields: vec![("Value".into(), "1.5k".into())],
            },
        ),
    ];
    for (name, spec) in cases {
        let golden_source = golden(name);
        let golden_scan = scan_schematic_variants(&golden_source).unwrap();
        let golden_row = r1(&golden_scan);
        let expected =
            &golden_source[golden_row.clauses[0].removal.0..golden_row.clauses[0].removal.1];
        // Exact bytes for the golden's own row layout (CRLF) …
        assert_eq!(format_variant_clause(&spec, golden_row), expected, "{name}");
        // … and the same text for the LF base row.
        assert_eq!(
            format_variant_clause(&spec, row),
            expected.replace("\r\n", "\n"),
            "{name}"
        );
    }
}

#[test]
fn hand_written_single_line_clause_is_read() {
    // The 10.0.5 fixture: one line, adjudicated by kicad-cli.
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/variants/ecc83-pp.kicad_sch");
    let source = std::fs::read_to_string(path).unwrap();
    let scan = scan_schematic_variants(&source).unwrap();
    let clause = &r1(&scan).clauses[0];
    assert_eq!(clause.name, "Lite");
    assert_eq!(clause.flag(ClauseFlag::Dnp), Some(true));
    assert_eq!(clause.field("Value"), Some("22k"));
}

const SYNTHETIC: &str = r#"(kicad_sch
  (lib_symbols
    (symbol "lib:R" (property "Reference" "R") (symbol "R_1_1"))
  )
  (symbol (lib_id "lib:R") (unit 2) (dnp yes) (in_bom no) (uuid "u-1")
    (property "Reference" "R7")
    (property "Value" "(not a block) \"quoted\"")
    (property private "MPN" "X1")
    (instances
      (project "main"
        (path "/root" (reference "R7") (unit 2)
          (variant (name "A") (exclude_from_bom yes))
          (variant (name "B") (dnp maybe))
          (variant (name "C\"q") (field (name "MPN") (value "Y2")))
        )
      )
      (project "other"
        (path "/elsewhere" (reference "R70") (unit 2))
      )
    )
  )
)
"#;

#[test]
fn synthetic_rows_cover_projects_unknown_tokens_and_escapes() {
    let scan = scan_schematic_variants(SYNTHETIC).unwrap();
    assert_eq!(scan.symbols.len(), 1, "lib_symbols are skipped");
    let symbol = &scan.symbols[0];
    assert_eq!(symbol.unit, Some(2));
    assert!(symbol.base.dnp && !symbol.base.in_bom);
    assert!(symbol.base.on_board && symbol.base.in_pos_files);
    assert_eq!(symbol.field("Value"), Some("(not a block) \"quoted\""));
    assert_eq!(symbol.field("MPN"), Some("X1"));

    assert_eq!(symbol.rows.len(), 2);
    let main = &symbol.rows[0];
    assert_eq!(
        (main.project.as_str(), main.path.as_str()),
        ("main", "/root")
    );
    assert_eq!(main.path_indent, "        ");
    assert_eq!(main.newline, "\n");
    let names: Vec<_> = main.clauses.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["A", "B", "C\"q"]);
    assert_eq!(main.clauses[0].unknown_tokens(), ["exclude_from_bom"]);
    assert_eq!(main.clauses[1].unknown_tokens(), ["dnp"]);
    assert_eq!(main.clauses[1].flag(ClauseFlag::Dnp), None);
    assert_eq!(main.clauses[2].field("MPN"), Some("Y2"));
    assert!(main.clauses[2].unknown_tokens().is_empty());
    // New clauses go after the last existing one.
    assert_eq!(main.insert_at, main.clauses[2].span.1);

    let other = &symbol.rows[1];
    assert_eq!(
        (other.project.as_str(), other.reference.as_str()),
        ("other", "R70")
    );
    assert!(other.clauses.is_empty());
}

#[test]
fn unbalanced_source_is_an_error() {
    assert!(scan_schematic_variants("(kicad_sch (symbol (lib_id \"x\")").is_err());
}
