//! The `variant` argument of the exports (docs/plans/
//! issue-design-variants.md, "Exports", acceptance 7 and 7b): the name is
//! checked before kicad-cli runs, and a board that does not carry the variant
//! as the schematic resolves it is refused.

use super::write_tests::{body, kind, project_dir};
use crate::mcp::protocol::CallToolResult;
use crate::router::{registry, ToolRouter};
use crate::tools::{ServerConfig, ToolContext};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

async fn call(toolset: &str, tool: &str, args: Value) -> CallToolResult {
    // No kicad-cli: every case here must be decided before it runs.
    call_with_cli("", toolset, tool, args).await
}

/// Calls the registered handler with `kicad_cli` configured as given.
pub(super) async fn call_with_cli(
    kicad_cli: &str,
    toolset: &str,
    tool: &str,
    args: Value,
) -> CallToolResult {
    let ctx = Arc::new(ToolContext::new(
        ServerConfig {
            kicad_cli: kicad_cli.to_owned(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::new()),
    ));
    let definition = registry::tools_for(toolset)
        .unwrap()
        .into_iter()
        .find(|definition| definition.name == tool)
        .unwrap();
    (definition.handler)(&args, ctx).await.unwrap()
}

fn path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[tokio::test]
async fn bom_variant_must_be_known_exactly() {
    let (dir, schematic) = project_dir("lite-full");
    let output = dir.path().join("out/bom.csv");
    for (variant, names) in [("lite", "'Lite'"), ("Medium", "'Full'")] {
        let result = call(
            "pcb_export",
            "export_bom",
            json!({"schematic": path(&schematic), "output": path(&output), "variant": variant}),
        )
        .await;
        assert_eq!(kind(&result), "invalid_argument", "{:?}", body(&result));
        assert_eq!(body(&result)["error"]["field"], "variant");
        assert!(body(&result)["message"].as_str().unwrap().contains(names));
    }
    assert!(!output.exists());
}

/// A board for the lite-full project that lists `names` and carries only R1.
fn write_board(dir: &Path, names: &[&str], r1_clause: &str) {
    let variants: String = names
        .iter()
        .map(|name| format!("(variant (name \"{name}\"))"))
        .collect();
    let board = format!(
        "(kicad_pcb (version 20260206) (generator \"pcbnew\")\n\
         (variants {variants})\n\
         (footprint \"R\" (property \"Reference\" \"R1\") \
         (path \"/00000000-0000-0000-0000-00004549f38a\") (attr through_hole) {r1_clause})\n\
         (footprint \"H\" (property \"Reference\" \"H1\") (attr through_hole))\n)\n"
    );
    std::fs::write(dir.join("ecc83-pp.kicad_pcb"), board).unwrap();
}

#[tokio::test]
async fn positions_refuse_a_board_without_the_variant() {
    let (dir, _schematic) = project_dir("lite-full");
    write_board(dir.path(), &["Full"], "");
    let board = dir.path().join("ecc83-pp.kicad_pcb");
    let output = dir.path().join("out/pos.csv");
    let result = call(
        "pcb_export",
        "export_position_file",
        json!({"board": path(&board), "output": path(&output), "variant": "Lite"}),
    )
    .await;
    assert_eq!(kind(&result), "plan_blocked", "{:?}", body(&result));
    assert!(body(&result)
        .to_string()
        .contains("Update PCB from Schematic"));
    assert!(!output.exists());

    let result = call(
        "pcb_export",
        "export_position_file",
        json!({"board": path(&board), "output": path(&output), "variant": "lite"}),
    )
    .await;
    assert_eq!(kind(&result), "invalid_argument");
}

#[tokio::test]
async fn positions_refuse_a_stale_footprint_and_name_missing_parts() {
    let (dir, _schematic) = project_dir("lite-full");
    // The board lists Lite, but R1 is fitted there while the schematic says
    // DNP, and every other fitted part has no footprint yet.
    write_board(dir.path(), &["Full", "Lite"], "");
    let board = dir.path().join("ecc83-pp.kicad_pcb");
    let result = call(
        "pcb_export",
        "export_position_file",
        json!({"board": path(&board), "output": path(&dir.path().join("pos.csv")), "variant": "Lite"}),
    )
    .await;
    assert_eq!(kind(&result), "plan_blocked");
    let reasons = body(&result)["error"]["reasons"].to_string();
    assert!(
        reasons.contains("R1: the board has it fitted in 'Lite', the schematic DNP"),
        "{reasons}"
    );
    assert!(
        reasons.contains("R2 is fitted in 'Lite' but has no footprint"),
        "{reasons}"
    );
}

#[tokio::test]
async fn manufacturing_variant_needs_assembly_and_an_updated_board() {
    let (dir, schematic) = project_dir("lite-full");
    write_board(dir.path(), &["Full"], "");
    let board = dir.path().join("ecc83-pp.kicad_pcb");
    let output_dir = dir.path().join("fab");
    let base = json!({
        "board": path(&board),
        "schematic": path(&schematic),
        "output_dir": path(&output_dir),
        "fab_house": "generic",
        "variant": "Lite"
    });
    let mut no_assembly = base.clone();
    no_assembly["include_assembly"] = json!(false);
    let result = call("manufacturing", "export_manufacturing_package", no_assembly).await;
    assert_eq!(kind(&result), "invalid_argument");
    assert_eq!(body(&result)["error"]["field"], "variant");

    let result = call("manufacturing", "export_manufacturing_package", base).await;
    assert_eq!(kind(&result), "plan_blocked", "{:?}", body(&result));
    assert!(!output_dir.join("bom.csv").exists());
}

#[tokio::test]
async fn the_registered_variant_tools_read_without_and_refuse_writes_without_kicad_cli() {
    let (dir, schematic) = project_dir("lite-full");
    let before: Vec<_> = ["ecc83-pp.kicad_sch", "ecc83-pp.kicad_pro"]
        .iter()
        .map(|name| std::fs::read(dir.path().join(name)).unwrap())
        .collect();
    let sch = path(&schematic);
    let listed = call("variants", "list_variants", json!({"schematic": sch})).await;
    assert!(!listed.is_error, "{:?}", body(&listed));
    for (tool, extra) in [
        ("create_variant", json!({"name": "Medium"})),
        ("edit_variant", json!({"name": "Lite", "new_name": "Small"})),
        ("delete_variant", json!({"name": "Lite"})),
        (
            "set_variant_component_state",
            json!({"items": [{"variant": "Lite", "reference": "R2", "dnp": "yes"}]}),
        ),
    ] {
        let mut args = extra;
        args["schematic"] = json!(sch);
        let result = call("variants", tool, args).await;
        assert!(result.is_error, "{tool}: {:?}", body(&result));
        assert!(
            body(&result).to_string().contains("kicad-cli"),
            "{tool}: {:?}",
            body(&result)
        );
    }
    let after: Vec<_> = ["ecc83-pp.kicad_sch", "ecc83-pp.kicad_pro"]
        .iter()
        .map(|name| std::fs::read(dir.path().join(name)).unwrap())
        .collect();
    assert_eq!(after, before);
}
