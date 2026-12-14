//! Texts a placed footprint has and its library footprint does not.

use super::*;
use kiapi::board::types::{BoardLayer, BoardText, FootprintInstance};

const INSTANCE: &str = "kiapi.board.types.FootprintInstance";
const BOARD_TEXT: &str = "kiapi.board.types.BoardText";
const STRAY: &str = "stray-uuid";

fn nets() -> BTreeMap<String, i32> {
    BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)])
}

fn stray(content: &str, layer: BoardLayer) -> prost_types::Any {
    builders::pack_any(
        &BoardText {
            id: Some(kiapi::common::types::Kiid {
                value: STRAY.into(),
            }),
            layer: layer as i32,
            locked: kiapi::common::types::LockedState::LsLocked as i32,
            knockout: true,
            text: Some(kiapi::common::types::Text {
                position: Some(builders::vec2(103.0, 47.0).unwrap()),
                attributes: Some(kiapi::common::types::TextAttributes {
                    bold: true,
                    size: Some(builders::vec2(1.3, 0.9).unwrap()),
                    angle: Some(kiapi::common::types::Angle {
                        value_degrees: 370.0,
                    }),
                    ..Default::default()
                }),
                text: content.into(),
                ..Default::default()
            }),
            ..Default::default()
        },
        BOARD_TEXT,
    )
}

fn stray_ref() -> prost_types::Any {
    stray("REF**", BoardLayer::BlFSilkS)
}

/// A placed footprint that already matches its library.
fn converged(reference: &str, kiid: &str, layer: BoardLayer, degrees: f64) -> FootprintInstance {
    let item = plan_item(reference, Some("Test:Socket"), kiid);
    let mut current = FootprintInstance::decode(item.value.as_slice()).unwrap();
    current.layer = layer as i32;
    current.orientation = Some(kiapi::common::types::Angle {
        value_degrees: degrees,
    });
    let library = parse_library_footprint("Test:Socket", KICAD_LIBRARY_FOOTPRINT).unwrap();
    let built = build_updated_instance(
        &current,
        &library,
        &nets(),
        &BTreeSet::new(),
        false,
        2,
        false,
    )
    .unwrap();
    FootprintInstance::decode(built.item.value.as_slice()).unwrap()
}

fn sw1() -> FootprintInstance {
    converged("SW1", "kiid-1", BoardLayer::BlFCu, 37.0)
}

fn add(instance: &mut FootprintInstance, item: prost_types::Any) {
    instance.definition.as_mut().unwrap().items.push(item);
}

fn pack(instance: &FootprintInstance) -> prost_types::Any {
    builders::pack_any(instance, INSTANCE)
}

/// Makes the 3D models differ from the library.
fn outdate(instance: &mut FootprintInstance) {
    let items = &mut instance.definition.as_mut().unwrap().items;
    items.retain(|item| !builders::any_is(item, "kiapi.board.types.Footprint3DModel"));
}

fn plan_for(board: &Path, instances: &[FootprintInstance], remove: bool) -> UpdatePlan {
    plan_updates(
        board,
        &instances.iter().map(pack).collect::<Vec<_>>(),
        &nets(),
        &BTreeSet::new(),
        &UpdateFilters {
            remove_extra_texts: remove,
            ..Default::default()
        },
        2,
    )
}

fn texts_of(instance: &FootprintInstance) -> Vec<prost_types::Any> {
    let items = &instance.definition.as_ref().unwrap().items;
    items
        .iter()
        .filter(|item| builders::any_is(item, BOARD_TEXT))
        .cloned()
        .collect()
}

fn contents(instance: &FootprintInstance) -> Vec<String> {
    texts_of(instance)
        .iter()
        .map(|item| BoardText::decode(item.value.as_slice()).unwrap())
        .map(|text| text.text.unwrap().text)
        .collect()
}

fn alter_texts(instance: &mut FootprintInstance, alter: impl Fn(&mut BoardText)) {
    for item in &mut instance.definition.as_mut().unwrap().items {
        if builders::any_is(item, BOARD_TEXT) {
            let mut text = BoardText::decode(item.value.as_slice()).unwrap();
            alter(&mut text);
            *item = builders::pack_any(&text, BOARD_TEXT);
        }
    }
}

fn prepared(plan: &UpdatePlan) -> FootprintInstance {
    assert_eq!(plan.prepared_items.len(), 1);
    FootprintInstance::decode(plan.prepared_items[0].value.as_slice()).unwrap()
}

#[test]
fn a_converged_footprint_has_no_extra_texts_on_either_side_at_any_angle() {
    let (_temp, board, _) = plan_fixture();
    for layer in [BoardLayer::BlFCu, BoardLayer::BlBCu] {
        for degrees in [0.0, 37.0, 90.0, 180.0, 270.0] {
            let instance = converged("SW1", "kiid-1", layer, degrees);
            let plan = plan_for(&board, &[instance], true);
            assert_eq!(plan.status, PlanStatus::Noop, "{layer:?} {degrees}");
            assert_eq!(plan.texts, TextReport::default(), "{layer:?} {degrees}");
            assert!(plan.texts_not_evaluated.is_empty());
        }
    }
}

#[test]
fn an_extra_text_is_listed_and_kept_by_default() {
    let (_temp, board, _) = plan_fixture();
    let mut instance = sw1();
    add(&mut instance, stray_ref());
    let plan = plan_for(&board, &[instance], false);
    assert_eq!(plan.status, PlanStatus::Noop, "{plan:?}");
    assert!(plan.prepared_items.is_empty());
    assert_eq!(
        serde_json::to_value(&plan.texts.extra).unwrap(),
        json!([{
            "reference": "SW1", "text": "REF**", "layer": "F.SilkS", "uuid": STRAY,
            "x_mm": 103.0, "y_mm": 47.0, "action": "keep"
        }])
    );
    assert!(plan.texts.reset.is_empty());
}

#[test]
fn texts_of_one_footprint_are_listed_by_layer_and_content() {
    let (_temp, board, _) = plan_fixture();
    let mut instance = sw1();
    for (content, layer) in [
        ("b", BoardLayer::BlFSilkS),
        ("a", BoardLayer::BlFSilkS),
        ("z", BoardLayer::BlFFab),
    ] {
        add(&mut instance, stray(content, layer));
    }
    let plan = plan_for(&board, &[instance], false);
    let listed = serde_json::to_value(&plan.texts.extra).unwrap();
    let listed = listed.as_array().unwrap().iter();
    assert_eq!(
        listed.map(|text| text["text"].clone()).collect::<Vec<_>>(),
        ["z", "a", "b"]
    );
}

#[test]
fn the_option_removes_only_the_extra_text() {
    let (_temp, board, _) = plan_fixture();
    for layer in [BoardLayer::BlFCu, BoardLayer::BlBCu] {
        let mut instance = converged("SW1", "kiid-1", layer, 37.0);
        add(&mut instance, stray_ref());
        // A field only the board has carries schematic data: never removed.
        let own_field = field("Konnect:schematic_fields", "[]", 100.0, 50.0, false);
        add(
            &mut instance,
            builders::pack_any(&own_field, "kiapi.board.types.Field"),
        );
        let plan = plan_for(&board, std::slice::from_ref(&instance), true);
        assert_eq!(plan.status, PlanStatus::Ready, "{plan:?}");
        assert_eq!(
            plan.changes[0].changed_domains,
            BTreeSet::from([ChangedDomain::Graphics])
        );
        let extra = serde_json::to_value(&plan.texts.extra).unwrap();
        assert_eq!(extra.as_array().unwrap().len(), 1);
        assert_eq!(extra[0]["action"], "remove");

        let updated = prepared(&plan);
        assert_eq!(contents(&updated), ["${REFERENCE}"]);
        assert_eq!(updated.position, instance.position);
        assert_eq!(updated.orientation, instance.orientation);
        assert_eq!(updated.layer, instance.layer);
        assert_eq!(updated.reference_field, instance.reference_field);
        assert_eq!(updated.value_field, instance.value_field);
        let fields = decoded_custom_fields(&updated);
        assert_eq!(fields.len(), decoded_custom_fields(&instance).len());
        assert!(fields.contains(&own_field));
        let pad_nets = |instance: &FootprintInstance| {
            decoded_pads(instance)
                .into_iter()
                .map(|pad| (pad.number, pad.net))
                .collect::<Vec<_>>()
        };
        assert_eq!(pad_nets(&updated), pad_nets(&instance));
    }
}

#[test]
fn a_kept_text_travels_unchanged_with_another_update_and_stays_single() {
    let (_temp, board, _) = plan_fixture();
    for (layer, silk) in [
        (BoardLayer::BlFCu, BoardLayer::BlFSilkS),
        (BoardLayer::BlBCu, BoardLayer::BlBSilkS),
    ] {
        let extra = stray("note", silk);
        let mut instance = converged("SW1", "kiid-1", layer, 37.0);
        add(&mut instance, extra.clone());
        for _ in 0..2 {
            outdate(&mut instance);
            let plan = plan_for(&board, &[instance], false);
            assert_eq!(
                plan.changes[0].changed_domains,
                BTreeSet::from([ChangedDomain::Models])
            );
            instance = prepared(&plan);
            assert_eq!(contents(&instance), ["${REFERENCE}", "note"]);
            // Byte for byte: neither mirrored again nor given a new UUID.
            assert_eq!(texts_of(&instance)[1], extra);
        }
    }
}

#[test]
fn a_reworded_library_text_is_listed_as_reset() {
    let (_temp, board, _) = plan_fixture();
    let mut instance = sw1();
    alter_texts(&mut instance, |text| {
        text.text.as_mut().unwrap().text = "mine".into();
    });
    let plan = plan_for(&board, &[instance], false);
    assert_eq!(plan.status, PlanStatus::Ready);
    assert!(plan.texts.extra.is_empty());
    let reset = serde_json::to_value(&plan.texts.reset).unwrap();
    assert_eq!(reset[0]["reference"], "SW1");
    assert_eq!(reset[0]["text"], "mine");
    assert_eq!(reset[0]["layer"], "F.Fab");
    assert_eq!(reset[0]["library_text"], "${REFERENCE}");
    assert_eq!(reset[0]["library_layer"], "F.Fab");
    assert_eq!(reset[0]["x_mm"], reset[0]["library_x_mm"]);
    assert_eq!(reset[0]["y_mm"], reset[0]["library_y_mm"]);
}

#[test]
fn an_unreadable_text_refuses_the_whole_plan() {
    let (_temp, board, _) = plan_fixture();
    let broken = prost_types::Any {
        value: vec![0xff],
        ..stray_ref()
    };
    let without_position = builders::pack_any(
        &BoardText {
            text: Some(Default::default()),
            ..Default::default()
        },
        BOARD_TEXT,
    );
    for item in [broken, without_position] {
        let mut instance = sw1();
        add(&mut instance, item);
        let plan = plan_for(&board, &[instance], true);
        assert_eq!(plan.status, PlanStatus::Conflict);
        assert!(plan.prepared_items.is_empty());
        assert_eq!(plan.diagnostics[0].code, "footprint_update_conflict");
        assert_eq!(
            serde_json::to_value(&plan.texts_not_evaluated).unwrap(),
            json!([{
                "reference": "SW1", "uuid": "kiid-1", "reason": "footprint_update_conflict"
            }])
        );
    }
}

#[test]
fn a_conflict_still_lists_the_texts_of_the_other_footprints() {
    let (temp, board, _) = plan_fixture();
    std::fs::write(
        temp.path().join("Test.pretty/Broken.kicad_mod"),
        "(footprint \"Broken\" (layer \"F.Cu\") (unknown_clause))",
    )
    .unwrap();
    let mut first = converged("SW2", "kiid-2", BoardLayer::BlFCu, 0.0);
    add(&mut first, stray_ref());
    let mut second = sw1();
    add(&mut second, stray_ref());
    let items = [
        pack(&first),
        pack(&second),
        plan_item("J1", Some("Test:Broken"), "kiid-j"),
        prost_types::Any {
            value: vec![0xff],
            ..pack(&first)
        },
    ];
    let plan = plan_updates(
        &board,
        &items,
        &nets(),
        &BTreeSet::new(),
        &UpdateFilters::default(),
        2,
    );
    assert_eq!(plan.status, PlanStatus::Conflict);
    assert!(plan.changes.is_empty());
    let response = result_json(&plan_response(&plan, false));
    assert_eq!(response["status"], "conflict");
    let extra = response["extra_texts"].as_array().unwrap();
    assert_eq!(extra.len(), 2);
    assert_eq!(extra[0]["reference"], "SW1");
    assert_eq!(extra[1]["reference"], "SW2");
    assert_eq!(response["reset_texts"], json!([]));
    assert_eq!(
        response["texts_not_evaluated"],
        json!([
            {"reference": null, "uuid": null, "reason": "invalid_board_footprint"},
            {"reference": "J1", "uuid": "kiid-j", "reason": "unsupported_library_footprint"}
        ])
    );
}

#[test]
fn an_unread_board_reports_unknown_texts_not_none() {
    let response = result_json(&preflight_conflict("closed"));
    for field in ["extra_texts", "reset_texts", "texts_not_evaluated"] {
        assert_eq!(response.get(field), Some(&serde_json::Value::Null));
    }
}

#[test]
fn the_option_must_be_a_boolean_and_is_part_of_the_revision() {
    let error = parse_filters(&json!({"remove_extra_texts": "yes"})).unwrap_err();
    assert_eq!(error.field, "remove_extra_texts");
    let filters = |args| parse_filters(&args).unwrap();
    assert!(!filters(json!({})).remove_extra_texts);
    assert!(filters(json!({"remove_extra_texts": true})).remove_extra_texts);
    let (_temp, board, _) = plan_fixture();
    assert_ne!(
        plan_for(&board, &[sw1()], false).plan_revision,
        plan_for(&board, &[sw1()], true).plan_revision
    );
}

async fn call(
    context: &ToolContext,
    board: &Path,
    remove: bool,
    revision: Option<&serde_json::Value>,
) -> CallToolResult {
    let mut args = json!({"board": board, "remove_extra_texts": remove});
    if let Some(revision) = revision {
        args["dry_run"] = json!(false);
        args["expected_plan_revision"] = revision.clone();
    }
    handle_update_footprints_from_library(&args, context)
        .await
        .unwrap()
}

#[tokio::test]
async fn served_removal_is_one_commit_and_converges() {
    let (_temp, board, _) = plan_fixture();
    let mut instance = sw1();
    add(&mut instance, stray_ref());
    let mock = spawn_planner_mock(&board, pack(&instance), false);
    let context = test_context(&mock.url);

    let kept = result_json(&call(&context, &board, false, None).await);
    assert_eq!(kept["status"], "noop");
    let dry = result_json(&call(&context, &board, true, None).await);
    assert_eq!(dry["status"], "ready");
    assert_eq!(dry["extra_texts"][0]["uuid"], STRAY);
    let stale = call(&context, &board, true, Some(&kept["plan_revision"])).await;
    assert_eq!(
        result_json(&stale)["diagnostics"][0]["code"],
        "stale_plan_revision"
    );
    assert_eq!(mock.capture.lock().unwrap().begin_count, 0);

    let applied = result_json(&call(&context, &board, true, Some(&dry["plan_revision"])).await);
    assert_eq!(applied["status"], "applied", "{applied}");
    assert_eq!(applied["extra_texts"], dry["extra_texts"]);
    let after = result_json(&call(&context, &board, true, None).await);
    assert_eq!(after["status"], "noop");
    assert_eq!(after["extra_texts"], json!([]));
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 1);
    assert_eq!(capture.update_batches, [1]);
}

#[tokio::test]
async fn served_default_apply_keeps_the_text() {
    let (_temp, board, _) = plan_fixture();
    let mut instance = sw1();
    add(&mut instance, stray_ref());
    outdate(&mut instance);
    let mock = spawn_planner_mock(&board, pack(&instance), false);
    let context = test_context(&mock.url);
    let dry = result_json(&call(&context, &board, false, None).await);
    let applied = result_json(&call(&context, &board, false, Some(&dry["plan_revision"])).await);
    assert_eq!(applied["status"], "applied", "{applied}");
    let after = result_json(&call(&context, &board, false, None).await);
    assert_eq!(after["status"], "noop");
    assert_eq!(after["extra_texts"][0]["uuid"], STRAY);
    assert_eq!(after["extra_texts"][0]["action"], "keep");
}

fn is_stray(text: &BoardText) -> bool {
    text.id.as_ref().is_some_and(|id| id.value == STRAY)
}

#[tokio::test]
async fn served_readback_that_contradicts_the_plan_is_uncertain() {
    type Alter = fn(&mut FootprintInstance);
    let cases: [(&str, bool, Alter); 4] = [
        ("removed text is back", true, |instance| {
            add(instance, stray_ref());
        }),
        ("kept text is gone", false, |instance| {
            let items = &mut instance.definition.as_mut().unwrap().items;
            items.retain(|item| item != &stray_ref());
        }),
        ("kept text has a new UUID", false, |instance| {
            alter_texts(instance, |text| {
                if is_stray(text) {
                    text.id.as_mut().unwrap().value = "new".into();
                }
            });
        }),
        ("kept text lost its lock", false, |instance| {
            alter_texts(instance, |text| {
                if is_stray(text) {
                    text.locked = kiapi::common::types::LockedState::LsUnlocked as i32;
                }
            });
        }),
    ];
    for (case, remove, alter) in cases {
        let (_temp, board, _) = plan_fixture();
        let mut instance = sw1();
        add(&mut instance, stray_ref());
        outdate(&mut instance);
        let mock = spawn_planner_mock(&board, pack(&instance), false);
        let context = test_context(&mock.url);
        let dry = result_json(&call(&context, &board, remove, None).await);
        *mock.readback_fault.lock().unwrap() = ReadbackFault::Altered(alter);
        let result = call(&context, &board, remove, Some(&dry["plan_revision"])).await;
        assert!(result.is_error, "{case}");
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("ipc_outcome_unknown"),
            "{case}"
        );
    }
}
