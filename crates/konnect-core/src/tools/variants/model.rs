//! A project's design variants as saved on disk: the `.kicad_pro` registry
//! (`schematic.variants`), the clauses of every sheet of the hierarchy, the
//! name rules, the resolver (base overlaid with one variant) and the
//! diagnostics `list_variants` reports.
//! See docs/plans/issue-design-variants.md.

use konnect_sexp::variants::{
    scan_schematic_variants, ClauseFlag, InstanceRow, PlacedSymbol, VariantScan,
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The default variant as KiCad's selector shows it.
pub(crate) const DEFAULT_VARIANT_LABEL: &str = "< Default >";
pub(crate) const MAX_NAME_CHARS: usize = 255;

/// One sheet file of the hierarchy as read.
#[derive(Debug, Clone)]
pub(crate) struct SheetSource {
    pub path: PathBuf,
    pub source: String,
    /// The hierarchy instance paths this file is placed at.
    pub instance_paths: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct SheetDocument {
    pub path: PathBuf,
    pub source: String,
    pub instance_paths: BTreeSet<String>,
    pub scan: VariantScan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RegistryEntry {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Registry {
    pub entries: Vec<RegistryEntry>,
    /// Names under a top-level `"variants"` key (never KiCad's location).
    pub legacy: Vec<String>,
}

/// Read `schematic.variants` (and a legacy top-level key) from a project.
pub(crate) fn registry_entries(project: &Value) -> Registry {
    let entries = project
        .pointer("/schematic/variants")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(RegistryEntry {
                        name: item.get("name")?.as_str()?.to_owned(),
                        description: item
                            .get("description")
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty())
                            .map(str::to_owned),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let legacy = project
        .get("variants")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| match item {
                    Value::String(name) => Some(name.clone()),
                    other => other.get("name")?.as_str().map(str::to_owned),
                })
                .collect()
        })
        .unwrap_or_default();
    Registry { entries, legacy }
}

/// The project source with `schematic.variants` replaced by `entries`, as
/// KiCad writes it: sorted by name, `description` omitted when empty, keys
/// alphabetical. Everything else is kept.
pub(crate) fn with_registry(source: &str, entries: &[RegistryEntry]) -> anyhow::Result<String> {
    let mut project: Value = serde_json::from_str(source)?;
    let root = project
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("the project file is not a JSON object"))?;
    let schematic = root
        .entry("schematic")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("the project's \"schematic\" is not an object"))?;
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let items = sorted
        .into_iter()
        .map(|entry| {
            let mut object = Map::new();
            if let Some(description) = entry.description.filter(|text| !text.is_empty()) {
                object.insert("description".into(), Value::String(description));
            }
            object.insert("name".into(), Value::String(entry.name));
            Value::Object(object)
        })
        .collect();
    let items = Value::Array(items);
    // Nothing to change: keep the bytes (line endings, number spelling, key
    // order) instead of re-serializing an identical registry.
    if schematic.get("variants") == Some(&items) {
        return Ok(source.to_owned());
    }
    schematic.insert("variants".into(), items);
    Ok(format!("{}\n", serde_json::to_string_pretty(&project)?))
}

/// The name rules for a new name (create, rename target).
pub(crate) fn check_variant_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("variant names cannot be empty".into());
    }
    if name.trim() != name {
        return Err(format!("{name:?} has leading or trailing whitespace"));
    }
    if name.chars().any(char::is_control) {
        return Err(format!("{name:?} contains a control character"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!(
            "variant names have at most {MAX_NAME_CHARS} characters"
        ));
    }
    if name == DEFAULT_VARIANT_LABEL || name.eq_ignore_ascii_case("Default") {
        return Err(format!(
            "'{name}' is reserved for KiCad's default variant ({DEFAULT_VARIANT_LABEL})"
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NameMatch {
    Exact,
    /// Known only in another spelling (the canonical one is given).
    CaseOnly(String),
    Absent,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct KnownVariant {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub in_registry: bool,
    pub in_clauses: bool,
    /// References with a clause for this variant (live rows only).
    pub components_overridden: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub(crate) struct Overrides {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub flags: BTreeMap<String, bool>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
}

impl Overrides {
    pub fn is_empty(&self) -> bool {
        self.flags.is_empty() && self.fields.is_empty()
    }
}

/// One reference with one variant applied (multi-unit merged).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ResolvedComponent {
    pub reference: String,
    pub value: Option<String>,
    pub footprint: Option<String>,
    pub fields: BTreeMap<String, String>,
    pub dnp: bool,
    pub in_bom: bool,
    pub on_board: bool,
    pub in_pos_files: bool,
    pub exclude_from_sim: bool,
    #[serde(skip_serializing_if = "Overrides::is_empty")]
    pub overrides: Overrides,
    pub instance_paths: Vec<String>,
    #[serde(skip)]
    pub units: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct ClauseItem {
    pub file: String,
    pub instance_path: String,
    pub reference: String,
    pub variant: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct TokenItem {
    pub file: String,
    pub instance_path: String,
    pub reference: String,
    pub variant: String,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct FieldItem {
    pub file: String,
    pub instance_path: String,
    pub reference: String,
    pub variant: String,
    pub field: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct UnitConflict {
    pub variant: String,
    pub reference: String,
    pub instance_path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct ForeignRow {
    pub file: String,
    pub project: String,
    pub instance_path: String,
    pub reference: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub(crate) struct Diagnostics {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub registry_only: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clauses_only: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub orphan_clauses: Vec<ClauseItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicting_units: Vec<UnitConflict>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub override_of_missing_field: Vec<FieldItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unverified_clauses: Vec<TokenItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unknown_tokens: Vec<TokenItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub case_collisions: Vec<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub legacy_registry_location: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub foreign_project_rows: Vec<ForeignRow>,
}

impl Diagnostics {
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A row of the current project, located in the hierarchy.
#[derive(Clone, Copy)]
pub(crate) struct RowRef<'a> {
    pub document: &'a SheetDocument,
    pub symbol: &'a PlacedSymbol,
    pub row: &'a InstanceRow,
    /// The row's instance path is one of its file's placements.
    pub live: bool,
}

/// Everything the variant tools read from one project.
#[derive(Debug, Clone)]
pub(crate) struct VariantProject {
    pub project_name: String,
    /// The root sheet (instance path `/<uuid>`), the file kicad-cli loads.
    pub root: PathBuf,
    pub project_file: Option<(PathBuf, String)>,
    pub documents: Vec<SheetDocument>,
    pub registry: Registry,
}

impl VariantProject {
    pub fn from_sources(
        project_name: &str,
        project_file: Option<(PathBuf, String)>,
        sheets: Vec<SheetSource>,
    ) -> anyhow::Result<Self> {
        let registry = match &project_file {
            Some((path, source)) => {
                let json: Value = serde_json::from_str(source).map_err(|error| {
                    anyhow::anyhow!("{} is not valid JSON: {error}", path.display())
                })?;
                registry_entries(&json)
            }
            None => Registry::default(),
        };
        let root = sheets
            .iter()
            .find(|sheet| {
                sheet
                    .instance_paths
                    .iter()
                    .any(|path| path.matches('/').count() == 1)
            })
            .or(sheets.first())
            .map(|sheet| sheet.path.clone())
            .ok_or_else(|| anyhow::anyhow!("the project has no schematic"))?;
        let mut documents = Vec::new();
        for sheet in sheets {
            let scan = scan_schematic_variants(&sheet.source)
                .map_err(|error| anyhow::anyhow!("{}: {error}", sheet.path.display()))?;
            documents.push(SheetDocument {
                path: sheet.path,
                source: sheet.source,
                instance_paths: sheet.instance_paths,
                scan,
            });
        }
        documents.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            project_name: project_name.to_owned(),
            root,
            project_file,
            documents,
            registry,
        })
    }

    /// Every row of the current project, live or orphaned.
    pub fn own_rows(&self) -> impl Iterator<Item = RowRef<'_>> {
        self.documents.iter().flat_map(move |document| {
            document.scan.symbols.iter().flat_map(move |symbol| {
                symbol
                    .rows
                    .iter()
                    .filter(move |row| row.project == self.project_name)
                    .map(move |row| RowRef {
                        document,
                        symbol,
                        row,
                        live: document.instance_paths.contains(&row.path),
                    })
            })
        })
    }

    fn live_rows(&self) -> impl Iterator<Item = RowRef<'_>> {
        self.own_rows().filter(|row| row.live)
    }

    fn clause_names(&self) -> BTreeSet<String> {
        self.own_rows()
            .flat_map(|row| row.row.clauses.iter().map(|clause| clause.name.clone()))
            .collect()
    }

    /// Registry and clause names, sorted, with their sources.
    pub fn known_variants(&self) -> Vec<KnownVariant> {
        let clause_names = self.clause_names();
        let mut names: BTreeSet<String> = clause_names.clone();
        names.extend(self.registry.entries.iter().map(|entry| entry.name.clone()));
        names
            .into_iter()
            .map(|name| {
                let entry = self
                    .registry
                    .entries
                    .iter()
                    .find(|entry| entry.name == name);
                let overridden: BTreeSet<&str> = self
                    .live_rows()
                    .filter(|row| row.row.clauses.iter().any(|clause| clause.name == name))
                    .map(|row| row.row.reference.as_str())
                    .collect();
                KnownVariant {
                    description: entry.and_then(|entry| entry.description.clone()),
                    in_registry: entry.is_some(),
                    in_clauses: clause_names.contains(&name),
                    components_overridden: overridden.len(),
                    name,
                }
            })
            .collect()
    }

    pub fn lookup(&self, name: &str) -> NameMatch {
        let known = self.known_variants();
        if known.iter().any(|variant| variant.name == name) {
            return NameMatch::Exact;
        }
        let lower = name.to_lowercase();
        known
            .into_iter()
            .find(|variant| variant.name.to_lowercase() == lower)
            .map_or(NameMatch::Absent, |variant| {
                NameMatch::CaseOnly(variant.name)
            })
    }

    /// Groups of known names that differ only in case.
    pub fn case_collisions(&self) -> Vec<Vec<String>> {
        let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for variant in self.known_variants() {
            groups
                .entry(variant.name.to_lowercase())
                .or_default()
                .push(variant.name);
        }
        groups
            .into_values()
            .filter(|group| group.len() > 1)
            .collect()
    }

    #[cfg(test)]
    pub fn has_unknown_tokens(&self) -> bool {
        !self.diagnostics().unknown_tokens.is_empty()
    }

    /// Every live reference with `variant` applied (`None`: the default).
    pub fn resolve(&self, variant: Option<&str>) -> Vec<ResolvedComponent> {
        let mut by_reference: BTreeMap<String, ResolvedComponent> = BTreeMap::new();
        for row in self.live_rows() {
            let clause =
                variant.and_then(|name| row.row.clauses.iter().find(|clause| clause.name == name));
            let entry = by_reference
                .entry(row.row.reference.clone())
                .or_insert_with(|| resolve_row(row.symbol, clause, &row.row.reference));
            if !entry.instance_paths.contains(&row.row.path) {
                entry.instance_paths.push(row.row.path.clone());
            }
            if let Some(unit) = row.row.unit.or(row.symbol.unit) {
                if !entry.units.contains(&unit) {
                    entry.units.push(unit);
                }
            }
        }
        let mut components: Vec<_> = by_reference.into_values().collect();
        for component in &mut components {
            component.units.sort_unstable();
            component.instance_paths.sort();
        }
        components.sort_by(|a, b| natural_cmp(&a.reference, &b.reference));
        components
    }

    pub fn diagnostics(&self) -> Diagnostics {
        let mut diagnostics = Diagnostics::default();
        let clause_names = self.clause_names();
        diagnostics.registry_only = self
            .registry
            .entries
            .iter()
            .filter(|entry| !clause_names.contains(&entry.name))
            .map(|entry| entry.name.clone())
            .collect();
        diagnostics.clauses_only = clause_names
            .iter()
            .filter(|name| {
                !self
                    .registry
                    .entries
                    .iter()
                    .any(|entry| &entry.name == *name)
            })
            .cloned()
            .collect();
        diagnostics.case_collisions = self.case_collisions();
        diagnostics.legacy_registry_location = self.registry.legacy.clone();

        for document in &self.documents {
            for symbol in &document.scan.symbols {
                for row in &symbol.rows {
                    if row.project != self.project_name {
                        diagnostics.foreign_project_rows.push(ForeignRow {
                            file: display(&document.path),
                            project: row.project.clone(),
                            instance_path: row.path.clone(),
                            reference: row.reference.clone(),
                        });
                    }
                }
            }
        }

        for row in self.own_rows() {
            let file = display(&row.document.path);
            for clause in &row.row.clauses {
                let item = || ClauseItem {
                    file: file.clone(),
                    instance_path: row.row.path.clone(),
                    reference: row.row.reference.clone(),
                    variant: clause.name.clone(),
                };
                let token_item = |token: &str| TokenItem {
                    file: file.clone(),
                    instance_path: row.row.path.clone(),
                    reference: row.row.reference.clone(),
                    variant: clause.name.clone(),
                    token: token.to_owned(),
                };
                for token in clause.unknown_tokens() {
                    diagnostics.unknown_tokens.push(token_item(token));
                }
                if !row.live {
                    diagnostics.orphan_clauses.push(item());
                    continue;
                }
                for flag in [
                    ClauseFlag::ExcludeFromSim,
                    ClauseFlag::OnBoard,
                    ClauseFlag::InPosFiles,
                ] {
                    if clause.flag(flag).is_some() {
                        diagnostics
                            .unverified_clauses
                            .push(token_item(flag.token()));
                    }
                }
                for (field, _) in clause.fields() {
                    if row.symbol.field(field).is_none() {
                        diagnostics.override_of_missing_field.push(FieldItem {
                            file: file.clone(),
                            instance_path: row.row.path.clone(),
                            reference: row.row.reference.clone(),
                            variant: clause.name.clone(),
                            field: field.to_owned(),
                        });
                    }
                }
            }
        }

        // Units of one symbol (same instance path and reference, same
        // lib_id) whose clauses for one variant disagree.
        let mut units: BTreeMap<(String, String, String), Vec<RowRef<'_>>> = BTreeMap::new();
        for row in self.live_rows() {
            units
                .entry((
                    row.row.path.clone(),
                    row.row.reference.clone(),
                    row.symbol.lib_id.clone(),
                ))
                .or_default()
                .push(row);
        }
        for ((path, reference, _), rows) in units {
            if rows.len() < 2 {
                continue;
            }
            let names: BTreeSet<&str> = rows
                .iter()
                .flat_map(|row| row.row.clauses.iter().map(|clause| clause.name.as_str()))
                .collect();
            for name in names {
                let states: Vec<_> = rows
                    .iter()
                    .map(|row| {
                        row.row
                            .clauses
                            .iter()
                            .find(|clause| clause.name == name)
                            .map(|clause| (clause_flags(clause), clause_fields(clause)))
                    })
                    .collect();
                if states.windows(2).any(|pair| pair[0] != pair[1]) {
                    diagnostics.conflicting_units.push(UnitConflict {
                        variant: name.to_owned(),
                        reference: reference.clone(),
                        instance_path: path.clone(),
                    });
                }
            }
        }
        diagnostics
    }

    /// The project directory (journal root and containment boundary).
    pub fn directory(&self) -> Option<&Path> {
        self.project_file
            .as_ref()
            .and_then(|(path, _)| path.parent())
            .or_else(|| self.documents.first().and_then(|doc| doc.path.parent()))
    }
}

fn clause_flags(clause: &konnect_sexp::variants::VariantClause) -> Vec<(ClauseFlag, bool)> {
    ClauseFlag::ALL
        .into_iter()
        .filter_map(|flag| clause.flag(flag).map(|value| (flag, value)))
        .collect()
}

fn clause_fields(clause: &konnect_sexp::variants::VariantClause) -> BTreeMap<String, String> {
    clause
        .fields()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

fn resolve_row(
    symbol: &PlacedSymbol,
    clause: Option<&konnect_sexp::variants::VariantClause>,
    reference: &str,
) -> ResolvedComponent {
    let mut attributes = symbol.base;
    let mut fields: BTreeMap<String, String> = symbol
        .fields
        .iter()
        .filter(|(name, _)| name != "Reference")
        .cloned()
        .collect();
    let mut overrides = Overrides::default();
    if let Some(clause) = clause {
        for flag in ClauseFlag::ALL {
            if let Some(value) = clause.flag(flag) {
                attributes.set(flag, value);
                overrides.flags.insert(flag.token().to_owned(), value);
            }
        }
        for (name, value) in clause.fields() {
            fields.insert(name.to_owned(), value.to_owned());
            overrides.fields.insert(name.to_owned(), value.to_owned());
        }
    }
    ResolvedComponent {
        reference: reference.to_owned(),
        value: fields.get("Value").cloned(),
        footprint: fields.get("Footprint").cloned(),
        fields,
        dnp: attributes.dnp,
        in_bom: attributes.in_bom,
        on_board: attributes.on_board,
        in_pos_files: attributes.in_pos_files,
        exclude_from_sim: attributes.exclude_from_sim,
        overrides,
        instance_paths: Vec::new(),
        units: Vec::new(),
    }
}

pub(crate) fn display(path: &Path) -> String {
    path.display().to_string()
}

/// Reference order as people read it: R2 before R10.
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    fn split(text: &str) -> (&str, Option<u64>, &str) {
        let start = text
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(text.len());
        let digits = text[start..]
            .find(|c: char| !c.is_ascii_digit())
            .map_or(text.len(), |end| start + end);
        (
            &text[..start],
            text[start..digits].parse().ok(),
            &text[digits..],
        )
    }
    let (pa, na, ra) = split(a);
    let (pb, nb, rb) = split(b);
    pa.cmp(pb)
        .then(na.cmp(&nb))
        .then_with(|| ra.cmp(rb))
        .then_with(|| a.cmp(b))
}
