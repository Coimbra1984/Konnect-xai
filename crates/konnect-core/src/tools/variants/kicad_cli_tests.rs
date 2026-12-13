//! The variant tools against a real kicad-cli (docs/plans/
//! issue-design-variants.md, acceptance 1 and 9). Run explicitly:
//! `cargo test -p konnect-core --lib variants::kicad_cli_tests -- --ignored`.

use super::registry_tools::{run_create, run_list};
use super::state_tool::run_set_state;
use super::write::{commit_plan, load_project, BomExporter, KicadCliBom, WritePlan};
use super::write_tests::{body, kind, project_dir};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

fn cli() -> KicadCliBom {
    let cli = KicadCliBom::from_config("kicad-cli");
    cli.available()
        .expect("kicad-cli is required for the requested live variant test");
    cli
}

/// Reference → (Value, DNP non-empty), from a real kicad-cli BOM.
async fn bom(
    cli: &KicadCliBom,
    schematic: &Path,
    variant: Option<&str>,
) -> BTreeMap<String, (String, bool)> {
    let csv = cli
        .export(
            schematic,
            variant,
            "Reference,Value,${DNP}",
            "Reference,Value,DNP",
        )
        .await
        .unwrap();
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    reader
        .records()
        .map(|row| {
            let row = row.unwrap();
            (
                row[0].to_owned(),
                (row[1].to_owned(), !row[2].trim().is_empty()),
            )
        })
        .collect()
}

fn args(schematic: &Path, extra: Value) -> Value {
    let mut args = json!({ "schematic": schematic.to_string_lossy() });
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    args
}

#[tokio::test]
#[ignore = "requires an installed kicad-cli"]
async fn tools_produce_the_golden_variant_bom() {
    let cli = cli();
    let (_dir, schematic) = project_dir("base");
    let default_before = bom(&cli, &schematic, None).await;

    let created = run_create(&args(&schematic, json!({"name": "Lite"})), &cli).await;
    assert!(!created.is_error, "{:?}", body(&created));
    let set = run_set_state(
        &args(
            &schematic,
            json!({"items": [{"variant": "Lite", "reference": "R1", "dnp": "yes", "fields": {"Value": "22k"}}]}),
        ),
        &cli,
    )
    .await;
    assert!(!set.is_error, "{:?}", body(&set));

    // The fixture's adjudicated golden: R1 22k DNP in Lite, 1.5K fitted by default.
    let lite = bom(&cli, &schematic, Some("Lite")).await;
    assert_eq!(lite["R1"], ("22k".to_owned(), true));
    let default_after = bom(&cli, &schematic, None).await;
    assert_eq!(
        default_after, default_before,
        "the default BOM is unchanged"
    );
    assert_eq!(default_after["R1"], ("1.5K".to_owned(), false));
    let mut others = lite.clone();
    others.remove("R1");
    let mut expected = default_before.clone();
    expected.remove("R1");
    assert_eq!(others, expected, "no other part changes in Lite");

    let listed = run_list(&args(&schematic, json!({}))).await;
    assert!(body(&listed)["diagnostics"].as_object().unwrap().is_empty());
}

#[tokio::test]
#[ignore = "requires an installed kicad-cli"]
async fn a_file_kicad_cannot_load_is_never_written() {
    let cli = cli();
    let (dir, schematic) = project_dir("base");
    let project = load_project(&schematic).unwrap();
    let doc = &project.documents[0];
    // Balanced and ignored by Konnect's parser, rejected by eeschema's.
    let broken = doc
        .source
        .replacen("(kicad_sch", "(kicad_sch\n\t(bogus_token yes)", 1);
    let plan = WritePlan {
        operation: "set_variant_component_state",
        sheets: BTreeMap::from([(doc.path.clone(), broken)]),
        project: None,
        checks: Vec::new(),
    };
    let prospective = plan.prospective(&project).unwrap();
    let before = std::fs::read(&schematic).unwrap();
    let error = commit_plan(&project, &plan, &prospective, &cli)
        .await
        .unwrap_err();
    assert_eq!(kind(&error), "plan_blocked", "{:?}", body(&error));
    assert_eq!(std::fs::read(&schematic).unwrap(), before);
    drop(dir);
}

/// Acceptance 5 on a copy of a real project (never the original). Set
/// `KONNECT_VARIANT_E2E_SCH` to the copied root schematic and
/// `KONNECT_VARIANT_E2E_PLAN` to JSON `{"VARIANT": ["fitted refs", …], …}`.
/// Every variant is created; every other reference of the default BOM is set
/// DNP in it; then kicad-cli must list exactly the fitted references.
#[tokio::test]
#[ignore = "requires kicad-cli and a project copy named by environment variables"]
async fn variants_on_a_project_copy_fit_exactly_the_planned_parts() {
    let (Ok(schematic), Ok(plan)) = (
        std::env::var("KONNECT_VARIANT_E2E_SCH"),
        std::env::var("KONNECT_VARIANT_E2E_PLAN"),
    ) else {
        panic!("set KONNECT_VARIANT_E2E_SCH and KONNECT_VARIANT_E2E_PLAN");
    };
    let schematic = Path::new(&schematic);
    let plan: BTreeMap<String, Vec<String>> = serde_json::from_str(&plan).unwrap();
    let cli = cli();
    let default_before = bom(&cli, schematic, None).await;

    let mut items = Vec::new();
    for (variant, fitted) in &plan {
        let created = run_create(&args(schematic, json!({"name": variant})), &cli).await;
        assert!(!created.is_error, "{:?}", body(&created));
        for reference in default_before.keys() {
            let dnp = if fitted.contains(reference) {
                "no"
            } else {
                "yes"
            };
            items.push(json!({"variant": variant, "reference": reference, "dnp": dnp}));
        }
    }
    let set = run_set_state(&args(schematic, json!({"items": items})), &cli).await;
    assert!(!set.is_error, "{:?}", body(&set));

    for (variant, fitted) in &plan {
        let bom = bom(&cli, schematic, Some(variant)).await;
        let actual: Vec<&String> = bom
            .iter()
            .filter(|(_, (_, dnp))| !dnp)
            .map(|(reference, _)| reference)
            .collect();
        let mut expected: Vec<&String> = fitted.iter().collect();
        expected.sort();
        assert_eq!(actual, expected, "variant {variant}");
    }
    assert_eq!(bom(&cli, schematic, None).await, default_before);
    let listed = run_list(&args(schematic, json!({}))).await;
    assert!(body(&listed)["diagnostics"].as_object().unwrap().is_empty());
}

/// Acceptance 7/8b on a copy of a real project whose board was updated from
/// the schematic in KiCad. Set `KONNECT_VARIANT_E2E_PCB` to the copied board
/// and `KONNECT_VARIANT_E2E_PLAN` to `{"VARIANT": ["fitted refs", …], …}`:
/// each variant's position file lists exactly its fitted references.
#[tokio::test]
#[ignore = "requires kicad-cli and an updated project copy named by environment variables"]
async fn variant_positions_on_a_project_copy_list_exactly_the_fitted_parts() {
    let (Ok(board), Ok(plan)) = (
        std::env::var("KONNECT_VARIANT_E2E_PCB"),
        std::env::var("KONNECT_VARIANT_E2E_PLAN"),
    ) else {
        panic!("set KONNECT_VARIANT_E2E_PCB and KONNECT_VARIANT_E2E_PLAN");
    };
    let plan: BTreeMap<String, Vec<String>> = serde_json::from_str(&plan).unwrap();
    let out = tempfile::tempdir().unwrap();
    for (variant, fitted) in &plan {
        let output = out.path().join(format!("{variant}.csv"));
        let result = super::export_tests::call_with_cli(
            "kicad-cli",
            "pcb_export",
            "export_position_file",
            json!({"board": board, "output": output.to_string_lossy(), "variant": variant}),
        )
        .await;
        assert!(!result.is_error, "{variant}: {:?}", body(&result));
        let csv = std::fs::read_to_string(&output).unwrap();
        let mut reader = csv::Reader::from_reader(csv.as_bytes());
        let mut actual: Vec<String> = reader
            .records()
            .map(|row| row.unwrap()[0].to_owned())
            .collect();
        actual.sort();
        // Footprints without a resolvable symbol are kicad-cli's to place;
        // the tool reports them instead of refusing.
        let reported = body(&result);
        let mut expected = fitted.clone();
        for key in ["board_only", "unmatched_path"] {
            for reference in reported[key].as_array().into_iter().flatten() {
                expected.push(reference.as_str().unwrap().to_owned());
            }
        }
        expected.sort();
        assert_eq!(actual, expected, "variant {variant}: {reported}");
    }
}
