//! Does a board carry a variant as the schematic resolves it?
//! (docs/plans/issue-design-variants.md, "Exports").
//!
//! kicad-cli's `pcb export pos --variant` reads the board's own variant data,
//! which only KiCad's "Update PCB from Schematic" refreshes. Before a variant
//! position export, the board bytes that are exported are compared with the
//! schematic resolver: a stale board is refused instead of silently exporting
//! the wrong parts.

use super::model::VariantProject;
use konnect_sexp::{parse_sexp, SexpNode};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const UPDATE_PCB_HINT: &str =
    "run Tools > Update PCB from Schematic in KiCad and save the board";

#[derive(Debug, Default, Serialize, PartialEq)]
pub(crate) struct BoardCheck {
    /// Differences that make the export wrong.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mismatches: Vec<String>,
    /// Footprints without a schematic symbol (mounting holes, logos).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub board_only: Vec<String>,
    /// Footprints whose symbol no longer exists.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unmatched_path: Vec<String>,
}

/// The footprint path KiCad gives a symbol placed at `instance_path`: the
/// instance path without the root sheet's UUID, then the symbol's UUID.
pub(crate) fn footprint_path(instance_path: &str, symbol_uuid: &str) -> String {
    let sheets = instance_path
        .trim_start_matches('/')
        .split_once('/')
        .map_or("", |(_, rest)| rest);
    if sheets.is_empty() {
        format!("/{symbol_uuid}")
    } else {
        format!("/{sheets}/{symbol_uuid}")
    }
}

struct Footprint {
    reference: String,
    path: Option<String>,
    base_dnp: bool,
    clauses: BTreeMap<String, Option<bool>>,
}

fn footprints(tree: &SexpNode) -> Vec<Footprint> {
    tree.find_all("footprint")
        .into_iter()
        .map(|footprint| {
            let reference = footprint
                .find_all("property")
                .into_iter()
                .find(|property| property.get(1).and_then(SexpNode::as_str) == Some("Reference"))
                .and_then(|property| property.get(2).and_then(SexpNode::as_str))
                .unwrap_or_default()
                .to_owned();
            let base_dnp = footprint.find("attr").is_some_and(|attr| {
                attr.children()
                    .unwrap_or(&[])
                    .iter()
                    .skip(1)
                    .any(|token| token.as_str() == Some("dnp"))
            });
            let clauses = footprint
                .find_all("variant")
                .into_iter()
                .filter_map(|clause| {
                    let name = clause.find_str("name")?.to_owned();
                    let dnp = clause.find_str("dnp").map(|value| value == "yes");
                    Some((name, dnp))
                })
                .collect();
            Footprint {
                reference,
                path: footprint.find_str("path").map(str::to_owned),
                base_dnp,
                clauses,
            }
        })
        .collect()
}

/// The variant names a board lists.
pub(crate) fn board_variant_names(board: &str) -> Vec<String> {
    parse_sexp(board)
        .ok()
        .and_then(|tree| {
            tree.find("variants").map(|variants| {
                variants
                    .find_all("variant")
                    .into_iter()
                    .filter_map(|variant| variant.find_str("name").map(str::to_owned))
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// Compare `board` (the bytes to be exported) with `project` for `variant`.
pub(crate) fn check_board(
    board: &str,
    project: &VariantProject,
    variant: &str,
) -> anyhow::Result<BoardCheck> {
    let tree = parse_sexp(board)?;
    let mut check = BoardCheck::default();
    if !board_variant_names(board)
        .iter()
        .any(|name| name == variant)
    {
        check.mismatches.push(format!(
            "the board does not list the variant '{variant}'; {UPDATE_PCB_HINT}"
        ));
        return Ok(check);
    }
    let resolved = project.resolve(Some(variant));
    let by_reference: BTreeMap<&str, _> =
        resolved.iter().map(|c| (c.reference.as_str(), c)).collect();
    let mut path_to_reference: BTreeMap<String, String> = BTreeMap::new();
    for row in project.own_rows().filter(|row| row.live) {
        if let Some(uuid) = &row.symbol.uuid {
            path_to_reference.insert(
                footprint_path(&row.row.path, uuid),
                row.row.reference.clone(),
            );
        }
    }
    let mut on_board = BTreeSet::new();
    for footprint in footprints(&tree) {
        let Some(path) = &footprint.path else {
            check.board_only.push(footprint.reference.clone());
            continue;
        };
        let Some(reference) = path_to_reference.get(path) else {
            check.unmatched_path.push(footprint.reference.clone());
            continue;
        };
        on_board.insert(reference.clone());
        let Some(component) = by_reference.get(reference.as_str()) else {
            continue;
        };
        let board_dnp = footprint
            .clauses
            .get(variant)
            .copied()
            .flatten()
            .unwrap_or(footprint.base_dnp);
        if board_dnp != component.dnp {
            check.mismatches.push(format!(
                "{reference}: the board has it {} in '{variant}', the schematic {}; {UPDATE_PCB_HINT}",
                fitted(board_dnp),
                fitted(component.dnp)
            ));
        }
    }
    for component in &resolved {
        // Power symbols and flags (`#PWR`, `#FLG`) never get a footprint.
        if !component.reference.starts_with('#')
            && !component.dnp
            && component.on_board
            && component.in_pos_files
            && !on_board.contains(&component.reference)
        {
            check.mismatches.push(format!(
                "{} is fitted in '{variant}' but has no footprint on the board; {UPDATE_PCB_HINT}",
                component.reference
            ));
        }
    }
    Ok(check)
}

fn fitted(dnp: bool) -> &'static str {
    if dnp {
        "DNP"
    } else {
        "fitted"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::variants::model::SheetSource;
    use std::path::PathBuf;

    #[test]
    fn footprint_paths_drop_the_root_sheet() {
        assert_eq!(footprint_path("/root", "sym"), "/sym");
        assert_eq!(footprint_path("/root/sheet", "sym"), "/sheet/sym");
        assert_eq!(footprint_path("/root/a/b", "sym"), "/a/b/sym");
    }

    const SCH: &str = r##"(kicad_sch (uuid "root")
  (symbol (lib_id "l:R") (unit 1) (uuid "s1") (property "Reference" "R1") (property "Value" "1k")
    (instances (project "p" (path "/root" (reference "R1") (unit 1) (variant (name "X") (dnp yes))))))
  (symbol (lib_id "l:R") (unit 1) (dnp yes) (uuid "s2") (property "Reference" "R2") (property "Value" "1k")
    (instances (project "p" (path "/root" (reference "R2") (unit 1) (variant (name "X") (dnp no))))))
  (symbol (lib_id "l:R") (unit 1) (uuid "s3") (property "Reference" "R3") (property "Value" "1k")
    (instances (project "p" (path "/root" (reference "R3") (unit 1)))))
  (symbol (lib_id "power:GND") (unit 1) (in_bom yes) (on_board yes) (dnp no) (uuid "s4") (property "Reference" "#PWR01") (property "Value" "GND")
    (instances (project "p" (path "/root" (reference "#PWR01") (unit 1)))))
)"##;

    fn project() -> VariantProject {
        VariantProject::from_sources(
            "p",
            None,
            vec![SheetSource {
                path: PathBuf::from("/p/p.kicad_sch"),
                source: SCH.into(),
                instance_paths: BTreeSet::from(["/root".to_owned()]),
            }],
        )
        .unwrap()
    }

    fn footprint(reference: &str, path: Option<&str>, attr: &str, clause: &str) -> String {
        let path = path.map(|p| format!("(path \"{p}\")")).unwrap_or_default();
        format!(
            "(footprint \"l:R\" (property \"Reference\" \"{reference}\") {path} (attr {attr}) {clause})"
        )
    }

    fn board(footprints: &[String], names: &[&str]) -> String {
        let names: String = names
            .iter()
            .map(|name| format!("(variant (name \"{name}\"))"))
            .collect();
        format!("(kicad_pcb (variants {names}) {})", footprints.join(" "))
    }

    fn up_to_date() -> Vec<String> {
        vec![
            footprint("R1", Some("/s1"), "smd", "(variant (name \"X\") (dnp yes))"),
            footprint(
                "R2",
                Some("/s2"),
                "smd dnp",
                "(variant (name \"X\") (dnp no))",
            ),
            footprint("R3", Some("/s3"), "smd", ""),
            footprint("H1", None, "through_hole", ""),
            footprint("R9", Some("/gone"), "smd", ""),
        ]
    }

    #[test]
    fn an_updated_board_passes_and_reports_board_only_parts() {
        let check = check_board(&board(&up_to_date(), &["X"]), &project(), "X").unwrap();
        assert!(check.mismatches.is_empty(), "{check:?}");
        assert_eq!(check.board_only, ["H1"]);
        assert_eq!(check.unmatched_path, ["R9"]);
    }

    #[test]
    fn a_board_without_the_variant_is_refused() {
        let check = check_board(&board(&up_to_date(), &["Y"]), &project(), "X").unwrap();
        assert_eq!(check.mismatches.len(), 1);
        assert!(check.mismatches[0].contains("does not list"));
    }

    #[test]
    fn a_stale_footprint_state_is_refused() {
        let mut footprints = up_to_date();
        footprints[0] = footprint("R1", Some("/s1"), "smd", "");
        let check = check_board(&board(&footprints, &["X"]), &project(), "X").unwrap();
        assert_eq!(check.mismatches.len(), 1, "{check:?}");
        assert!(check.mismatches[0].starts_with("R1"));
    }

    #[test]
    fn a_fitted_part_missing_from_the_board_is_refused() {
        let footprints: Vec<String> = up_to_date()
            .into_iter()
            .filter(|fp| !fp.contains("\"R2\""))
            .collect();
        let check = check_board(&board(&footprints, &["X"]), &project(), "X").unwrap();
        assert_eq!(check.mismatches.len(), 1, "{check:?}");
        assert!(check.mismatches[0].starts_with("R2"));
    }
}
