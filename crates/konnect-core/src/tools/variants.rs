//! The `variants` toolset: KiCad 10 design variants
//! (docs/plans/issue-design-variants.md).

pub(crate) mod board_check;
#[cfg(test)]
mod export_tests;
#[cfg(test)]
mod kicad_cli_tests;
pub(crate) mod model;
#[cfg(test)]
mod model_tests;
mod registry_tools;
mod state_tool;
#[cfg(test)]
mod tools_tests;
pub(crate) mod write;
#[cfg(test)]
mod write_tests;

use super::{ToolContext, ToolDef};
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use serde_json::{json, Value};
use write::KicadCliBom;

const SCHEMATIC: &str = "The project's root schematic or any of its sheets.";

/// The common write contract, appended to every write tool's description.
macro_rules! verify_note {
    () => {
        " Refused while KiCad has the project open (conflict). Before writing, \
         kicad-cli must load the planned files and export the touched variants' BOMs \
         as predicted; without kicad-cli nothing is written (editor_unavailable). All \
         files change in one transaction."
    };
}

pub fn tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "list_variants",
            "List the project's KiCad 10 design variants from the saved files: every name \
             (from the .kicad_pro registry and the schematic clauses) with its description, \
             and every component resolved for one variant (the default when 'variant' is \
             omitted): value, footprint, fields, dnp, in_bom, on_board, in_pos_files, \
             exclude_from_sim and what the variant overrides. Diagnostics report registry \
             or clause mismatches, orphan clauses, units that disagree, overrides of \
             missing fields, tokens KiCad cannot load, and names that differ only in case. \
             Names are case-sensitive.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": SCHEMATIC },
                    "variant": {
                        "type": "string",
                        "description": "Resolve components for this variant (exact name). Omit for the default."
                    }
                },
                "required": ["schematic"]
            }),
            |args, _ctx| async move { handle_list(args).await }
        ),
        tool!(
            "create_variant",
            concat!(
                "Create a design variant in the project's .kicad_pro registry, as KiCad's \
                 variant selector does; no schematic clause is written (an empty variant \
                 equals the default). Creating an existing name with the same or no \
                 description is a no-op (already_exists); a different description is \
                 refused (use edit_variant). A name that differs only in case from an \
                 existing one is refused, and '< Default >' and 'Default' are reserved.",
                verify_note!()
            ),
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": SCHEMATIC },
                    "name": { "type": "string", "maxLength": 255 },
                    "description": { "type": "string" }
                },
                "required": ["schematic", "name"]
            }),
            |args, ctx| async move { handle_create(args, ctx).await }
        ),
        tool!(
            "edit_variant",
            concat!(
                "Rename a design variant and/or change its description. A rename rewrites \
                 the registry entry and every clause of the current project in every \
                 sheet; text that mentions the old name (e.g. a field) is listed as a \
                 warning, not rewritten. description null or \"\" clears it. Repeating a \
                 finished rename is a no-op (already_renamed). The board is not changed: \
                 run Update PCB from Schematic in KiCad afterwards.",
                verify_note!()
            ),
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": SCHEMATIC },
                    "name": { "type": "string", "description": "The variant's current name (exact)." },
                    "new_name": { "type": "string", "maxLength": 255 },
                    "description": { "type": ["string", "null"] }
                },
                "required": ["schematic", "name"]
            }),
            |args, ctx| async move { handle_edit(args, ctx).await }
        ),
        tool!(
            "delete_variant",
            concat!(
                "Delete a design variant: its registry entry and every clause of the current \
                 project in every sheet. Deleting a name that does not exist in any spelling \
                 is a no-op (already_absent); a case-only match is refused naming the \
                 existing spelling. The board is not changed: run Update PCB from Schematic \
                 in KiCad afterwards.",
                verify_note!()
            ),
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": SCHEMATIC },
                    "name": { "type": "string" }
                },
                "required": ["schematic", "name"]
            }),
            |args, ctx| async move { handle_delete(args, ctx).await }
        ),
        tool!(
            "set_variant_component_state",
            concat!(
                "Set, per design variant, whether a component is fitted (dnp) and override \
                 its fields, for up to 200 items in one all-or-nothing call. 'dnp' is the \
                 variant's effective state ('yes'/'no') or 'inherit' (follow the base). \
                 'fields' maps a field name to its value in that variant, or null/\"\" to \
                 drop the override; only existing fields can be overridden, and Reference \
                 never. Written like KiCad: a value equal to the base is not stored, and a \
                 clause left empty is removed. A reference addresses every unit and every \
                 sheet instance carrying it; a duplicate annotation is refused. The variant \
                 must exist (create_variant).",
                verify_note!()
            ),
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": SCHEMATIC },
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": state_tool::MAX_ITEMS,
                        "items": {
                            "type": "object",
                            "properties": {
                                "variant": { "type": "string" },
                                "reference": { "type": "string" },
                                "dnp": { "type": "string", "enum": ["yes", "no", "inherit"] },
                                "fields": {
                                    "type": "object",
                                    "additionalProperties": { "type": ["string", "null"] }
                                }
                            },
                            "required": ["variant", "reference"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["schematic", "items"]
            }),
            |args, ctx| async move { handle_set_state(args, ctx).await }
        ),
    ]
}

async fn handle_list(args: &Value) -> anyhow::Result<CallToolResult> {
    Ok(registry_tools::run_list(args).await)
}

fn exporter(ctx: &ToolContext) -> KicadCliBom {
    KicadCliBom::from_config(&ctx.config.kicad_cli)
}

async fn handle_create(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    Ok(registry_tools::run_create(args, &exporter(ctx)).await)
}

async fn handle_edit(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    Ok(registry_tools::run_edit(args, &exporter(ctx)).await)
}

async fn handle_delete(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    Ok(registry_tools::run_delete(args, &exporter(ctx)).await)
}

async fn handle_set_state(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    Ok(state_tool::run_set_state(args, &exporter(ctx)).await)
}

/// The optional `variant` argument of an export: absent or null is the
/// default variant; a name must be known to the project exactly (kicad-cli
/// would silently export the default for an unknown or mis-cased name).
pub(crate) fn export_variant(
    args: &Value,
    schematic: &std::path::Path,
) -> Result<Option<(String, model::VariantProject)>, CallToolResult> {
    match args.get("variant") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(name)) => {
            let project = write::load_project(schematic)?;
            registry_tools::require_known(&project, "variant", name)?;
            Ok(Some((name.clone(), project)))
        }
        Some(_) => Err(super::invalid_arg("variant", "must be a string")),
    }
}

/// Schema of the `variant` argument shared by the exports.
pub(crate) fn variant_schema() -> Value {
    json!({
        "type": "string",
        "description": "Export this KiCad 10 design variant (exact, case-sensitive name; see list_variants). Omit for the default variant."
    })
}
