//! Project-level variant model: registry, names, resolver, diagnostics
//! (docs/plans/issue-design-variants.md, "Data model", "Name rules",
//! "list_variants").

use super::model::{
    check_variant_name, registry_entries, with_registry, NameMatch, RegistryEntry, SheetSource,
    VariantProject,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;

fn sexp_fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../konnect-sexp/tests/fixtures/variants")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn gui(stem: &str) -> VariantProject {
    let sch = sexp_fixture(&format!("gui-10.0.8/{stem}.kicad_sch"));
    let pro = sexp_fixture(&format!("gui-10.0.8/{stem}.kicad_pro"));
    VariantProject::from_sources(
        "ecc83-pp",
        Some((PathBuf::from("/p/ecc83-pp.kicad_pro"), pro)),
        vec![SheetSource {
            path: PathBuf::from("/p/ecc83-pp.kicad_sch"),
            source: sch,
            instance_paths: BTreeSet::from(["/28f865a0-4433-4a53-bbd7-b62f276848e4".to_owned()]),
        }],
    )
    .unwrap()
}

fn entry(name: &str, description: Option<&str>) -> RegistryEntry {
    RegistryEntry {
        name: name.to_owned(),
        description: description.map(str::to_owned),
    }
}

// ─── registry ────────────────────────────────────────────────────────────────

#[test]
fn registry_reads_the_gui_shape() {
    let pro: Value = serde_json::from_str(&sexp_fixture("gui-10.0.8/lite-full.kicad_pro")).unwrap();
    let registry = registry_entries(&pro);
    assert_eq!(
        registry.entries,
        [entry("Full", None), entry("Lite", Some("Testbeschreibung"))]
    );
    assert!(registry.legacy.is_empty());
}

#[test]
fn legacy_top_level_key_is_read_but_not_the_registry() {
    let pro: Value = serde_json::from_str(&sexp_fixture("ecc83-pp.kicad_pro")).unwrap();
    let registry = registry_entries(&pro);
    assert!(registry.entries.is_empty());
    assert_eq!(registry.legacy, ["Lite"]);
}

#[test]
fn registry_is_written_sorted_without_empty_descriptions() {
    let base = sexp_fixture("gui-10.0.8/base.kicad_pro");
    let written = with_registry(
        &base,
        &[
            entry("Lite", Some("Testbeschreibung")),
            entry("Full", Some("")),
        ],
    )
    .unwrap();
    assert!(written.ends_with("}\n"));
    let mut after: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(
        after["schematic"]["variants"],
        json!([{"name": "Full"}, {"description": "Testbeschreibung", "name": "Lite"}])
    );
    // Same as KiCad's own registry (GUI step 1).
    let golden: Value =
        serde_json::from_str(&sexp_fixture("gui-10.0.8/lite-full.kicad_pro")).unwrap();
    assert_eq!(
        after["schematic"]["variants"],
        golden["schematic"]["variants"]
    );
    // Nothing else changes.
    after["schematic"]
        .as_object_mut()
        .unwrap()
        .remove("variants");
    let before: Value = serde_json::from_str(&base).unwrap();
    assert_eq!(after, before);
}

#[test]
fn registry_write_creates_the_schematic_object() {
    let written = with_registry("{\"meta\": {\"version\": 3}}", &[entry("A", None)]).unwrap();
    let after: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(after["schematic"]["variants"], json!([{"name": "A"}]));
    assert_eq!(after["meta"]["version"], 3);
    assert!(with_registry("[1]", &[]).is_err(), "not a project object");
}

// ─── names ───────────────────────────────────────────────────────────────────

#[test]
fn name_rules() {
    for good in ["SEITE", "OBEN_THT", "Lite 2", "Variante ä"] {
        assert!(check_variant_name(good).is_ok(), "{good}");
    }
    let long = "x".repeat(256);
    for bad in [
        "",
        " ",
        " A",
        "A ",
        "a\tb",
        "a\nb",
        "< Default >",
        "Default",
        "DEFAULT",
        long.as_str(),
    ] {
        assert!(check_variant_name(bad).is_err(), "{bad:?}");
    }
    assert!(check_variant_name(&"x".repeat(255)).is_ok());
}

#[test]
fn lookup_is_exact_and_names_the_canonical_spelling() {
    let project = gui("lite-full");
    assert_eq!(project.lookup("Lite"), NameMatch::Exact);
    assert_eq!(project.lookup("lite"), NameMatch::CaseOnly("Lite".into()));
    assert_eq!(project.lookup("Medium"), NameMatch::Absent);
}

// ─── list and resolve ────────────────────────────────────────────────────────

#[test]
fn known_names_merge_registry_and_clauses() {
    let project = gui("lite-full");
    let known = project.known_variants();
    let names: Vec<_> = known.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names, ["Full", "Lite"]);
    assert!(known[0].in_registry && !known[0].in_clauses);
    assert_eq!(known[0].components_overridden, 0);
    assert!(known[1].in_registry && known[1].in_clauses);
    assert_eq!(known[1].description.as_deref(), Some("Testbeschreibung"));
    assert_eq!(known[1].components_overridden, 1);
}

#[test]
fn resolver_overlays_the_clause_on_the_base() {
    let project = gui("lite-full");
    let default = project.resolve(None);
    let r1 = default.iter().find(|c| c.reference == "R1").unwrap();
    assert_eq!(r1.value.as_deref(), Some("1.5K"));
    assert!(!r1.dnp && r1.in_bom && r1.on_board && r1.in_pos_files && !r1.exclude_from_sim);
    assert!(r1.overrides.is_empty());

    let lite = project.resolve(Some("Lite"));
    let r1 = lite.iter().find(|c| c.reference == "R1").unwrap();
    assert_eq!(r1.value.as_deref(), Some("22k"));
    assert_eq!(r1.fields["Value"], "22k");
    assert!(r1.dnp && !r1.in_bom && !r1.on_board && !r1.in_pos_files && r1.exclude_from_sim);
    assert_eq!(r1.overrides.fields["Value"], "22k");
    assert!(r1.overrides.flags["dnp"]);
    assert_eq!(r1.instance_paths, ["/28f865a0-4433-4a53-bbd7-b62f276848e4"]);
    // Every other part resolves to its base.
    assert_eq!(lite.len(), default.len());
    let r2 = lite.iter().find(|c| c.reference == "R2").unwrap();
    assert!(r2.overrides.is_empty() && !r2.dnp);
}

#[test]
fn gui_tokens_without_adjudicated_effect_are_reported() {
    let diagnostics = gui("lite-full").diagnostics();
    let tokens: BTreeSet<_> = diagnostics
        .unverified_clauses
        .iter()
        .map(|item| item.token.as_str())
        .collect();
    assert_eq!(
        tokens,
        BTreeSet::from(["exclude_from_sim", "in_pos_files", "on_board"])
    );
    assert!(diagnostics.registry_only == ["Full"]);
    assert!(diagnostics.clauses_only.is_empty());
    assert!(diagnostics.unknown_tokens.is_empty());
}

#[test]
fn base_reports_nothing() {
    let project = gui("base");
    assert!(project.known_variants().is_empty());
    assert!(project.diagnostics().is_empty());
}

// ─── hierarchy ───────────────────────────────────────────────────────────────

/// A sub-sheet used twice (instances /r/a and /r/b), a row of another
/// project, an orphan row, a second unit of U1, and a clause naming a field
/// the symbol lacks.
const SUB: &str = r#"(kicad_sch
  (symbol (lib_id "lib:R") (unit 1) (uuid "r")
    (property "Reference" "R?") (property "Value" "10k")
    (instances
      (project "main"
        (path "/r/a" (reference "R1") (unit 1)
          (variant (name "X") (dnp yes)))
        (path "/r/b" (reference "R2") (unit 1))
        (path "/r/gone" (reference "R9") (unit 1)
          (variant (name "X") (dnp yes)))
      )
      (project "other"
        (path "/q/a" (reference "R100") (unit 1)
          (variant (name "Y") (dnp yes)))
      )
    )
  )
  (symbol (lib_id "lib:Dual") (unit 1) (uuid "u1a")
    (property "Reference" "U?") (property "Value" "LM358")
    (instances (project "main"
      (path "/r/a" (reference "U1") (unit 1)
        (variant (name "X") (dnp yes) (field (name "MPN") (value "Z"))))
      (path "/r/b" (reference "U2") (unit 1))
    ))
  )
  (symbol (lib_id "lib:Dual") (unit 2) (uuid "u1b")
    (property "Reference" "U?") (property "Value" "LM358")
    (instances (project "main"
      (path "/r/a" (reference "U1") (unit 2))
      (path "/r/b" (reference "U2") (unit 2))
    ))
  )
)
"#;

fn hierarchy(registry: &[&str], extra_clause: &str) -> VariantProject {
    let root = format!(
        r#"(kicad_sch (uuid "r")
  (symbol (lib_id "lib:R") (unit 1) (uuid "top")
    (property "Reference" "R10") (property "Value" "1k")
    (instances (project "main" (path "/r" (reference "R10") (unit 1) {extra_clause}))))
)"#
    );
    let variants: Vec<Value> = registry.iter().map(|name| json!({"name": name})).collect();
    let pro = json!({"schematic": {"variants": variants}}).to_string();
    VariantProject::from_sources(
        "main",
        Some((PathBuf::from("/p/main.kicad_pro"), pro)),
        vec![
            SheetSource {
                path: PathBuf::from("/p/main.kicad_sch"),
                source: root,
                instance_paths: BTreeSet::from(["/r".to_owned()]),
            },
            SheetSource {
                path: PathBuf::from("/p/sub.kicad_sch"),
                source: SUB.to_owned(),
                instance_paths: BTreeSet::from(["/r/a".to_owned(), "/r/b".to_owned()]),
            },
        ],
    )
    .unwrap()
}

#[test]
fn reused_sheet_instances_resolve_separately() {
    let project = hierarchy(&["X"], "");
    let x = project.resolve(Some("X"));
    let by_ref = |reference: &str| x.iter().find(|c| c.reference == reference).unwrap();
    assert!(by_ref("R1").dnp);
    assert!(!by_ref("R2").dnp);
    assert!(by_ref("U1").dnp && !by_ref("U2").dnp);
    assert_eq!(by_ref("U1").units, [1, 2]);
    assert!(
        x.iter().all(|c| c.reference != "R9"),
        "orphan rows are not parts"
    );
    assert!(
        x.iter().all(|c| c.reference != "R100"),
        "foreign rows are not parts"
    );
    let refs: Vec<_> = x.iter().map(|c| c.reference.as_str()).collect();
    assert_eq!(refs, ["R1", "R2", "R10", "U1", "U2"], "natural order");
}

#[test]
fn hierarchy_diagnostics() {
    let diagnostics = hierarchy(&["X"], "").diagnostics();
    assert_eq!(diagnostics.foreign_project_rows.len(), 1);
    assert_eq!(diagnostics.foreign_project_rows[0].project, "other");
    assert_eq!(diagnostics.orphan_clauses.len(), 1);
    assert_eq!(diagnostics.orphan_clauses[0].instance_path, "/r/gone");
    assert_eq!(diagnostics.conflicting_units.len(), 1);
    assert_eq!(diagnostics.conflicting_units[0].reference, "U1");
    assert_eq!(diagnostics.override_of_missing_field.len(), 1);
    assert_eq!(diagnostics.override_of_missing_field[0].field, "MPN");
    // The foreign project's variant is not one of this project's names.
    assert!(diagnostics.clauses_only.is_empty());
    let names: Vec<_> = hierarchy(&["X"], "")
        .known_variants()
        .into_iter()
        .map(|v| v.name)
        .collect();
    assert_eq!(names, ["X"]);
}

#[test]
fn registry_and_clause_mismatches_and_case_collisions() {
    let project = hierarchy(&["Only", "x"], r#"(variant (name "Q") (dnp yes))"#);
    let diagnostics = project.diagnostics();
    // Matching is exact: "x" has no clause of its own.
    assert_eq!(diagnostics.registry_only, ["Only", "x"]);
    assert_eq!(diagnostics.clauses_only, ["Q", "X"]);
    assert_eq!(
        diagnostics.case_collisions,
        [vec!["X".to_owned(), "x".to_owned()]]
    );
    assert_eq!(project.lookup("x"), NameMatch::Exact);
    assert_eq!(project.lookup("X"), NameMatch::Exact);
}

#[test]
fn unknown_tokens_are_located() {
    let project = hierarchy(&["X"], r#"(variant (name "X") (exclude_from_bom yes))"#);
    let diagnostics = project.diagnostics();
    assert_eq!(diagnostics.unknown_tokens.len(), 1);
    let item = &diagnostics.unknown_tokens[0];
    assert_eq!(item.token, "exclude_from_bom");
    assert_eq!(item.instance_path, "/r");
    assert!(item.file.ends_with("main.kicad_sch"));
    assert!(project.has_unknown_tokens());
}

#[test]
fn an_unchanged_registry_keeps_the_project_bytes() {
    let source = "{\r\n  \"meta\": {\"version\": 3, \"tolerance\": 1e-06},\r\n  \"schematic\": {\"variants\": [{\"description\": \"d\", \"name\": \"A\"}, {\"name\": \"B\"}]}\r\n}\r\n";
    let same = [entry("B", None), entry("A", Some("d"))];
    assert_eq!(with_registry(source, &same).unwrap(), source);
    assert_ne!(with_registry(source, &[entry("A", None)]).unwrap(), source);
}
