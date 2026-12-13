//! `set_variant_component_state`: per-variant DNP and field overrides for a
//! batch of references, all or nothing.

use super::model::{display, NameMatch, VariantProject};
use super::registry_tools::{
    check_collisions, known_list, prepare_write, prospective, schematic_arg, tri,
};
use super::write::{commit_plan, BomCheck, BomExporter, WritePlan};
use crate::mcp::protocol::CallToolResult;
use crate::outcome::{
    batch_result, refuse_batch, BatchOutcome, ItemFailure, INVALID_ITEM, NOT_FOUND, SAVED_FILE,
};
use crate::tools::invalid_arg;
use konnect_sexp::apply_edits;
use konnect_sexp::variants::{
    plan_clause_state, scan_schematic_variants, ClauseState, DnpChange, StateChange,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const OPERATION: &str = "set_variant_component_state";
pub(crate) const MAX_ITEMS: usize = 200;

/// One validated request: what to change for (variant, reference).
#[derive(Debug, Clone)]
struct Request {
    indexes: Vec<usize>,
    variant: String,
    reference: String,
    dnp: DnpChange,
    /// In request order; later items for the same key must agree.
    fields: Vec<(String, Option<String>)>,
    targets: Vec<Target>,
}

/// One instance row to change, identified independently of byte offsets.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Target {
    file: PathBuf,
    symbol_uuid: Option<String>,
    symbol_unit: Option<u32>,
    path: String,
}

fn parse_dnp(value: &Value) -> Result<Option<DnpChange>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => match text.as_str() {
            "yes" => Ok(Some(DnpChange::Set(true))),
            "no" => Ok(Some(DnpChange::Set(false))),
            "inherit" => Ok(Some(DnpChange::Inherit)),
            other => Err(format!(
                "dnp must be \"yes\", \"no\" or \"inherit\", got '{other}'"
            )),
        },
        _ => Err("dnp must be \"yes\", \"no\" or \"inherit\"".into()),
    }
}

fn parse_fields(value: &Value) -> Result<Vec<(String, Option<String>)>, String> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::Object(map) => map
            .iter()
            .map(|(name, value)| match value {
                Value::Null => Ok((name.clone(), None)),
                Value::String(text) if text.is_empty() => Ok((name.clone(), None)),
                Value::String(text) => Ok((name.clone(), Some(text.clone()))),
                _ => Err(format!("fields.{name} must be a string or null")),
            })
            .collect(),
        _ => Err("fields must be an object of {field: value}".into()),
    }
}

/// Rows of the current project carrying `reference`, or why they cannot be
/// changed.
fn targets(project: &VariantProject, reference: &str) -> Result<Vec<Target>, ItemFailure> {
    let rows: Vec<_> = project
        .own_rows()
        .filter(|row| row.live && row.row.reference == reference)
        .collect();
    if rows.is_empty() {
        return Err(ItemFailure::new(
            0,
            NOT_FOUND,
            format!("no placed symbol has the reference '{reference}' in this project"),
        ));
    }
    // Units of one symbol share reference and lib_id and differ in unit;
    // they may sit on different sheets. Two rows with the same unit number
    // (on any sheet) are a duplicate annotation.
    let lib_ids: BTreeSet<&str> = rows.iter().map(|row| row.symbol.lib_id.as_str()).collect();
    let mut seen = BTreeSet::new();
    let duplicate = rows
        .iter()
        .any(|row| !seen.insert(row.row.unit.or(row.symbol.unit)));
    if lib_ids.len() > 1 || duplicate {
        let paths: Vec<String> = rows
            .iter()
            .map(|row| format!("{} in {}", row.row.path, display(&row.document.path)))
            .collect();
        return Err(ItemFailure::new(
            0,
            "ambiguous_target",
            format!(
                "'{reference}' is carried by more than one symbol ({}); annotate the schematic first",
                paths.join(", ")
            ),
        ));
    }
    Ok(rows
        .iter()
        .map(|row| Target {
            file: row.document.path.clone(),
            symbol_uuid: row.symbol.uuid.clone(),
            symbol_unit: row.symbol.unit,
            path: row.row.path.clone(),
        })
        .collect())
}

fn validate_item(
    project: &VariantProject,
    index: usize,
    item: &Value,
) -> Result<Request, ItemFailure> {
    let invalid = |message: String| ItemFailure::new(index, INVALID_ITEM, message);
    let Some(object) = item.as_object() else {
        return Err(invalid("each item must be an object".into()));
    };
    for key in object.keys() {
        if !matches!(key.as_str(), "variant" | "reference" | "dnp" | "fields") {
            return Err(invalid(format!("unknown key '{key}'")));
        }
    }
    let variant = object
        .get("variant")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("variant is required".into()))?;
    match project.lookup(variant) {
        NameMatch::Exact => {}
        NameMatch::CaseOnly(canonical) => {
            return Err(invalid(format!(
            "no variant '{variant}'; variant names are case-sensitive, did you mean '{canonical}'?"
        )))
        }
        NameMatch::Absent => {
            return Err(invalid(format!(
                "no variant '{variant}' ({}); create it with create_variant first",
                known_list(project)
            )))
        }
    }
    let reference = object
        .get("reference")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("reference is required".into()))?;
    if reference.contains('?') || reference.trim().is_empty() {
        return Err(invalid(format!(
            "'{reference}' is not annotated; annotate the schematic first"
        )));
    }
    let dnp = parse_dnp(object.get("dnp").unwrap_or(&Value::Null)).map_err(invalid)?;
    let fields = parse_fields(object.get("fields").unwrap_or(&Value::Null)).map_err(invalid)?;
    if dnp.is_none() && fields.is_empty() {
        return Err(invalid("give dnp, fields, or both".into()));
    }
    let targets =
        targets(project, reference).map_err(|failure| ItemFailure { index, ..failure })?;
    for (name, _) in &fields {
        if name == "Reference" {
            return Err(invalid(
                "Reference is the instance's reference, not a variant property".into(),
            ));
        }
        let missing = project
            .own_rows()
            .filter(|row| row.live && row.row.reference == reference)
            .any(|row| row.symbol.field(name).is_none());
        if missing {
            return Err(invalid(format!(
                "'{reference}' has no field '{name}'; a variant can only override an existing \
                 field (add it to the symbol first)"
            )));
        }
    }
    Ok(Request {
        indexes: vec![index],
        variant: variant.to_owned(),
        reference: reference.to_owned(),
        dnp: dnp.unwrap_or(DnpChange::Keep),
        fields,
        targets,
    })
}

/// Merge items for the same (variant, reference); refuse disagreeing ones.
fn merge(requests: Vec<Request>) -> (Vec<Request>, Vec<ItemFailure>) {
    let mut merged: Vec<Request> = Vec::new();
    let mut failures = Vec::new();
    for request in requests {
        let index = request.indexes[0];
        let Some(existing) = merged
            .iter_mut()
            .find(|other| other.variant == request.variant && other.reference == request.reference)
        else {
            merged.push(request);
            continue;
        };
        let dnp_clash = request.dnp != DnpChange::Keep
            && existing.dnp != DnpChange::Keep
            && request.dnp != existing.dnp;
        let field_clash = request.fields.iter().find(|(name, value)| {
            existing
                .fields
                .iter()
                .any(|(other, other_value)| other == name && other_value != value)
        });
        if dnp_clash || field_clash.is_some() {
            let what =
                field_clash.map_or_else(|| "dnp".to_owned(), |(name, _)| format!("fields.{name}"));
            failures.push(ItemFailure::new(
                index,
                INVALID_ITEM,
                format!(
                    "{what} for '{}' in '{}' is set differently by item {}",
                    request.reference, request.variant, existing.indexes[0]
                ),
            ));
            continue;
        }
        if request.dnp != DnpChange::Keep {
            existing.dnp = request.dnp;
        }
        for field in request.fields {
            if !existing.fields.contains(&field) {
                existing.fields.push(field);
            }
        }
        existing.indexes.push(index);
    }
    (merged, failures)
}

fn state_json(state: &ClauseState) -> Value {
    if !state.exists {
        return Value::Null;
    }
    let flags: serde_json::Map<String, Value> = state
        .flags
        .iter()
        .map(|(flag, value)| (flag.token().to_owned(), json!(value)))
        .collect();
    let fields: serde_json::Map<String, Value> = state
        .fields
        .iter()
        .map(|(name, value)| (name.clone(), json!(value)))
        .collect();
    json!({ "flags": flags, "fields": fields })
}

pub(crate) async fn run_set_state(args: &Value, exporter: &dyn BomExporter) -> CallToolResult {
    let schematic = tri!(schematic_arg(args));
    let Some(items) = args.get("items").and_then(Value::as_array) else {
        return invalid_arg("items", "expected an array of items");
    };
    if items.is_empty() {
        return invalid_arg("items", "give at least one item");
    }
    if items.len() > MAX_ITEMS {
        return invalid_arg(
            "items",
            &format!("at most {MAX_ITEMS} items per call, got {}", items.len()),
        );
    }
    let requested = items.len();
    let refuse = |error: CallToolResult, root: &std::path::Path| {
        BatchOutcome::new(requested).refuse(&error, None, root)
    };
    let project = match prepare_write(&schematic, OPERATION) {
        Ok(project) => project,
        Err(error) => return refuse(error, &schematic),
    };
    let root = project.root.clone();
    if let Err(error) = check_collisions(&project, OPERATION, None) {
        return refuse(error, &root);
    }

    let mut requests = Vec::new();
    let mut failures = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match validate_item(&project, index, item) {
            Ok(request) => requests.push(request),
            Err(failure) => failures.push(failure),
        }
    }
    let (requests, clashes) = merge(requests);
    failures.extend(clashes);
    if !failures.is_empty() {
        let refusal = invalid_arg(
            "items",
            &format!("{} item(s) refused; nothing was written", failures.len()),
        );
        return refuse_batch(&refusal, failures, requested, &root);
    }

    // Apply each request to fresh scans, so two variants on one row compose.
    let mut sources: BTreeMap<PathBuf, String> = project
        .documents
        .iter()
        .map(|doc| (doc.path.clone(), doc.source.clone()))
        .collect();
    let mut reports = vec![Value::Null; requested];
    for request in &requests {
        let change = StateChange {
            dnp: request.dnp,
            fields: request.fields.clone(),
        };
        let mut first: Option<(ClauseState, ClauseState)> = None;
        let mut changed = false;
        let files: BTreeSet<&PathBuf> = request.targets.iter().map(|target| &target.file).collect();
        for file in files {
            let source = sources[file].clone();
            let scan = match scan_schematic_variants(&source) {
                Ok(scan) => scan,
                Err(error) => {
                    return refuse(
                        super::write::plan_blocked(
                            OPERATION,
                            vec![format!("{}: {error}", display(file))],
                        ),
                        &root,
                    )
                }
            };
            let mut edits = Vec::new();
            for symbol in &scan.symbols {
                for row in &symbol.rows {
                    let hit = row.project == project.project_name
                        && request.targets.iter().any(|target| {
                            &target.file == file
                                && target.symbol_uuid == symbol.uuid
                                && target.symbol_unit == symbol.unit
                                && target.path == row.path
                        });
                    if !hit {
                        continue;
                    }
                    let plan = plan_clause_state(row, symbol, &request.variant, &change);
                    changed |= !plan.edits.is_empty();
                    first.get_or_insert((plan.before.clone(), plan.after.clone()));
                    edits.extend(plan.edits);
                }
            }
            if !edits.is_empty() {
                sources.insert(file.clone(), apply_edits(source, edits));
            }
        }
        let (before, after) = first.unwrap_or_default();
        for &index in &request.indexes {
            reports[index] = json!({
                "index": index,
                "variant": request.variant,
                "reference": request.reference,
                "changed": changed,
                "before": state_json(&before),
                "after": state_json(&after),
            });
        }
    }

    let sheets: BTreeMap<PathBuf, String> = project
        .documents
        .iter()
        .filter(|doc| sources[&doc.path] != doc.source)
        .map(|doc| (doc.path.clone(), sources[&doc.path].clone()))
        .collect();
    let mut checks: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for request in &requests {
        checks
            .entry(request.variant.clone())
            .or_default()
            .extend(request.fields.iter().map(|(name, _)| name.clone()));
    }
    let plan = WritePlan {
        operation: OPERATION,
        sheets,
        project: None,
        checks: checks
            .into_iter()
            .map(|(variant, fields)| BomCheck {
                variant: Some(variant),
                fields: fields.into_iter().collect(),
            })
            .collect(),
    };
    let mut outcome = BatchOutcome::new(requested);
    outcome.applied = (0..requested).collect();
    let body = |written: bool, files: Vec<String>| {
        json!({
            "written": written,
            "files": files,
            "items": reports,
        })
    };
    if plan.sheets.is_empty() {
        return batch_result(body(false, Vec::new()), &outcome, &root, SAVED_FILE);
    }
    let prospective = match prospective(&project, &plan) {
        Ok(prospective) => prospective,
        Err(error) => return refuse(error, &root),
    };
    let reasons = effect_mismatches(&project, &prospective, &requests);
    if !reasons.is_empty() {
        return refuse(super::write::plan_blocked(OPERATION, reasons), &root);
    }
    match commit_plan(&project, &plan, &prospective, exporter).await {
        Ok(files) => {
            outcome.written = true;
            batch_result(body(true, files), &outcome, &root, SAVED_FILE)
        }
        Err(error) => {
            if crate::mcp::error::extract_error_kind(&error).as_deref()
                == Some("mutation_outcome_uncertain")
            {
                BatchOutcome::new(requested).uncertain(error, &root)
            } else {
                refuse(error, &root)
            }
        }
    }
}

/// The resolver on the planned files must show every requested effect.
fn effect_mismatches(
    project: &VariantProject,
    prospective: &VariantProject,
    requests: &[Request],
) -> Vec<String> {
    let mut reasons = Vec::new();
    for request in requests {
        let resolved = prospective.resolve(Some(&request.variant));
        let base = project.resolve(None);
        let Some(component) = resolved.iter().find(|c| c.reference == request.reference) else {
            reasons.push(format!("{} vanished from the plan", request.reference));
            continue;
        };
        let base_component = base.iter().find(|c| c.reference == request.reference);
        let want_dnp = match request.dnp {
            DnpChange::Set(value) => Some(value),
            DnpChange::Inherit => base_component.map(|c| c.dnp),
            DnpChange::Keep => None,
        };
        if want_dnp.is_some_and(|dnp| dnp != component.dnp) {
            reasons.push(format!(
                "{} in '{}': planned DNP is {}",
                request.reference, request.variant, component.dnp
            ));
        }
        for (name, value) in &request.fields {
            let want = value
                .clone()
                .or_else(|| base_component.and_then(|c| c.fields.get(name).cloned()));
            if component.fields.get(name) != want.as_ref() {
                reasons.push(format!(
                    "{} in '{}': planned {name} is {:?}",
                    request.reference,
                    request.variant,
                    component.fields.get(name)
                ));
            }
        }
    }
    reasons
}
