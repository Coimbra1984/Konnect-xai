//! The write path shared by every variant tool (docs/plans/
//! issue-design-variants.md, "Write tools: common rules"): load the saved
//! hierarchy, refuse editor locks and files outside the project, stage the
//! prospective files and have kicad-cli load them, commit every changed file
//! in one transaction and read the result back.

use super::model::{display, ResolvedComponent, SheetSource, VariantProject};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use konnect_sexp::transaction::commit_file_transaction_with_dependencies;
use konnect_sexp::writer::{ensure_kicad_design_document_is_closed, read_consistent};
use konnect_sexp::{FileTransition, SexpError};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

pub(crate) const RECOVERY_HINT: &str =
    "run `konnect transaction status` and `konnect transaction recover` in the project directory";

pub(crate) type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Exports a BOM with kicad-cli. Replaced by a fake in handler tests.
pub(crate) trait BomExporter: Sync {
    /// `Err(reason)` when no kicad-cli can be run.
    fn available(&self) -> Result<(), String>;
    /// CSV text of `sch export bom` for `schematic`, columns `labels`.
    fn export<'a>(
        &'a self,
        schematic: &'a Path,
        variant: Option<&'a str>,
        fields: &'a str,
        labels: &'a str,
    ) -> BoxFuture<'a, anyhow::Result<String>>;
}

/// The installed kicad-cli.
pub(crate) struct KicadCliBom {
    pub cli: PathBuf,
}

impl KicadCliBom {
    pub fn from_config(configured: &str) -> Self {
        Self {
            cli: crate::tools::cli::resolve_cli_executable(configured),
        }
    }
}

impl BomExporter for KicadCliBom {
    fn available(&self) -> Result<(), String> {
        if self.cli.is_file() {
            Ok(())
        } else {
            Err(format!("kicad-cli not found ({})", self.cli.display()))
        }
    }

    fn export<'a>(
        &'a self,
        schematic: &'a Path,
        variant: Option<&'a str>,
        fields: &'a str,
        labels: &'a str,
    ) -> BoxFuture<'a, anyhow::Result<String>> {
        Box::pin(async move {
            let directory = schematic
                .parent()
                .ok_or_else(|| anyhow::anyhow!("staged schematic has no directory"))?;
            let output = directory.join(format!(
                "konnect-verify-{}.csv",
                variant.map_or_else(|| "default".to_owned(), |v| format!("{:x}", fnv(v)))
            ));
            let options = crate::tools::cli::BomOptions {
                fields: Some(fields),
                labels: Some(labels),
                group_by: None,
                exclude_dnp: false,
                variant,
            };
            let cli = self.cli.to_string_lossy();
            crate::tools::cli::export_bom(&cli, schematic, &output, &options).await?;
            Ok(std::fs::read_to_string(&output)?)
        })
    }
}

/// A stable file-name tag for a variant name (any characters allowed).
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

// ─── loading and guards ──────────────────────────────────────────────────────

/// Load the saved hierarchy that `schematic` belongs to.
pub(crate) fn load_project(schematic: &Path) -> Result<VariantProject, CallToolResult> {
    let fail = |error: anyhow::Error| {
        crate::tools::invalid_arg(
            "schematic",
            &format!(
                "cannot read the project of {}: {error:#}",
                schematic.display()
            ),
        )
    };
    let source = read_consistent(schematic).map_err(|error| fail(error.into()))?;
    let sources =
        crate::tools::sch_hierarchy::instances::reference_sources(schematic, &source, &source)
            .map_err(fail)?;
    let sheets = sources
        .documents
        .into_iter()
        .map(|(path, (source, instance_paths))| SheetSource {
            path,
            source,
            instance_paths,
        })
        .collect();
    VariantProject::from_sources(&sources.project_name, sources.project, sheets).map_err(fail)
}

pub(crate) fn plan_blocked(operation: &str, reasons: Vec<String>) -> CallToolResult {
    let message = format!(
        "{operation} refused, nothing written: {}",
        reasons.join("; ")
    );
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.to_owned(),
            reasons,
        },
        message,
    )
}

/// Every file of the project: root, all sheets, and the `.kicad_pro`.
fn project_files(project: &VariantProject) -> Vec<&Path> {
    let mut files: Vec<&Path> = project
        .documents
        .iter()
        .map(|doc| doc.path.as_path())
        .collect();
    if let Some((path, _)) = &project.project_file {
        files.push(path);
    }
    files
}

/// Refuse while KiCad holds any file of the project open.
pub(crate) fn check_locks(project: &VariantProject) -> Result<(), CallToolResult> {
    let locked: Vec<String> = project_files(project)
        .into_iter()
        .filter(|path| ensure_kicad_design_document_is_closed(path).is_err())
        .map(display)
        .collect();
    if locked.is_empty() {
        return Ok(());
    }
    let message = format!(
        "KiCad has the project open ({}). Close the schematic editor (and the PCB \
         editor) or resolve a stale lock only after confirming no editor owns the \
         file, then retry. Nothing was written.",
        locked.join(", ")
    );
    Err(CallToolResult::error_kind(
        ToolErrorKind::Conflict { paths: locked },
        message,
    ))
}

/// Refuse a hierarchy with a file outside the project directory.
pub(crate) fn check_containment(
    project: &VariantProject,
    operation: &str,
) -> Result<(), CallToolResult> {
    let Some(directory) = project.directory() else {
        return Err(plan_blocked(
            operation,
            vec!["the project has no directory".into()],
        ));
    };
    let outside: Vec<String> = project_files(project)
        .into_iter()
        .filter(|path| !path.starts_with(directory))
        .map(|path| {
            format!(
                "{} lies outside the project directory {}",
                display(path),
                display(directory)
            )
        })
        .collect();
    if outside.is_empty() {
        Ok(())
    } else {
        Err(plan_blocked(operation, outside))
    }
}

/// Refuse writes while any clause holds a token KiCad cannot load.
pub(crate) fn check_unknown_tokens(
    project: &VariantProject,
    operation: &str,
) -> Result<(), CallToolResult> {
    let unknown = project.diagnostics().unknown_tokens;
    if unknown.is_empty() {
        return Ok(());
    }
    let reasons = unknown
        .into_iter()
        .map(|item| {
            format!(
                "{}: {} (instance {}) variant '{}' holds the unknown token '{}'; KiCad \
                 cannot load this file. Remove the token in a text editor first",
                item.file, item.reference, item.instance_path, item.variant, item.token
            )
        })
        .collect();
    Err(plan_blocked(operation, reasons))
}

// ─── write plan ──────────────────────────────────────────────────────────────

/// One BOM kicad-cli must reproduce from the staged files.
#[derive(Debug, Clone)]
pub(crate) struct BomCheck {
    /// `None`: the default variant.
    pub variant: Option<String>,
    /// Fields compared besides Reference, Value and DNP.
    pub fields: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct WritePlan {
    pub operation: &'static str,
    /// New sources of the sheets that change.
    pub sheets: BTreeMap<PathBuf, String>,
    /// New `.kicad_pro` source, when it changes.
    pub project: Option<String>,
    pub checks: Vec<BomCheck>,
}

impl WritePlan {
    pub fn is_noop(&self, project: &VariantProject) -> bool {
        let sheets_same = self.sheets.iter().all(|(path, source)| {
            project
                .documents
                .iter()
                .any(|doc| &doc.path == path && &doc.source == source)
        });
        let project_same = match (&self.project, &project.project_file) {
            (None, _) => true,
            (Some(new), Some((_, old))) => new == old,
            (Some(_), None) => false,
        };
        sheets_same && project_same
    }

    /// The project as it will be after the write.
    pub fn prospective(&self, project: &VariantProject) -> anyhow::Result<VariantProject> {
        let sheets = project
            .documents
            .iter()
            .map(|doc| SheetSource {
                path: doc.path.clone(),
                source: self.sheets.get(&doc.path).unwrap_or(&doc.source).clone(),
                instance_paths: doc.instance_paths.clone(),
            })
            .collect();
        let project_file = project.project_file.as_ref().map(|(path, source)| {
            (
                path.clone(),
                self.project.clone().unwrap_or_else(|| source.clone()),
            )
        });
        VariantProject::from_sources(&project.project_name, project_file, sheets)
    }
}

/// Stage, verify with kicad-cli, re-check locks, commit, read back. Returns
/// the written files. The caller has already refused locks, unknown tokens
/// and no-ops, and checked its own intended effects on `prospective`.
pub(crate) async fn commit_plan(
    project: &VariantProject,
    plan: &WritePlan,
    prospective: &VariantProject,
    exporter: &dyn BomExporter,
) -> Result<Vec<String>, CallToolResult> {
    let operation = plan.operation;
    check_unknown_tokens(prospective, operation)?;
    if let Err(reason) = exporter.available() {
        return Err(CallToolResult::error_kind(
            ToolErrorKind::EditorUnavailable {
                editor: "kicad-cli".into(),
                reason: reason.clone(),
            },
            format!(
                "{operation} needs kicad-cli to prove that KiCad loads the result \
                 ({reason}); nothing was written"
            ),
        ));
    }
    verify_staged(project, plan, prospective, exporter).await?;
    // eeschema may have opened the project while kicad-cli ran.
    check_locks(project)?;

    let mut transitions = Vec::new();
    let mut written: Vec<(PathBuf, String)> = Vec::new();
    let mut dependencies = Vec::new();
    for doc in &project.documents {
        match plan.sheets.get(&doc.path) {
            Some(new) if *new != doc.source => {
                transitions.push(FileTransition::replace(&doc.path, &doc.source, new));
                written.push((doc.path.clone(), new.clone()));
            }
            _ => dependencies.push((doc.path.clone(), doc.source.clone())),
        }
    }
    if let Some((path, source)) = &project.project_file {
        match &plan.project {
            Some(new) if new != source => {
                transitions.push(FileTransition::replace(path, source, new));
                written.push((path.clone(), new.clone()));
            }
            _ => dependencies.push((path.clone(), source.clone())),
        }
    }
    let directory = project.directory().unwrap_or(Path::new("."));
    if let Err(error) =
        commit_file_transaction_with_dependencies(directory, transitions, dependencies)
    {
        return Err(commit_error(operation, error));
    }
    for (path, expected) in &written {
        match std::fs::read_to_string(path) {
            Ok(actual) if actual == *expected => {}
            Ok(_) => {
                return Err(uncertain(
                    operation,
                    path,
                    "the file read back differs from the verified bytes",
                ))
            }
            Err(error) => {
                return Err(uncertain(
                    operation,
                    path,
                    &format!("read back failed: {error}"),
                ))
            }
        }
    }
    Ok(written.iter().map(|(path, _)| display(path)).collect())
}

fn uncertain(operation: &str, path: &Path, reason: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::MutationOutcomeUncertain {
            operation: operation.to_owned(),
            path: display(path),
            reason: format!("{reason}; {RECOVERY_HINT}"),
        },
        format!(
            "{operation}: the outcome for {} is uncertain ({reason}). Do not retry blindly; \
             {RECOVERY_HINT}.",
            display(path)
        ),
    )
}

fn commit_error(operation: &str, error: SexpError) -> CallToolResult {
    // A before-image mismatch found before the journal was persisted leaves
    // no journal and no written file: a plain conflict.
    let error = match error {
        SexpError::TransactionConflict { path, journal, .. } if !journal.exists() => {
            SexpError::Conflict { path }
        }
        other => other,
    };
    match error {
        SexpError::Conflict { path } | SexpError::KiCadEditorLocked { path, .. } => {
            CallToolResult::error_kind(
                ToolErrorKind::Conflict {
                    paths: vec![display(&path)],
                },
                format!(
                    "{operation}: {} changed or was opened in KiCad since it was read; \
                     nothing was written. Reload and retry.",
                    display(&path)
                ),
            )
        }
        other => {
            let path = match &other {
                SexpError::TransactionConflict { path, .. }
                | SexpError::MutationOutcomeUncertain { path, .. } => display(path),
                _ => String::new(),
            };
            uncertain(operation, Path::new(&path), &other.to_string())
        }
    }
}

// ─── staged verification ─────────────────────────────────────────────────────

async fn verify_staged(
    project: &VariantProject,
    plan: &WritePlan,
    prospective: &VariantProject,
    exporter: &dyn BomExporter,
) -> Result<(), CallToolResult> {
    let operation = plan.operation;
    let blocked = |reason: String| plan_blocked(operation, vec![reason]);
    let directory = project.directory().unwrap_or(Path::new("."));
    let staging =
        tempfile::tempdir().map_err(|error| blocked(format!("staging failed: {error}")))?;
    let stage = |path: &Path, source: &str| -> std::io::Result<PathBuf> {
        let relative = path.strip_prefix(directory).unwrap_or(path);
        let target = staging.path().join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, source)?;
        Ok(target)
    };
    let mut staged_root = None;
    for doc in &prospective.documents {
        let target = stage(&doc.path, &doc.source)
            .map_err(|error| blocked(format!("staging failed: {error}")))?;
        if doc.path == prospective.root {
            staged_root = Some(target);
        }
    }
    if let Some((path, source)) = &prospective.project_file {
        stage(path, source).map_err(|error| blocked(format!("staging failed: {error}")))?;
    }
    let staged_root = staged_root.ok_or_else(|| blocked("the root sheet was not staged".into()))?;

    let mut reasons = Vec::new();
    let mut checks = plan.checks.clone();
    if !checks.iter().any(|check| check.variant.is_none()) {
        checks.push(BomCheck {
            variant: None,
            fields: Vec::new(),
        });
    }
    for check in &checks {
        let label = check.variant.as_deref().unwrap_or("< Default >");
        // Field names that cannot be a CSV column are left to Value/DNP.
        let fields: Vec<&str> = check
            .fields
            .iter()
            .map(String::as_str)
            .filter(|field| {
                !matches!(*field, "Reference" | "Value") && !field.contains([',', '$', '{', '}'])
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut columns = vec!["Reference", "Value", "${DNP}"];
        columns.extend(&fields);
        let mut labels = vec!["Reference", "Value", "DNP"];
        labels.extend(&fields);
        let csv = match exporter
            .export(
                &staged_root,
                check.variant.as_deref(),
                &columns.join(","),
                &labels.join(","),
            )
            .await
        {
            Ok(csv) => csv,
            Err(error) => {
                reasons.push(format!(
                    "kicad-cli could not load the prospective files (variant {label}): {error:#}"
                ));
                continue;
            }
        };
        let expected = prospective.resolve(check.variant.as_deref());
        for mismatch in compare_bom(&csv, &expected, &fields) {
            reasons.push(format!("variant {label}: {mismatch}"));
        }
    }
    if reasons.is_empty() {
        Ok(())
    } else {
        Err(plan_blocked(operation, reasons))
    }
}

/// Differences between a kicad-cli BOM (columns Reference, Value, DNP and
/// `fields`) and the resolver. A non-empty DNP cell means DNP (KiCad
/// localizes the text).
pub(crate) fn compare_bom(
    csv: &str,
    expected: &[ResolvedComponent],
    fields: &[&str],
) -> Vec<String> {
    let mut reasons = Vec::new();
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(csv.as_bytes());
    let headers: Vec<String> = match reader.headers() {
        Ok(headers) => headers.iter().map(str::to_owned).collect(),
        Err(error) => return vec![format!("unreadable BOM: {error}")],
    };
    let column = |name: &str| headers.iter().position(|header| header == name);
    let (Some(reference), Some(value), Some(dnp)) =
        (column("Reference"), column("Value"), column("DNP"))
    else {
        return vec![format!(
            "BOM columns {headers:?} lack Reference, Value or DNP"
        )];
    };
    let mut rows: BTreeMap<String, csv::StringRecord> = BTreeMap::new();
    for record in reader.records() {
        match record {
            Ok(record) => {
                let key = record.get(reference).unwrap_or_default().to_owned();
                rows.insert(key, record);
            }
            Err(error) => reasons.push(format!("unreadable BOM row: {error}")),
        }
    }
    // KiCad leaves virtual parts (power symbols, flags: `#PWR01`, `#FLG01`)
    // out of every BOM, whatever their in_bom says (kicad-cli 10.0.8).
    let wanted: Vec<&ResolvedComponent> = expected
        .iter()
        .filter(|c| c.in_bom && !c.reference.starts_with('#'))
        .collect();
    for component in &wanted {
        let Some(row) = rows.get(&component.reference) else {
            reasons.push(format!(
                "{} is missing from KiCad's BOM",
                component.reference
            ));
            continue;
        };
        let cell = |index: usize| row.get(index).unwrap_or_default();
        let want_value = component.value.as_deref().unwrap_or_default();
        if cell(value) != want_value {
            reasons.push(format!(
                "{}: KiCad's Value is '{}', expected '{want_value}'",
                component.reference,
                cell(value)
            ));
        }
        let kicad_dnp = !cell(dnp).trim().is_empty();
        if kicad_dnp != component.dnp {
            reasons.push(format!(
                "{}: KiCad's DNP is {kicad_dnp}, expected {}",
                component.reference, component.dnp
            ));
        }
        for field in fields {
            let Some(index) = column(field) else {
                reasons.push(format!("BOM lacks the column {field}"));
                continue;
            };
            let want = component.fields.get(*field).map_or("", String::as_str);
            if cell(index) != want {
                reasons.push(format!(
                    "{}: KiCad's {field} is '{}', expected '{want}'",
                    component.reference,
                    cell(index)
                ));
            }
        }
    }
    let wanted_refs: BTreeSet<&str> = wanted.iter().map(|c| c.reference.as_str()).collect();
    for extra in rows
        .keys()
        .filter(|key| !wanted_refs.contains(key.as_str()))
    {
        reasons.push(format!("{extra} is in KiCad's BOM but not expected"));
    }
    reasons
}
