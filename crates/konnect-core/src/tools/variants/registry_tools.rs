//! `list_variants`, `create_variant`, `edit_variant`, `delete_variant`.

use super::model::{
    check_variant_name, display, with_registry, NameMatch, RegistryEntry, VariantProject,
    DEFAULT_VARIANT_LABEL,
};
use super::write::{
    check_containment, check_locks, check_unknown_tokens, commit_plan, load_project, plan_blocked,
    BomCheck, BomExporter, WritePlan,
};
use crate::mcp::protocol::CallToolResult;
use crate::tools::{invalid_arg, require_str};
use konnect_sexp::writer::SexpEdit;
use konnect_sexp::{apply_edits, quoted};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Unwrap a `Result<T, CallToolResult>` inside a handler returning
/// `CallToolResult`.
macro_rules! tri {
    ($expr:expr) => {
        match $expr {
            Ok(value) => value,
            Err(error) => return error,
        }
    };
}
pub(super) use tri;

pub(super) fn schematic_arg(args: &Value) -> Result<PathBuf, CallToolResult> {
    require_str(args, "schematic").map(PathBuf::from)
}

/// The names a `variant` argument may take, for error messages.
pub(super) fn known_list(project: &VariantProject) -> String {
    let names: Vec<String> = project
        .known_variants()
        .into_iter()
        .map(|variant| format!("'{}'", variant.name))
        .collect();
    if names.is_empty() {
        "the project has no variants".into()
    } else {
        format!("known variants: {}", names.join(", "))
    }
}

/// Resolve an existing variant name exactly, or explain why not.
pub(super) fn require_known(
    project: &VariantProject,
    field: &str,
    name: &str,
) -> Result<(), CallToolResult> {
    match project.lookup(name) {
        NameMatch::Exact => Ok(()),
        NameMatch::CaseOnly(canonical) => Err(invalid_arg(
            field,
            &format!(
                "no variant '{name}'; variant names are case-sensitive, did you mean '{canonical}'?"
            ),
        )),
        NameMatch::Absent => Err(invalid_arg(
            field,
            &format!("no variant '{name}' ({})", known_list(project)),
        )),
    }
}

/// Write tools refuse while names that differ only in case coexist, except
/// a rename or delete of one of them, which resolves the collision.
pub(super) fn check_collisions(
    project: &VariantProject,
    operation: &str,
    resolving: Option<&str>,
) -> Result<(), CallToolResult> {
    let collisions = project.case_collisions();
    if collisions.is_empty()
        || resolving.is_some_and(|name| {
            collisions
                .iter()
                .any(|group| group.iter().any(|n| n == name))
        })
    {
        return Ok(());
    }
    Err(plan_blocked(
        operation,
        collisions
            .into_iter()
            .map(|group| {
                format!(
                    "the variants {} differ only in case; KiCad's board merges them. \
                     Rename or delete one of them first",
                    group.join(" / ")
                )
            })
            .collect(),
    ))
}

/// Guards every write tool runs before planning.
pub(super) fn prepare_write(
    schematic: &std::path::Path,
    operation: &str,
) -> Result<VariantProject, CallToolResult> {
    let project = load_project(schematic)?;
    check_locks(&project)?;
    check_containment(&project, operation)?;
    check_unknown_tokens(&project, operation)?;
    Ok(project)
}

fn project_source(project: &VariantProject, operation: &str) -> Result<String, CallToolResult> {
    project
        .project_file
        .as_ref()
        .map(|(_, source)| source.clone())
        .ok_or_else(|| {
            invalid_arg(
                "schematic",
                &format!(
                    "{operation} needs the project's .kicad_pro (the variant registry lives \
                     there); this schematic has none"
                ),
            )
        })
}

fn registry_json(
    source: &str,
    entries: &[RegistryEntry],
    operation: &str,
) -> Result<String, CallToolResult> {
    with_registry(source, entries).map_err(|error| {
        plan_blocked(
            operation,
            vec![format!("cannot update the .kicad_pro: {error}")],
        )
    })
}

/// The saved `.kicad_pcb` of the project still lists `name` as a variant.
fn board_lists(project: &VariantProject, name: &str) -> bool {
    let Some((pro, _)) = &project.project_file else {
        return false;
    };
    let board = pro.with_extension("kicad_pcb");
    std::fs::read_to_string(board)
        .ok()
        .and_then(|source| konnect_sexp::parse_sexp(&source).ok())
        .is_some_and(|tree| {
            tree.find("variants").is_some_and(|variants| {
                variants
                    .find_all("variant")
                    .iter()
                    .any(|variant| variant.find_str("name") == Some(name))
            })
        })
}

const UPDATE_PCB: &str = "the saved board still lists this variant; run Tools > Update PCB from \
     Schematic in KiCad and save the board";

fn json_result(value: Value) -> CallToolResult {
    CallToolResult::json(&value)
}

// ─── list_variants ───────────────────────────────────────────────────────────

pub(crate) async fn run_list(args: &Value) -> CallToolResult {
    let schematic = tri!(schematic_arg(args));
    let project = tri!(load_project(&schematic));
    let variant = match args.get("variant") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => {
            tri!(require_known(&project, "variant", name));
            Some(name.as_str())
        }
        Some(_) => return invalid_arg("variant", "must be a string"),
    };
    let mut body = json!({
        "schematic": display(&project.root),
        "project": project.project_name,
        "source": "saved_files",
        "variants": project.known_variants(),
        "variant": variant.unwrap_or(DEFAULT_VARIANT_LABEL),
        "components": project.resolve(variant),
        "diagnostics": project.diagnostics(),
    });
    if check_locks(&project).is_err() {
        body["note"] =
            json!("KiCad has this project open: the saved files shown here may lag unsaved edits");
    }
    json_result(body)
}

// ─── create_variant ──────────────────────────────────────────────────────────

const CREATE: &str = "create_variant";

pub(crate) async fn run_create(args: &Value, exporter: &dyn BomExporter) -> CallToolResult {
    let schematic = tri!(schematic_arg(args));
    let name = tri!(require_str(args, "name")).to_owned();
    if let Err(reason) = check_variant_name(&name) {
        return invalid_arg("name", &reason);
    }
    let description = match args.get("description") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return invalid_arg("description", "must be a string"),
    };
    let project = tri!(load_project(&schematic));
    let source = tri!(project_source(&project, CREATE));
    let mut entries = project.registry.entries.clone();
    match project.lookup(&name) {
        NameMatch::CaseOnly(canonical) => {
            return plan_blocked(
                CREATE,
                vec![format!(
                    "'{name}' differs only in case from the existing variant '{canonical}'; \
                     KiCad's board would merge the two"
                )],
            )
        }
        NameMatch::Exact => {
            if let Some(entry) = entries.iter().find(|entry| entry.name == name) {
                let wanted = description.as_deref().filter(|text| !text.is_empty());
                if description.is_some() && wanted != entry.description.as_deref() {
                    return plan_blocked(
                        CREATE,
                        vec![format!(
                            "'{name}' exists with another description; use edit_variant to change it"
                        )],
                    );
                }
                return json_result(json!({
                    "written": false,
                    "already_exists": true,
                    "name": name,
                }));
            }
            // Known from clauses only: register it.
        }
        NameMatch::Absent => {}
    }
    tri!(check_locks(&project));
    tri!(check_containment(&project, CREATE));
    tri!(check_unknown_tokens(&project, CREATE));
    tri!(check_collisions(&project, CREATE, None));
    entries.push(RegistryEntry {
        name: name.clone(),
        description: description.filter(|text| !text.is_empty()),
    });
    let plan = WritePlan {
        operation: CREATE,
        sheets: BTreeMap::new(),
        project: Some(tri!(registry_json(&source, &entries, CREATE))),
        checks: Vec::new(),
    };
    let prospective = tri!(prospective(&project, &plan));
    if !prospective
        .registry
        .entries
        .iter()
        .any(|entry| entry.name == name)
    {
        return plan_blocked(
            CREATE,
            vec!["the prospective registry lacks the new name".into()],
        );
    }
    let files = tri!(commit_plan(&project, &plan, &prospective, exporter).await);
    json_result(json!({
        "written": true,
        "name": name,
        "files": files,
        "note": "the variant equals the default until set_variant_component_state overrides a part",
    }))
}

pub(super) fn prospective(
    project: &VariantProject,
    plan: &WritePlan,
) -> Result<VariantProject, CallToolResult> {
    plan.prospective(project).map_err(|error| {
        plan_blocked(
            plan.operation,
            vec![format!("the planned files do not parse: {error:#}")],
        )
    })
}

// ─── edit_variant ────────────────────────────────────────────────────────────

const EDIT: &str = "edit_variant";

pub(crate) async fn run_edit(args: &Value, exporter: &dyn BomExporter) -> CallToolResult {
    let schematic = tri!(schematic_arg(args));
    let name = tri!(require_str(args, "name")).to_owned();
    let new_name = match args.get("new_name") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            if let Err(reason) = check_variant_name(text) {
                return invalid_arg("new_name", &reason);
            }
            Some(text.clone())
        }
        Some(_) => return invalid_arg("new_name", "must be a string"),
    };
    // Absent: unchanged; null or "": cleared.
    let description: Option<Option<String>> = match args.get("description") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(text)) => Some(Some(text.clone()).filter(|text| !text.is_empty())),
        Some(_) => return invalid_arg("description", "must be a string or null"),
    };
    if new_name.is_none() && description.is_none() {
        return invalid_arg("new_name", "give new_name, description, or both");
    }
    let project = tri!(load_project(&schematic));
    let source = tri!(project_source(&project, EDIT));
    match project.lookup(&name) {
        NameMatch::Exact => {}
        NameMatch::CaseOnly(canonical) => {
            return invalid_arg(
                "name",
                &format!(
                    "no variant '{name}'; variant names are case-sensitive, did you mean '{canonical}'?"
                ),
            )
        }
        NameMatch::Absent => {
            if let Some(target) = &new_name {
                if project.lookup(target) == NameMatch::Exact {
                    return json_result(json!({
                        "written": false,
                        "already_renamed": true,
                        "name": target,
                    }));
                }
            }
            return invalid_arg("name", &format!("no variant '{name}' ({})", known_list(&project)));
        }
    }
    let rename = new_name.filter(|target| *target != name);
    if let Some(target) = &rename {
        let clash = project.known_variants().into_iter().find(|variant| {
            variant.name != name && variant.name.to_lowercase() == target.to_lowercase()
        });
        if let Some(existing) = clash {
            let reason = if existing.name == *target {
                format!("a variant '{target}' already exists")
            } else {
                format!(
                    "'{target}' differs only in case from the existing variant '{}'; KiCad's \
                     board would merge the two",
                    existing.name
                )
            };
            return plan_blocked(EDIT, vec![reason]);
        }
    }
    tri!(check_locks(&project));
    tri!(check_containment(&project, EDIT));
    tri!(check_unknown_tokens(&project, EDIT));
    tri!(check_collisions(
        &project,
        EDIT,
        rename.as_ref().map(|_| name.as_str())
    ));

    let final_name = rename.clone().unwrap_or_else(|| name.clone());
    let mut entries = project.registry.entries.clone();
    let current = entries.iter().position(|entry| entry.name == name);
    let old_description = current.and_then(|index| entries[index].description.clone());
    let entry = RegistryEntry {
        name: final_name.clone(),
        description: description.clone().unwrap_or(old_description),
    };
    match current {
        Some(index) => entries[index] = entry,
        None => entries.push(entry),
    }

    // Rename every clause of the current project, in every sheet.
    let mut sheets = BTreeMap::new();
    let mut clauses_renamed = BTreeMap::new();
    if let Some(target) = &rename {
        for doc in &project.documents {
            let edits: Vec<SexpEdit> = doc
                .scan
                .symbols
                .iter()
                .flat_map(|symbol| &symbol.rows)
                .filter(|row| row.project == project.project_name)
                .flat_map(|row| &row.clauses)
                .filter(|clause| clause.name == name)
                .map(|clause| {
                    SexpEdit::replace(clause.name_span.0, clause.name_span.1, quoted(target))
                })
                .collect();
            if !edits.is_empty() {
                clauses_renamed.insert(display(&doc.path), edits.len());
                sheets.insert(doc.path.clone(), apply_edits(doc.source.clone(), edits));
            }
        }
    }
    let plan = WritePlan {
        operation: EDIT,
        sheets,
        project: Some(tri!(registry_json(&source, &entries, EDIT))),
        checks: rename
            .iter()
            .map(|target| BomCheck {
                variant: Some(target.clone()),
                fields: overridden_fields(&project, &name),
            })
            .collect(),
    };
    if plan.is_noop(&project) {
        return json_result(json!({ "written": false, "name": final_name }));
    }
    let prospective = tri!(prospective(&project, &plan));
    if rename.is_some()
        && project.lookup(&name) == NameMatch::Exact
        && prospective.lookup(&name) == NameMatch::Exact
    {
        return plan_blocked(
            EDIT,
            vec![format!("'{name}' is still present after the rename")],
        );
    }
    let files = tri!(commit_plan(&project, &plan, &prospective, exporter).await);
    let mut warnings = Vec::new();
    if rename.is_some() {
        warnings.extend(literal_mentions(&project, &name));
        if board_lists(&project, &name) {
            warnings.push(UPDATE_PCB.to_owned());
        }
    }
    json_result(json!({
        "written": true,
        "name": final_name,
        "renamed_from": rename.as_ref().map(|_| name.clone()),
        "clauses_renamed": clauses_renamed,
        "files": files,
        "warnings": warnings,
    }))
}

/// Fields overridden by `variant`'s clauses (compared in the BOM check).
pub(super) fn overridden_fields(project: &VariantProject, variant: &str) -> Vec<String> {
    project
        .own_rows()
        .flat_map(|row| row.row.clauses.iter())
        .filter(|clause| clause.name == variant)
        .flat_map(|clause| clause.fields().map(|(name, _)| name.to_owned()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Symbol fields that contain the old name literally (`${VARIANT}` and
/// text are not rewritten by a rename).
fn literal_mentions(project: &VariantProject, name: &str) -> Vec<String> {
    let mut mentions = Vec::new();
    for row in project.own_rows().filter(|row| row.live) {
        for (field, value) in &row.symbol.fields {
            if value.contains(name) {
                mentions.push(format!(
                    "{} field {field} contains the old name literally: '{value}'",
                    row.row.reference
                ));
            }
        }
    }
    mentions.sort();
    mentions.dedup();
    mentions
}

// ─── delete_variant ──────────────────────────────────────────────────────────

const DELETE: &str = "delete_variant";

pub(crate) async fn run_delete(args: &Value, exporter: &dyn BomExporter) -> CallToolResult {
    let schematic = tri!(schematic_arg(args));
    let name = tri!(require_str(args, "name")).to_owned();
    let project = tri!(load_project(&schematic));
    match project.lookup(&name) {
        NameMatch::Exact => {}
        NameMatch::CaseOnly(canonical) => {
            return invalid_arg(
                "name",
                &format!(
                    "no variant '{name}'; variant names are case-sensitive, did you mean '{canonical}'?"
                ),
            )
        }
        NameMatch::Absent => {
            return json_result(json!({
                "written": false,
                "already_absent": true,
                "name": name,
            }))
        }
    }
    let source = tri!(project_source(&project, DELETE));
    tri!(check_locks(&project));
    tri!(check_containment(&project, DELETE));
    tri!(check_unknown_tokens(&project, DELETE));
    tri!(check_collisions(&project, DELETE, Some(&name)));

    let entries: Vec<RegistryEntry> = project
        .registry
        .entries
        .iter()
        .filter(|entry| entry.name != name)
        .cloned()
        .collect();
    let mut sheets = BTreeMap::new();
    let mut clauses_removed = BTreeMap::new();
    for doc in &project.documents {
        let edits: Vec<SexpEdit> = doc
            .scan
            .symbols
            .iter()
            .flat_map(|symbol| &symbol.rows)
            .filter(|row| row.project == project.project_name)
            .flat_map(|row| &row.clauses)
            .filter(|clause| clause.name == name)
            .map(|clause| SexpEdit::delete(clause.removal.0, clause.removal.1))
            .collect();
        if !edits.is_empty() {
            clauses_removed.insert(display(&doc.path), edits.len());
            sheets.insert(doc.path.clone(), apply_edits(doc.source.clone(), edits));
        }
    }
    let plan = WritePlan {
        operation: DELETE,
        sheets,
        project: Some(tri!(registry_json(&source, &entries, DELETE))),
        checks: Vec::new(),
    };
    let prospective = tri!(prospective(&project, &plan));
    if prospective.lookup(&name) == NameMatch::Exact {
        return plan_blocked(
            DELETE,
            vec![format!("'{name}' is still present after the delete")],
        );
    }
    let files = tri!(commit_plan(&project, &plan, &prospective, exporter).await);
    let mut warnings = Vec::new();
    if board_lists(&project, &name) {
        warnings.push(UPDATE_PCB.to_owned());
    }
    json_result(json!({
        "written": true,
        "name": name,
        "clauses_removed": clauses_removed,
        "files": files,
        "warnings": warnings,
    }))
}
