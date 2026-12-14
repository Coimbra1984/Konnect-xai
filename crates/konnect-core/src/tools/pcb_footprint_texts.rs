//! Accounts for the free texts of a placed footprint during a library refresh.
//!
//! A refresh rebuilds a footprint from its library, so a text that only the
//! placed copy has would vanish without a word. This module decides which
//! placed texts are the library's own, carries over or removes the others,
//! and reports both.

use super::pcb_footprint_update::normalized_layer_text;
use anyhow::{Context, Result};
use kiapi::board::types::{BoardText, Footprint, FootprintInstance};
use konnect_ipc::{builders, gen::kiapi};
use prost::Message;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const BOARD_TEXT: &str = "kiapi.board.types.BoardText";
/// Positions this close count as the same: KiCad rounds rotated child
/// coordinates to whole nanometres on its own.
const SAME_POSITION_NM: u64 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ExtraTextAction {
    Keep,
    Remove,
}

/// A text on the placed footprint that its library footprint does not have.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct ExtraText {
    reference: String,
    text: String,
    layer: String,
    uuid: Option<String>,
    x_mm: f64,
    y_mm: f64,
    action: ExtraTextAction,
}

/// A library text whose content, layer or position on the board is replaced.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct ResetText {
    reference: String,
    text: String,
    layer: String,
    uuid: Option<String>,
    x_mm: f64,
    y_mm: f64,
    library_text: String,
    library_layer: String,
    library_x_mm: f64,
    library_y_mm: f64,
}

/// A selected footprint whose texts could not be compared with its library.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(super) struct UnevaluatedTexts {
    pub(super) reference: Option<String>,
    pub(super) uuid: Option<String>,
    pub(super) reason: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct TextReport {
    pub(super) extra: Vec<ExtraText>,
    pub(super) reset: Vec<ResetText>,
}

impl TextReport {
    pub(super) fn append(&mut self, mut other: Self) {
        self.extra.append(&mut other.extra);
        self.reset.append(&mut other.reset);
    }

    pub(super) fn sort(&mut self) {
        self.extra.sort_by(|a, b| {
            (&a.reference, &a.layer, &a.text, &a.uuid).cmp(&(
                &b.reference,
                &b.layer,
                &b.text,
                &b.uuid,
            ))
        });
        self.reset.sort_by(|a, b| {
            (&a.reference, &a.layer, &a.text, &a.uuid).cmp(&(
                &b.reference,
                &b.layer,
                &b.text,
                &b.uuid,
            ))
        });
    }

    /// UUIDs of the extra texts, kept or removed.
    pub(super) fn extra_uuids(&self) -> BTreeSet<String> {
        self.extra
            .iter()
            .filter_map(|text| text.uuid.clone())
            .collect()
    }
}

struct FootprintText {
    item: prost_types::Any,
    normalized: Vec<u8>,
    content: String,
    layer: i32,
    uuid: Option<String>,
    x_nm: i64,
    y_nm: i64,
}

impl FootprintText {
    fn decode(item: &prost_types::Any) -> Result<Self> {
        let text = BoardText::decode(item.value.as_slice())
            .context("footprint contains an invalid text")?;
        let normalized = normalized_layer_text(&text)?;
        let uuid = text.id.map(|id| id.value).filter(|uuid| !uuid.is_empty());
        let content = text.text.context("footprint text has no content")?;
        let position = content.position.context("footprint text has no position")?;
        Ok(Self {
            item: item.clone(),
            normalized,
            content: content.text,
            layer: text.layer,
            uuid,
            x_nm: position.x_nm,
            y_nm: position.y_nm,
        })
    }

    fn all_in(definition: &Footprint) -> Result<Vec<Self>> {
        definition
            .items
            .iter()
            .filter(|item| builders::any_is(item, BOARD_TEXT))
            .map(Self::decode)
            .collect()
    }

    fn same_position(&self, other: &Self) -> bool {
        self.x_nm.abs_diff(other.x_nm) <= SAME_POSITION_NM
            && self.y_nm.abs_diff(other.y_nm) <= SAME_POSITION_NM
    }

    fn squared_distance(&self, other: &Self) -> i128 {
        let dx = i128::from(self.x_nm) - i128::from(other.x_nm);
        let dy = i128::from(self.y_nm) - i128::from(other.y_nm);
        dx * dx + dy * dy
    }

    /// How surely `self`, on the board, is the library's `library` text;
    /// lower is surer, `None` is unrelated.
    fn match_rank(&self, library: &Self) -> Option<u8> {
        let same_layer = self.layer == library.layer;
        let same_content = self.content == library.content;
        if self.normalized == library.normalized {
            Some(1)
        } else if same_layer && same_content {
            Some(2)
        } else if same_layer && self.same_position(library) {
            Some(3)
        } else if same_content {
            Some(4)
        } else {
            None
        }
    }

    fn layer_name(&self) -> String {
        kiapi::board::types::BoardLayer::try_from(self.layer)
            .ok()
            .and_then(builders::layer_name)
            .map_or_else(|| format!("unknown:{}", self.layer), str::to_string)
    }
}

/// For every board text the library text it stands for, each used once.
fn match_texts(board: &[FootprintText], library: &[FootprintText]) -> Vec<Option<usize>> {
    let mut pairs = Vec::new();
    for (board_index, placed) in board.iter().enumerate() {
        for (library_index, source) in library.iter().enumerate() {
            if let Some(rank) = placed.match_rank(source) {
                let distance = placed.squared_distance(source);
                pairs.push((rank, distance, board_index, library_index));
            }
        }
    }
    pairs.sort_unstable();

    let mut matches = vec![None; board.len()];
    let mut used = BTreeSet::new();
    for (_, _, board_index, library_index) in pairs {
        if matches[board_index].is_none() && used.insert(library_index) {
            matches[board_index] = Some(library_index);
        }
    }
    matches
}

/// Compare the texts of the placed `current` footprint with those of the
/// rebuilt `updated` one, both in board coordinates. Extra texts are added to
/// `updated` unchanged, or left out when `remove_extra` is set.
pub(super) fn reconcile_texts(
    reference: &str,
    current: &Footprint,
    updated: &mut Footprint,
    remove_extra: bool,
) -> Result<TextReport> {
    let board = FootprintText::all_in(current)?;
    let library = FootprintText::all_in(updated)?;
    let matches = match_texts(&board, &library);
    let mut report = TextReport::default();
    for (placed, matched) in board.into_iter().zip(matches) {
        let x_mm = builders::nm_to_mm(placed.x_nm);
        let y_mm = builders::nm_to_mm(placed.y_nm);
        let layer = placed.layer_name();
        let Some(source) = matched.map(|index| &library[index]) else {
            report.extra.push(ExtraText {
                reference: reference.to_string(),
                text: placed.content,
                layer,
                uuid: placed.uuid,
                x_mm,
                y_mm,
                action: if remove_extra {
                    ExtraTextAction::Remove
                } else {
                    ExtraTextAction::Keep
                },
            });
            if !remove_extra {
                updated.items.push(placed.item);
            }
            continue;
        };
        if placed.content != source.content
            || placed.layer != source.layer
            || !placed.same_position(source)
        {
            report.reset.push(ResetText {
                reference: reference.to_string(),
                text: placed.content,
                layer,
                uuid: placed.uuid,
                x_mm,
                y_mm,
                library_text: source.content.clone(),
                library_layer: source.layer_name(),
                library_x_mm: builders::nm_to_mm(source.x_nm),
                library_y_mm: builders::nm_to_mm(source.y_nm),
            });
        }
    }
    Ok(report)
}

/// Extra-text UUIDs to check after the commit, by footprint KIID. Child UUIDs
/// are only looked up inside their footprint: boards can hold duplicates.
pub(super) type WatchedTexts = BTreeMap<String, BTreeSet<String>>;

/// Sorted (text UUID, normalized content, locked) entries by footprint KIID.
pub(super) type WatchedTextStates = BTreeMap<String, Vec<(String, Vec<u8>, bool)>>;

/// The watched texts as they stand in `items`; other footprints are skipped.
pub(super) fn watched_text_states(
    items: &[prost_types::Any],
    watched: &WatchedTexts,
) -> Result<WatchedTextStates> {
    let mut states = WatchedTextStates::new();
    for item in items {
        let instance = FootprintInstance::decode(item.value.as_slice())?;
        let Some((kiid, uuids)) = instance
            .id
            .as_ref()
            .and_then(|id| watched.get_key_value(&id.value))
        else {
            continue;
        };
        let definition = instance
            .definition
            .as_ref()
            .context("footprint readback has no definition")?;
        let state = states.entry(kiid.clone()).or_default();
        for item in &definition.items {
            if !builders::any_is(item, BOARD_TEXT) {
                continue;
            }
            let text = BoardText::decode(item.value.as_slice())?;
            let Some(uuid) = text.id.as_ref().filter(|id| uuids.contains(&id.value)) else {
                continue;
            };
            state.push((
                uuid.value.clone(),
                normalized_layer_text(&text)?,
                text.locked == kiapi::common::types::LockedState::LsLocked as i32,
            ));
        }
        state.sort();
    }
    Ok(states)
}

/// Kept texts must still be there under their UUID with the same content and
/// lock; removed ones must be gone.
pub(super) fn verify_watched_texts(
    expected: &WatchedTextStates,
    observed: &[prost_types::Any],
    watched: &WatchedTexts,
) -> Result<()> {
    let observed = watched_text_states(observed, watched)?;
    for (kiid, texts) in expected {
        anyhow::ensure!(
            observed.get(kiid) == Some(texts),
            "footprint '{kiid}' extra-text readback differs from the reviewed update"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiapi::board::types::BoardLayer::{self, *};

    fn text(content: &str, layer: BoardLayer, x: f64, y: f64, uuid: &str) -> prost_types::Any {
        builders::pack_any(
            &BoardText {
                id: Some(kiapi::common::types::Kiid { value: uuid.into() }),
                layer: layer as i32,
                text: Some(kiapi::common::types::Text {
                    position: Some(builders::vec2(x, y).unwrap()),
                    text: content.into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            BOARD_TEXT,
        )
    }

    fn footprint(items: Vec<prost_types::Any>) -> Footprint {
        Footprint {
            items,
            ..Default::default()
        }
    }

    struct Outcome {
        /// UUIDs of the extra texts.
        extra: Vec<String>,
        /// (UUID, library text) of the reset texts.
        reset: Vec<(String, String)>,
        items: Vec<prost_types::Any>,
    }

    fn run(board: Vec<prost_types::Any>, library: Vec<prost_types::Any>) -> Outcome {
        let mut updated = footprint(library);
        let report = reconcile_texts("U1", &footprint(board), &mut updated, false).unwrap();
        Outcome {
            extra: report.extra.into_iter().map(|e| e.uuid.unwrap()).collect(),
            reset: report
                .reset
                .into_iter()
                .map(|r| (r.uuid.unwrap(), r.library_text))
                .collect(),
            items: updated.items,
        }
    }

    fn reset(uuid: &str, library_text: &str) -> Vec<(String, String)> {
        vec![(uuid.into(), library_text.into())]
    }

    #[test]
    fn an_untouched_library_text_is_neither_extra_nor_reset() {
        let out = run(
            vec![text("A", BlFFab, 1.0, 1.0, "b")],
            vec![text("A", BlFFab, 1.0, 1.0, "")],
        );
        assert!(out.extra.is_empty());
        assert!(out.reset.is_empty());
        assert_eq!(out.items.len(), 1);
    }

    #[test]
    fn a_moved_text_is_the_librarys_and_is_reported_as_reset() {
        let out = run(
            vec![text("A", BlFFab, 5.0, 1.0, "b")],
            vec![text("A", BlFFab, 1.0, 1.0, "")],
        );
        assert!(out.extra.is_empty());
        assert_eq!(out.reset, reset("b", "A"));
        assert_eq!(out.items.len(), 1);
    }

    #[test]
    fn positions_count_as_equal_up_to_one_micrometre() {
        for (x, y, resets) in [(1.001, 0.999, 0), (1.0011, 1.0, 1), (1.0, 1.0011, 1)] {
            let out = run(
                vec![text("A", BlFFab, x, y, "b")],
                vec![text("A", BlFFab, 1.0, 1.0, "")],
            );
            assert_eq!(out.reset.len(), resets, "{x} {y}");
        }
    }

    #[test]
    fn a_reworded_text_is_the_librarys_only_at_the_library_position() {
        let library = || vec![text("${REFERENCE}", BlFSilkS, 1.0, 1.0, "")];
        let out = run(vec![text("REF**", BlFSilkS, 1.0, 1.0, "b")], library());
        assert!(out.extra.is_empty());
        assert_eq!(out.reset, reset("b", "${REFERENCE}"));
        assert_eq!(out.items.len(), 1);

        let out = run(vec![text("REF**", BlFSilkS, 1.0, 2.0, "b")], library());
        assert_eq!(out.extra, ["b"]);
        assert!(out.reset.is_empty());
        assert_eq!(out.items.len(), 2);

        // The same position on another layer is unrelated.
        let out = run(vec![text("REF**", BlFFab, 1.0, 1.0, "b")], library());
        assert_eq!(out.extra, ["b"]);
    }

    #[test]
    fn a_text_the_library_moved_to_another_layer_is_replaced_not_duplicated() {
        let out = run(
            vec![text("PIN1", BlFSilkS, 1.0, 1.0, "b")],
            vec![text("PIN1", BlFFab, 1.0, 1.0, "")],
        );
        assert!(out.extra.is_empty());
        assert_eq!(out.reset, reset("b", "PIN1"));
        assert_eq!(out.items.len(), 1);
    }

    #[test]
    fn a_copy_on_another_layer_is_extra_next_to_the_library_text() {
        // The copy comes first and is nearer, so only the rank decides.
        let out = run(
            vec![
                text("A", BlFSilkS, 1.0, 1.0, "copy"),
                text("A", BlFFab, 4.0, 4.0, "original"),
            ],
            vec![text("A", BlFFab, 1.0, 1.0, "")],
        );
        assert_eq!(out.extra, ["copy"]);
        assert_eq!(out.reset, reset("original", "A"));
    }

    #[test]
    fn rewording_beats_a_layer_change_for_the_same_library_text() {
        let out = run(
            vec![
                text("A", BlFSilkS, 1.0, 1.0, "other-layer"),
                text("B", BlFFab, 1.0, 1.0, "reworded"),
            ],
            vec![text("A", BlFFab, 1.0, 1.0, "")],
        );
        assert_eq!(out.extra, ["other-layer"]);
        assert_eq!(out.reset, reset("reworded", "A"));
    }

    #[test]
    fn of_two_copies_the_farther_one_is_extra() {
        let out = run(
            vec![
                text("A", BlFFab, 9.0, 1.0, "far"),
                text("A", BlFFab, 2.0, 1.0, "near"),
            ],
            vec![text("A", BlFFab, 1.0, 1.0, "")],
        );
        assert_eq!(out.extra, ["far"]);
        assert_eq!(out.reset, reset("near", "A"));
    }

    #[test]
    fn an_exact_duplicate_at_the_same_position_is_one_extra() {
        let out = run(
            vec![
                text("A", BlFFab, 1.0, 1.0, "first"),
                text("A", BlFFab, 1.0, 1.0, "second"),
            ],
            vec![text("A", BlFFab, 1.0, 1.0, "")],
        );
        assert_eq!(out.extra, ["second"]);
        assert!(out.reset.is_empty());
        assert_eq!(out.items.len(), 2);
    }

    #[test]
    fn identical_library_texts_each_account_for_one_board_text() {
        let out = run(
            vec![
                text("+", BlFSilkS, 3.0, 1.0, "extra"),
                text("+", BlFSilkS, 5.0, 1.0, "right"),
                text("+", BlFSilkS, 1.0, 1.0, "left"),
            ],
            vec![
                text("+", BlFSilkS, 1.0, 1.0, ""),
                text("+", BlFSilkS, 5.0, 1.0, ""),
            ],
        );
        assert_eq!(out.extra, ["extra"]);
        assert!(out.reset.is_empty());
    }

    #[test]
    fn a_text_the_library_reworded_and_moved_leaves_the_old_one_as_extra() {
        let out = run(
            vec![text("OLD", BlFSilkS, 1.0, 1.0, "b")],
            vec![text("NEW", BlFSilkS, 3.0, 1.0, "")],
        );
        assert_eq!(out.extra, ["b"]);
        assert!(out.reset.is_empty());
        assert_eq!(out.items.len(), 2);
    }

    #[test]
    fn an_empty_text_is_valid_and_kept() {
        let out = run(vec![text("", BlFSilkS, 1.0, 1.0, "b")], vec![]);
        assert_eq!(out.extra, ["b"]);
        assert_eq!(out.items, [text("", BlFSilkS, 1.0, 1.0, "b")]);
    }

    #[test]
    fn an_unreadable_text_is_an_error() {
        let broken = prost_types::Any {
            value: vec![0xff],
            ..text("A", BlFFab, 1.0, 1.0, "b")
        };
        let without_message = builders::pack_any(&BoardText::default(), BOARD_TEXT);
        let without_position = builders::pack_any(
            &BoardText {
                text: Some(Default::default()),
                ..Default::default()
            },
            BOARD_TEXT,
        );
        for item in [broken, without_message, without_position] {
            let mut updated = footprint(vec![]);
            assert!(reconcile_texts("U1", &footprint(vec![item]), &mut updated, false).is_err());
            assert!(updated.items.is_empty());
        }
    }

    #[test]
    fn a_layer_without_a_name_is_reported_by_number() {
        let item = builders::pack_any(
            &BoardText {
                layer: 9999,
                text: Some(kiapi::common::types::Text {
                    position: Some(builders::vec2(1.0, 2.0).unwrap()),
                    text: "A".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            BOARD_TEXT,
        );
        let mut updated = footprint(vec![]);
        let report = reconcile_texts("U1", &footprint(vec![item]), &mut updated, true).unwrap();
        assert_eq!(
            serde_json::to_value(&report.extra).unwrap(),
            serde_json::json!([{
                "reference": "U1", "text": "A", "layer": "unknown:9999", "uuid": null,
                "x_mm": 1.0, "y_mm": 2.0, "action": "remove"
            }])
        );
        assert!(updated.items.is_empty());
    }

    fn placed(kiid: &str, items: Vec<prost_types::Any>) -> prost_types::Any {
        builders::pack_any(
            &FootprintInstance {
                id: Some(kiapi::common::types::Kiid { value: kiid.into() }),
                definition: Some(footprint(items)),
                ..Default::default()
            },
            "kiapi.board.types.FootprintInstance",
        )
    }

    #[test]
    fn readback_is_scoped_to_the_sent_footprint() {
        let stray = || text("REF**", BlFSilkS, 1.0, 1.0, "t");
        let watched = WatchedTexts::from([("fp".into(), BTreeSet::from(["t".into()]))]);
        let expected = watched_text_states(&[placed("fp", vec![])], &watched).unwrap();
        // Another footprint's text with the same UUID is not our business.
        verify_watched_texts(
            &expected,
            &[placed("fp", vec![]), placed("other", vec![stray()])],
            &watched,
        )
        .unwrap();
        assert!(verify_watched_texts(&expected, &[placed("fp", vec![stray()])], &watched).is_err());
        assert!(verify_watched_texts(&expected, &[], &watched).is_err());
    }
}
