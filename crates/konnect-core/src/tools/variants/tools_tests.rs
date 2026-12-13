//! Handler-level tests of the five variant tools
//! (docs/plans/issue-design-variants.md, "Acceptance"), with a fake kicad-cli.

use super::registry_tools::{run_create, run_delete, run_edit, run_list};
use super::state_tool::run_set_state;
use super::write_tests::{body, kind, project_dir, sexp_fixture, Behavior, FakeBom};
use crate::mcp::protocol::CallToolResult;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

fn args(schematic: &Path, extra: Value) -> Value {
    let mut args = json!({ "schematic": schematic.to_string_lossy() });
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    args
}

fn files(dir: &Path) -> BTreeMap<String, String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(entry.path()).unwrap(),
            )
        })
        .collect()
}

fn registry(dir: &Path) -> Value {
    let pro: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("ecc83-pp.kicad_pro")).unwrap())
            .unwrap();
    pro["schematic"]["variants"].clone()
}

fn ok(result: &CallToolResult) -> Value {
    assert!(!result.is_error, "{:?}", body(result));
    body(result)
}

fn agree() -> FakeBom {
    FakeBom::new(Behavior::Agree)
}

// ─── list_variants ───────────────────────────────────────────────────────────

#[tokio::test]
async fn list_reports_names_components_and_diagnostics() {
    let (_dir, schematic) = project_dir("lite-full");
    let listed = ok(&run_list(&args(&schematic, json!({}))).await);
    assert_eq!(listed["source"], "saved_files");
    let names: Vec<_> = listed["variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Full", "Lite"]);
    assert_eq!(listed["variants"][1]["description"], "Testbeschreibung");
    assert_eq!(listed["variant"], "< Default >");
    let r1 = listed["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["reference"] == "R1")
        .unwrap()
        .clone();
    assert_eq!(r1["value"], "1.5K");
    assert_eq!(r1["dnp"], false);
    assert!(listed["diagnostics"]["unverified_clauses"].is_array());

    let lite = ok(&run_list(&args(&schematic, json!({"variant": "Lite"}))).await);
    let r1 = lite["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["reference"] == "R1")
        .unwrap()
        .clone();
    assert_eq!(r1["value"], "22k");
    assert_eq!(r1["dnp"], true);
    assert_eq!(r1["overrides"]["fields"]["Value"], "22k");
}

#[tokio::test]
async fn list_refuses_unknown_and_case_mismatched_variants() {
    let (_dir, schematic) = project_dir("lite-full");
    let error = run_list(&args(&schematic, json!({"variant": "lite"}))).await;
    assert_eq!(kind(&error), "invalid_argument");
    assert!(body(&error)["message"].as_str().unwrap().contains("'Lite'"));
    let error = run_list(&args(&schematic, json!({"variant": "Medium"}))).await;
    assert_eq!(kind(&error), "invalid_argument");
    assert!(body(&error)["message"].as_str().unwrap().contains("Full"));
}

#[tokio::test]
async fn list_notes_an_open_editor() {
    let (dir, schematic) = project_dir("base");
    std::fs::write(dir.path().join("~ecc83-pp.kicad_sch.lck"), "user").unwrap();
    let listed = ok(&run_list(&args(&schematic, json!({}))).await);
    assert!(listed["note"].as_str().unwrap().contains("open"));
}

// ─── create_variant ──────────────────────────────────────────────────────────

#[tokio::test]
async fn create_writes_kicads_registry_and_nothing_else() {
    let (dir, schematic) = project_dir("base");
    let fake = agree();
    let created = ok(&run_create(
        &args(
            &schematic,
            json!({"name": "Lite", "description": "Testbeschreibung"}),
        ),
        &fake,
    )
    .await);
    assert_eq!(created["written"], true);
    ok(&run_create(&args(&schematic, json!({"name": "Full"})), &fake).await);
    let golden: Value =
        serde_json::from_str(&sexp_fixture("gui-10.0.8/lite-full.kicad_pro")).unwrap();
    assert_eq!(registry(dir.path()), golden["schematic"]["variants"]);
    assert_eq!(
        std::fs::read_to_string(&schematic).unwrap(),
        sexp_fixture("gui-10.0.8/base.kicad_sch")
    );
    assert_eq!(
        *fake.calls.lock().unwrap(),
        [None, None],
        "default BOM checked"
    );
}

#[tokio::test]
async fn create_is_idempotent_and_guards_descriptions_and_case() {
    let (dir, schematic) = project_dir("lite-full");
    let before = files(dir.path());
    // No kicad-cli is needed for a no-op.
    let missing = FakeBom::new(Behavior::Missing);
    for extra in [
        json!({"name": "Lite"}),
        json!({"name": "Lite", "description": "Testbeschreibung"}),
    ] {
        let same = ok(&run_create(&args(&schematic, extra), &missing).await);
        assert_eq!(same["written"], false);
        assert_eq!(same["already_exists"], true);
    }
    for (extra, expected) in [
        (
            json!({"name": "Lite", "description": "other"}),
            "plan_blocked",
        ),
        (json!({"name": "lite"}), "plan_blocked"),
        (json!({"name": "Default"}), "invalid_argument"),
        (json!({"name": " Lite"}), "invalid_argument"),
    ] {
        let error = run_create(&args(&schematic, extra.clone()), &agree()).await;
        assert_eq!(kind(&error), expected, "{extra}");
    }
    assert_eq!(files(dir.path()), before);
}

#[tokio::test]
async fn create_needs_kicad_cli_for_a_write() {
    let (dir, schematic) = project_dir("base");
    let before = files(dir.path());
    let error = run_create(
        &args(&schematic, json!({"name": "Lite"})),
        &FakeBom::new(Behavior::Missing),
    )
    .await;
    assert_eq!(kind(&error), "editor_unavailable");
    assert_eq!(files(dir.path()), before);
}

#[tokio::test]
async fn create_refuses_while_the_editor_is_open() {
    let (dir, schematic) = project_dir("base");
    std::fs::write(dir.path().join("~ecc83-pp.kicad_pro.lck"), "user").unwrap();
    let error = run_create(&args(&schematic, json!({"name": "Lite"})), &agree()).await;
    assert_eq!(kind(&error), "conflict");
}

// ─── edit_variant ────────────────────────────────────────────────────────────

#[tokio::test]
async fn rename_rewrites_registry_and_clauses() {
    let (dir, schematic) = project_dir("lite-full");
    let fake = agree();
    let renamed = ok(&run_edit(
        &args(&schematic, json!({"name": "Lite", "new_name": "Lite2"})),
        &fake,
    )
    .await);
    assert_eq!(renamed["written"], true);
    assert_eq!(
        registry(dir.path()),
        json!([{"name": "Full"}, {"description": "Testbeschreibung", "name": "Lite2"}])
    );
    let expected = sexp_fixture("gui-10.0.8/lite-full.kicad_sch")
        .replace("(name \"Lite\")", "(name \"Lite2\")");
    assert_eq!(std::fs::read_to_string(&schematic).unwrap(), expected);
    assert!(fake
        .calls
        .lock()
        .unwrap()
        .contains(&Some("Lite2".to_owned())));

    // The same call again: already done.
    let retry = ok(&run_edit(
        &args(&schematic, json!({"name": "Lite", "new_name": "Lite2"})),
        &FakeBom::new(Behavior::Missing),
    )
    .await);
    assert_eq!(retry["written"], false);
    assert_eq!(retry["already_renamed"], true);
}

#[tokio::test]
async fn case_only_rename_and_description_edit() {
    let (dir, schematic) = project_dir("lite-full");
    ok(&run_edit(
        &args(&schematic, json!({"name": "Lite", "new_name": "LITE"})),
        &agree(),
    )
    .await);
    assert!(std::fs::read_to_string(&schematic)
        .unwrap()
        .contains("(name \"LITE\")"));
    let sheet = std::fs::read_to_string(&schematic).unwrap();
    ok(&run_edit(
        &args(&schematic, json!({"name": "Full", "description": "Alles"})),
        &agree(),
    )
    .await);
    assert_eq!(
        registry(dir.path())[0],
        json!({"description": "Alles", "name": "Full"})
    );
    assert_eq!(
        std::fs::read_to_string(&schematic).unwrap(),
        sheet,
        "only the project"
    );
    ok(&run_edit(
        &args(&schematic, json!({"name": "Full", "description": null})),
        &agree(),
    )
    .await);
    assert_eq!(registry(dir.path())[0], json!({"name": "Full"}));
}

#[tokio::test]
async fn edit_refusals() {
    let (dir, schematic) = project_dir("lite-full");
    let before = files(dir.path());
    for (extra, expected) in [
        (json!({"name": "lite", "new_name": "X"}), "invalid_argument"),
        (
            json!({"name": "Medium", "new_name": "X"}),
            "invalid_argument",
        ),
        (json!({"name": "Lite"}), "invalid_argument"),
        (json!({"name": "Lite", "new_name": "Full"}), "plan_blocked"),
        (json!({"name": "Lite", "new_name": "full"}), "plan_blocked"),
        (
            json!({"name": "Lite", "new_name": "< Default >"}),
            "invalid_argument",
        ),
    ] {
        let error = run_edit(&args(&schematic, extra.clone()), &agree()).await;
        assert_eq!(kind(&error), expected, "{extra}: {:?}", body(&error));
    }
    assert_eq!(files(dir.path()), before);
}

// ─── delete_variant ──────────────────────────────────────────────────────────

#[tokio::test]
async fn delete_removes_registry_entry_and_clauses() {
    let (dir, schematic) = project_dir("lite-full");
    let deleted = ok(&run_delete(&args(&schematic, json!({"name": "Lite"})), &agree()).await);
    assert_eq!(deleted["written"], true);
    assert_eq!(
        deleted["clauses_removed"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap(),
        1
    );
    assert_eq!(registry(dir.path()), json!([{"name": "Full"}]));
    let listed = ok(&run_list(&args(&schematic, json!({}))).await);
    assert_eq!(listed["variants"].as_array().unwrap().len(), 1);
    assert!(!std::fs::read_to_string(&schematic)
        .unwrap()
        .contains("(variant"));

    let again = ok(&run_delete(
        &args(&schematic, json!({"name": "Lite"})),
        &FakeBom::new(Behavior::Missing),
    )
    .await);
    assert_eq!(again["already_absent"], true);
    assert_eq!(again["written"], false);
}

#[tokio::test]
async fn delete_names_the_canonical_spelling() {
    let (dir, schematic) = project_dir("lite-full");
    let before = files(dir.path());
    let error = run_delete(&args(&schematic, json!({"name": "lite"})), &agree()).await;
    assert_eq!(kind(&error), "invalid_argument");
    assert!(body(&error)["message"].as_str().unwrap().contains("'Lite'"));
    assert_eq!(files(dir.path()), before);
}

// ─── set_variant_component_state ─────────────────────────────────────────────

#[tokio::test]
async fn set_state_writes_kicads_own_clause() {
    let (dir, schematic) = project_dir("lite-reset");
    let fake = agree();
    let result = ok(&run_set_state(
        &args(
            &schematic,
            json!({"items": [{"variant": "Lite", "reference": "R1", "fields": {"Value": "1.5k"}}]}),
        ),
        &fake,
    )
    .await);
    assert_eq!(result["outcome"]["status"], "complete");
    assert_eq!(result["items"][0]["changed"], true);
    assert_eq!(
        std::fs::read_to_string(&schematic).unwrap(),
        sexp_fixture("gui-10.0.8/lite-1.5k.kicad_sch"),
        "byte-identical to KiCad's own save of the same edit"
    );
    assert!(fake
        .calls
        .lock()
        .unwrap()
        .contains(&Some("Lite".to_owned())));

    // Resetting it removes the clause again (GUI step 3).
    ok(&run_set_state(
        &args(
            &schematic,
            json!({"items": [{"variant": "Lite", "reference": "R1", "fields": {"Value": null}}]}),
        ),
        &agree(),
    )
    .await);
    assert_eq!(
        std::fs::read_to_string(&schematic).unwrap(),
        sexp_fixture("gui-10.0.8/lite-reset.kicad_sch")
    );
    drop(dir);
}

#[tokio::test]
async fn set_state_dnp_and_noop() {
    let (_dir, schematic) = project_dir("lite-reset");
    let set = |dnp: &str| {
        args(
            &schematic,
            json!({"items": [{"variant": "Full", "reference": "R2", "dnp": dnp}]}),
        )
    };
    ok(&run_set_state(&set("yes"), &agree()).await);
    let listed = ok(&run_list(&args(&schematic, json!({"variant": "Full"}))).await);
    let r2 = listed["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["reference"] == "R2")
        .unwrap()
        .clone();
    assert_eq!(r2["dnp"], true);
    let again = ok(&run_set_state(&set("yes"), &FakeBom::new(Behavior::Missing)).await);
    assert_eq!(again["written"], false);
    assert_eq!(again["items"][0]["changed"], false);
    ok(&run_set_state(&set("inherit"), &agree()).await);
    assert_eq!(
        std::fs::read_to_string(&schematic).unwrap(),
        sexp_fixture("gui-10.0.8/lite-reset.kicad_sch")
    );
}

#[tokio::test]
async fn set_state_validates_every_item_and_writes_nothing() {
    let (dir, schematic) = project_dir("lite-reset");
    let before = files(dir.path());
    let items = json!([
        {"variant": "Lite", "reference": "R1", "dnp": "yes"},
        {"variant": "Medium", "reference": "R1", "dnp": "yes"},
        {"variant": "lite", "reference": "R1", "dnp": "yes"},
        {"variant": "Lite", "reference": "R999", "dnp": "yes"},
        {"variant": "Lite", "reference": "R?", "dnp": "yes"},
        {"variant": "Lite", "reference": "R1"},
        {"variant": "Lite", "reference": "R1", "fields": {"Reference": "R5"}},
        {"variant": "Lite", "reference": "R1", "fields": {"MPN": "X"}},
        {"variant": "Lite", "reference": "R1", "dnp": "maybe"}
    ]);
    let result = run_set_state(&args(&schematic, json!({"items": items})), &agree()).await;
    assert!(result.is_error);
    let outcome = &body(&result)["outcome"];
    assert_eq!(outcome["status"], "failed");
    let failed: Vec<u64> = outcome["failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["index"].as_u64().unwrap())
        .collect();
    assert_eq!(failed, [1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(outcome["failures"][1]["message"]
        .as_str()
        .unwrap()
        .contains("'Lite'"));
    assert_eq!(files(dir.path()), before);
}

#[tokio::test]
async fn set_state_refuses_conflicting_items_and_oversized_batches() {
    let (_dir, schematic) = project_dir("lite-reset");
    let items = json!([
        {"variant": "Lite", "reference": "R1", "dnp": "yes"},
        {"variant": "Lite", "reference": "R1", "dnp": "no"}
    ]);
    let result = run_set_state(&args(&schematic, json!({"items": items})), &agree()).await;
    assert!(result.is_error);
    assert_eq!(body(&result)["outcome"]["failures"][0]["index"], 1);

    let many: Vec<Value> = (0..201)
        .map(|_| json!({"variant": "Lite", "reference": "R1", "dnp": "yes"}))
        .collect();
    let result = run_set_state(&args(&schematic, json!({"items": many})), &agree()).await;
    assert_eq!(kind(&result), "invalid_argument");
}

#[tokio::test]
async fn set_state_refuses_unknown_tokens_anywhere() {
    let (dir, schematic) = project_dir("lite-1.5k");
    let sheet = std::fs::read_to_string(&schematic).unwrap().replace(
        "(name \"Lite\")\r\n",
        "(name \"Lite\")\r\n\t\t\t\t\t\t(exclude_from_bom yes)\r\n",
    );
    std::fs::write(&schematic, &sheet).unwrap();
    let before = files(dir.path());
    let result = run_set_state(
        &args(
            &schematic,
            json!({"items": [{"variant": "Full", "reference": "R2", "dnp": "yes"}]}),
        ),
        &agree(),
    )
    .await;
    assert_eq!(kind(&result), "plan_blocked");
    assert!(body(&result).to_string().contains("exclude_from_bom"));
    assert_eq!(files(dir.path()), before);
}

#[tokio::test]
async fn set_state_refuses_a_kicad_load_failure() {
    let (dir, schematic) = project_dir("lite-reset");
    let before = files(dir.path());
    let result = run_set_state(
        &args(
            &schematic,
            json!({"items": [{"variant": "Lite", "reference": "R1", "dnp": "yes"}]}),
        ),
        &FakeBom::new(Behavior::LoadFailure),
    )
    .await;
    assert_eq!(kind(&result), "plan_blocked");
    assert_eq!(body(&result)["outcome"]["status"], "failed");
    assert_eq!(files(dir.path()), before);
}

// ─── Acceptance 7a: reused sheet, duplicate annotation, foreign project ─────

/// A row of another project on RV201, in the sheet's own line ending.
fn foreign_row(newline: &str) -> String {
    "\t\t\t(project \"other_project\"\n\t\t\t\t(path \"/aaaaaaaa-0000-0000-0000-000000000000/bbbbbbbb-0000-0000-0000-000000000000\"\n\t\t\t\t\t(reference \"RV201\")\n\t\t\t\t\t(unit 1)\n\t\t\t\t)\n\t\t\t)\n"
        .replace('\n', newline)
}

fn newline_of(sheet: &str) -> &'static str {
    if sheet.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

/// KiCad's `complex_hierarchy` demo (`ampli_ht.kicad_sch` placed twice) with
/// a `Lite` variant registered and a row of a foreign project on RV201.
fn reused_sheet_project() -> (tempfile::TempDir, std::path::PathBuf) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/project_ownership");
    let dir = tempfile::tempdir().unwrap();
    for name in ["complex_hierarchy.kicad_sch", "ampli_ht.kicad_sch"] {
        std::fs::copy(source.join(name), dir.path().join(name)).unwrap();
    }
    let mut pro: Value = serde_json::from_str(
        &std::fs::read_to_string(source.join("complex_hierarchy.kicad_pro")).unwrap(),
    )
    .unwrap();
    pro["schematic"]["variants"] = json!([{"name": "Lite"}]);
    std::fs::write(
        dir.path().join("complex_hierarchy.kicad_pro"),
        serde_json::to_string_pretty(&pro).unwrap(),
    )
    .unwrap();
    let leaf = dir.path().join("ampli_ht.kicad_sch");
    let sheet = std::fs::read_to_string(&leaf).unwrap();
    let newline = newline_of(&sheet);
    let rows = "\t\t\t\t\t(reference \"RV301\")\n\t\t\t\t\t(unit 1)\n\t\t\t\t)\n\t\t\t)\n"
        .replace('\n', newline);
    assert_eq!(sheet.matches(&rows).count(), 1);
    let foreign = foreign_row(newline);
    std::fs::write(&leaf, sheet.replace(&rows, &format!("{rows}{foreign}"))).unwrap();
    let schematic = dir.path().join("complex_hierarchy.kicad_sch");
    (dir, schematic)
}

fn dnp_of(listed: &Value, reference: &str) -> bool {
    listed["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["reference"] == reference)
        .unwrap_or_else(|| panic!("{reference} missing"))["dnp"]
        .as_bool()
        .unwrap()
}

#[tokio::test]
async fn a_reused_sheet_instance_is_addressed_by_its_own_reference() {
    let (dir, schematic) = reused_sheet_project();
    let leaf = dir.path().join("ampli_ht.kicad_sch");
    let before = files(dir.path());
    let result = ok(&run_set_state(
        &args(
            &schematic,
            json!({"items": [{"variant": "Lite", "reference": "RV201", "dnp": "yes"}]}),
        ),
        &agree(),
    )
    .await);
    assert_eq!(result["outcome"]["status"], "complete");

    let after = files(dir.path());
    assert_eq!(
        after["complex_hierarchy.kicad_sch"], before["complex_hierarchy.kicad_sch"],
        "the root sheet holds no RV201 row"
    );
    let sheet = std::fs::read_to_string(&leaf).unwrap();
    assert_eq!(sheet.matches("(variant").count(), 1);
    let clause = sheet.find("(variant").unwrap();
    let own = sheet.find("(reference \"RV201\")").unwrap();
    let sibling = sheet.find("(reference \"RV301\")").unwrap();
    assert!(
        own < clause && clause < sibling,
        "clause sits in RV201's row"
    );
    assert!(
        sheet.contains(&foreign_row(newline_of(&sheet))),
        "foreign project row untouched"
    );

    let listed = ok(&run_list(&args(&schematic, json!({"variant": "Lite"}))).await);
    assert!(dnp_of(&listed, "RV201"));
    assert!(!dnp_of(&listed, "RV301"));
    let base = ok(&run_list(&args(&schematic, json!({}))).await);
    assert!(!dnp_of(&base, "RV201"));
}

#[tokio::test]
async fn a_duplicate_annotation_is_an_ambiguous_target() {
    let (dir, schematic) = reused_sheet_project();
    let leaf = dir.path().join("ampli_ht.kicad_sch");
    let sheet = std::fs::read_to_string(&leaf).unwrap();
    assert_eq!(sheet.matches("(reference \"C201\")").count(), 1);
    std::fs::write(
        &leaf,
        sheet.replace("(reference \"C201\")", "(reference \"RV201\")"),
    )
    .unwrap();
    let before = files(dir.path());
    let result = run_set_state(
        &args(
            &schematic,
            json!({"items": [{"variant": "Lite", "reference": "RV201", "dnp": "yes"}]}),
        ),
        &agree(),
    )
    .await;
    assert!(result.is_error);
    let failure = &body(&result)["outcome"]["failures"][0];
    assert_eq!(failure["kind"], "ambiguous_target");
    assert_eq!(files(dir.path()), before);
}

#[tokio::test]
async fn a_duplicate_across_sheet_instances_is_an_ambiguous_target() {
    let (dir, schematic) = reused_sheet_project();
    let leaf = dir.path().join("ampli_ht.kicad_sch");
    // C304 is another symbol of the same lib_id, on the other sheet instance.
    let sheet = std::fs::read_to_string(&leaf).unwrap();
    assert_eq!(sheet.matches("(reference \"C304\")").count(), 1);
    std::fs::write(
        &leaf,
        sheet.replace("(reference \"C304\")", "(reference \"C201\")"),
    )
    .unwrap();
    let before = files(dir.path());
    let result = run_set_state(
        &args(
            &schematic,
            json!({"items": [{"variant": "Lite", "reference": "C201", "dnp": "yes"}]}),
        ),
        &agree(),
    )
    .await;
    assert!(result.is_error, "{:?}", body(&result));
    assert_eq!(
        body(&result)["outcome"]["failures"][0]["kind"],
        "ambiguous_target"
    );
    assert_eq!(files(dir.path()), before);
}
