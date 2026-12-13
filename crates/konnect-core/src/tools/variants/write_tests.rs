//! The shared write path: locks, staged kicad-cli verification (faked),
//! transaction, readback (docs/plans/issue-design-variants.md, "Write tools:
//! common rules").

use super::model::{with_registry, RegistryEntry, VariantProject};
use super::write::{
    check_locks, commit_plan, compare_bom, load_project, BomCheck, BomExporter, BoxFuture,
    WritePlan,
};
use crate::mcp::protocol::CallToolResult;
use konnect_sexp::apply_edits;
use konnect_sexp::variants::{plan_clause_state, DnpChange, StateChange};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(super) fn sexp_fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../konnect-sexp/tests/fixtures/variants")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

/// A copy of the GUI golden `stem` as project `ecc83-pp` in a temp dir.
pub(super) fn project_dir(stem: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    for extension in ["kicad_sch", "kicad_pro"] {
        std::fs::write(
            dir.path().join(format!("ecc83-pp.{extension}")),
            sexp_fixture(&format!("gui-10.0.8/{stem}.{extension}")),
        )
        .unwrap();
    }
    let schematic = dir.path().join("ecc83-pp.kicad_sch");
    (dir, schematic)
}

pub(super) fn body(result: &CallToolResult) -> Value {
    match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => serde_json::from_str(text).unwrap(),
        other => panic!("unexpected content {other:?}"),
    }
}

pub(super) fn kind(result: &CallToolResult) -> String {
    body(result)["error"]["kind"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// What the fake kicad-cli does.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Behavior {
    /// Reproduce the resolver's BOM of the staged files (KiCad agrees).
    Agree,
    /// Fail to load (as kicad-cli does on an unknown token).
    LoadFailure,
    /// Report every part fitted (KiCad ignores the clauses).
    IgnoreClauses,
    Missing,
}

pub(super) struct FakeBom {
    pub behavior: Behavior,
    /// Variants exported, in order.
    pub calls: Mutex<Vec<Option<String>>>,
    /// Run while "kicad-cli" works (e.g. create an editor lock).
    pub during: Option<Box<dyn Fn() + Sync>>,
}

impl FakeBom {
    pub fn new(behavior: Behavior) -> Self {
        Self {
            behavior,
            calls: Mutex::new(Vec::new()),
            during: None,
        }
    }
}

impl BomExporter for FakeBom {
    fn available(&self) -> Result<(), String> {
        if self.behavior == Behavior::Missing {
            Err("kicad-cli not found (fake)".into())
        } else {
            Ok(())
        }
    }

    fn export<'a>(
        &'a self,
        schematic: &'a Path,
        variant: Option<&'a str>,
        _fields: &'a str,
        labels: &'a str,
    ) -> BoxFuture<'a, anyhow::Result<String>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(variant.map(str::to_owned));
            if let Some(during) = &self.during {
                during();
            }
            if self.behavior == Behavior::LoadFailure {
                anyhow::bail!("Failed to load schematic (fake)");
            }
            let staged = load_project(schematic)
                .map_err(|error| anyhow::anyhow!("fake load failed: {:?}", body(&error)))?;
            let variant = if self.behavior == Behavior::IgnoreClauses {
                None
            } else {
                variant
            };
            let labels: Vec<&str> = labels.split(',').collect();
            let mut writer = csv::Writer::from_writer(Vec::new());
            writer.write_record(&labels)?;
            for component in staged
                .resolve(variant)
                .into_iter()
                .filter(|c| c.in_bom && !c.reference.starts_with('#'))
            {
                let row: Vec<String> = labels
                    .iter()
                    .map(|label| match *label {
                        "Reference" => component.reference.clone(),
                        "Value" => component.value.clone().unwrap_or_default(),
                        "DNP" => {
                            if component.dnp {
                                "Nicht bestücken".into()
                            } else {
                                String::new()
                            }
                        }
                        field => component.fields.get(field).cloned().unwrap_or_default(),
                    })
                    .collect();
                writer.write_record(&row)?;
            }
            Ok(String::from_utf8(writer.into_inner()?)?)
        })
    }
}

/// A plan that sets R1's Value to 1.5k in Lite and registers Lite.
fn lite_plan(project: &VariantProject) -> WritePlan {
    let doc = &project.documents[0];
    let (symbol, row) = doc
        .scan
        .symbols
        .iter()
        .flat_map(|symbol| symbol.rows.iter().map(move |row| (symbol, row)))
        .find(|(_, row)| row.reference == "R1")
        .unwrap();
    let change = StateChange {
        dnp: DnpChange::Set(true),
        fields: vec![("Value".into(), Some("1.5k".into()))],
    };
    let plan = plan_clause_state(row, symbol, "Lite", &change);
    let sheet = apply_edits(doc.source.clone(), plan.edits);
    let registry = with_registry(
        &project.project_file.as_ref().unwrap().1,
        &[RegistryEntry {
            name: "Lite".into(),
            description: None,
        }],
    )
    .unwrap();
    WritePlan {
        operation: "set_variant_component_state",
        sheets: BTreeMap::from([(doc.path.clone(), sheet)]),
        project: Some(registry),
        checks: vec![BomCheck {
            variant: Some("Lite".into()),
            fields: vec!["Value".into()],
        }],
    }
}

fn snapshot(dir: &Path) -> BTreeMap<String, String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(entry.path()).unwrap_or_default(),
            )
        })
        .collect()
}

async fn run(schematic: &Path, fake: &FakeBom) -> Result<Vec<String>, CallToolResult> {
    let project = load_project(schematic).unwrap();
    let plan = lite_plan(&project);
    let prospective = plan.prospective(&project).unwrap();
    commit_plan(&project, &plan, &prospective, fake).await
}

#[tokio::test]
async fn verified_plan_is_committed_and_read_back() {
    let (dir, schematic) = project_dir("base");
    let fake = FakeBom::new(Behavior::Agree);
    let written = run(&schematic, &fake).await.unwrap();
    assert_eq!(written.len(), 2, "{written:?}");
    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        [Some("Lite".to_owned()), None],
        "variant and default"
    );
    let after = load_project(&schematic).unwrap();
    let lite = after.resolve(Some("Lite"));
    let r1 = lite.iter().find(|c| c.reference == "R1").unwrap();
    assert!(r1.dnp);
    assert_eq!(r1.value.as_deref(), Some("1.5k"));
    assert_eq!(after.registry.entries.len(), 1);
    drop(dir);
}

#[tokio::test]
async fn refusals_write_nothing() {
    for (behavior, expected) in [
        (Behavior::LoadFailure, "plan_blocked"),
        (Behavior::IgnoreClauses, "plan_blocked"),
        (Behavior::Missing, "editor_unavailable"),
    ] {
        let (dir, schematic) = project_dir("base");
        let before = snapshot(dir.path());
        let error = run(&schematic, &FakeBom::new(behavior)).await.unwrap_err();
        assert_eq!(kind(&error), expected, "{:?}", body(&error));
        assert_eq!(snapshot(dir.path()), before);
    }
}

#[tokio::test]
async fn a_mismatch_names_the_reference() {
    let (_dir, schematic) = project_dir("base");
    let error = run(&schematic, &FakeBom::new(Behavior::IgnoreClauses))
        .await
        .unwrap_err();
    let reasons = body(&error)["error"]["reasons"].to_string();
    assert!(reasons.contains("R1"), "{reasons}");
}

#[tokio::test]
async fn editor_locks_on_any_project_file_refuse() {
    for locked in ["ecc83-pp.kicad_sch", "ecc83-pp.kicad_pro"] {
        let (dir, schematic) = project_dir("base");
        std::fs::write(dir.path().join(format!("~{locked}.lck")), "user").unwrap();
        let project = load_project(&schematic).unwrap();
        let error = check_locks(&project).unwrap_err();
        assert_eq!(kind(&error), "conflict");
        assert!(body(&error)["error"]["paths"].to_string().contains(locked));
    }
}

#[tokio::test]
async fn a_lock_that_appears_during_verification_refuses() {
    let (dir, schematic) = project_dir("base");
    let before = snapshot(dir.path());
    let lock = dir.path().join("~ecc83-pp.kicad_sch.lck");
    let mut fake = FakeBom::new(Behavior::Agree);
    fake.during = Some(Box::new(move || std::fs::write(&lock, "user").unwrap()));
    let error = run(&schematic, &fake).await.unwrap_err();
    assert_eq!(kind(&error), "conflict");
    let mut after = snapshot(dir.path());
    after.remove("~ecc83-pp.kicad_sch.lck");
    assert_eq!(after, before);
}

#[tokio::test]
async fn a_concurrent_edit_is_a_conflict() {
    let (dir, schematic) = project_dir("base");
    let project = load_project(&schematic).unwrap();
    let plan = lite_plan(&project);
    let prospective = plan.prospective(&project).unwrap();
    // Someone saves the project file between read and commit.
    let pro = dir.path().join("ecc83-pp.kicad_pro");
    let edited = std::fs::read_to_string(&pro)
        .unwrap()
        .replace("\"meta\"", "\"meta\" ");
    std::fs::write(&pro, &edited).unwrap();
    let error = commit_plan(
        &project,
        &plan,
        &prospective,
        &FakeBom::new(Behavior::Agree),
    )
    .await
    .unwrap_err();
    assert_eq!(kind(&error), "conflict", "{:?}", body(&error));
    assert_eq!(std::fs::read_to_string(&pro).unwrap(), edited);
    assert_eq!(
        std::fs::read_to_string(&schematic).unwrap(),
        sexp_fixture("gui-10.0.8/base.kicad_sch")
    );
}

#[test]
fn compare_bom_reads_localized_dnp_and_extra_rows() {
    let project = {
        let (_dir, schematic) = project_dir("lite-full");
        load_project(&schematic).unwrap()
    };
    let expected = project.resolve(Some("Lite"));
    let mut csv = String::from("Reference,Value,DNP\n");
    assert!(
        expected
            .iter()
            .any(|c| c.reference.starts_with("#PWR") && c.in_bom),
        "the fixture has power symbols marked in_bom"
    );
    for component in expected
        .iter()
        .filter(|c| c.in_bom && !c.reference.starts_with('#'))
    {
        let dnp = if component.dnp {
            "Nicht bestücken"
        } else {
            ""
        };
        csv.push_str(&format!(
            "{},{},{dnp}\n",
            component.reference,
            component.value.clone().unwrap_or_default()
        ));
    }
    assert!(compare_bom(&csv, &expected, &[]).is_empty());
    // R1 is in_bom no in Lite: KiCad leaves it out, so its row is extra.
    let with_r1 = format!("{csv}R1,22k,DNP\n");
    let reasons = compare_bom(&with_r1, &expected, &[]);
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert!(reasons[0].contains("R1"));
}
