//! KiCad running with only its project manager (fork issue 7).
//!
//! KiCad 10.0.8 answers `Ping` with `AS_OK` and every board command —
//! `GetOpenDocuments` first — with `AS_UNHANDLED` while no PCB Editor is open.
//! Nothing in its IPC API opens one, so the tools can only say what to do. These
//! tests hold every board-targeted surface to one actionable sentence: it names
//! the requested board and the PCB Editor, and never relays KiCad's raw
//! "no handler available for request of type kiapi.common.commands…" text.
//!
//! Driven through served `tools/call`, as a client sees it.

use crate::mcp::handler::McpHandler;
use crate::mcp::protocol::CallToolResult;
use crate::test_support::MockIpcServer;
use crate::tools::ServerConfig;
use konnect_ipc::gen::kiapi;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// The short, stable `reason` an `editor_unavailable` refusal carries here.
const DETAIL: &str = "no_pcb_editor_at_endpoint (AS_UNHANDLED)";

/// KiCad's own words for the refusal. The tools must not hand them on.
const RAW_KICAD_TEXT: &str = "kiapi.common.commands";

/// The project manager alone: it answers `Ping`, and refuses every board
/// command with `status` and KiCad's own message.
pub(crate) fn spawn_project_manager(status: kiapi::common::ApiStatusCode) -> MockIpcServer {
    MockIpcServer::spawn("project-manager-only", project_manager_response(status))
}

/// [`spawn_project_manager`]'s answers, for a test that takes over an endpoint.
pub(crate) fn project_manager_response(
    status: kiapi::common::ApiStatusCode,
) -> impl Fn(kiapi::common::ApiRequest) -> kiapi::common::ApiResponse + Send + 'static {
    move |request| {
        let command = request.message.as_ref().expect("a command");
        let ping = command.type_url.ends_with("Ping");
        let (status, error_message) = if ping {
            (kiapi::common::ApiStatusCode::AsOk, String::new())
        } else {
            (
                status,
                format!(
                    "no handler available for request of type {}",
                    command.type_url.rsplit('/').next().unwrap_or_default()
                ),
            )
        };
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: status as i32,
                error_message,
            }),
            header: None,
            message: None,
        }
    }
}

async fn handler_talking_to(address: &str) -> McpHandler {
    McpHandler::new(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: address.to_string(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: true,
    })
    .await
    .expect("handler builds")
}

async fn call(handler: &McpHandler, tool: &str, arguments: Value) -> CallToolResult {
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    assert!(response.error.is_none(), "tool errors are MCP results");
    serde_json::from_value(response.result.expect("a result"))
        .expect("result uses the advertised MCP shape")
}

fn text_of(result: &CallToolResult) -> String {
    match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text content, got {other:?}"),
    }
}

/// The prose a person reads: `message` of a structured refusal, else the text.
fn message_of(result: &CallToolResult) -> String {
    let text = text_of(result);
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|body| body["message"].as_str().map(str::to_string))
        .unwrap_or(text)
}

fn body_of(result: &CallToolResult) -> Value {
    let text = text_of(result);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

fn kind_of(result: &CallToolResult) -> Option<String> {
    crate::mcp::error::extract_error_kind(result)
}

fn blank_board(dir: &Path) -> PathBuf {
    let board = dir.join("board.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb\n  (version 20250610)\n  (generator \"konnect\")\n  (paper \"A4\")\n  \
         (net 0 \"\")\n)\n",
    )
    .unwrap();
    board
}

fn names_board(message: &str, board: &Path) -> bool {
    let spelled = konnect_sexp::paths::display_path(board).into_owned();
    let canonical = board
        .canonicalize()
        .map(|path| konnect_sexp::paths::display_path(&path).into_owned())
        .unwrap_or_else(|_| spelled.clone());
    message.contains(&spelled) || message.contains(&canonical)
}

/// The contract of tests 1–6: the board, the PCB Editor, no raw KiCad text.
fn assert_actionable(tool: &str, message: &str, board: Option<&Path>) {
    assert!(message.contains("PCB Editor"), "{tool}: {message}");
    assert!(!message.contains(RAW_KICAD_TEXT), "{tool}: {message}");
    if let Some(board) = board {
        assert!(names_board(message, board), "{tool}: {message}");
    }
}

/// An `editor_unavailable` refusal whose `reason` is the short detail.
fn assert_editor_unavailable(tool: &str, result: &CallToolResult) {
    assert!(result.is_error, "{tool}: {}", text_of(result));
    assert_eq!(
        kind_of(result).as_deref(),
        Some("editor_unavailable"),
        "{tool}"
    );
    let body = body_of(result);
    assert_eq!(body["error"]["editor"], "pcb", "{tool}: {body}");
    assert_eq!(body["error"]["reason"], DETAIL, "{tool}: {body}");
}

// ─── D1 / D1a ────────────────────────────────────────────────────────────────

/// Test 1: `attempt_ipc_write`.
#[tokio::test]
async fn a_live_writer_names_the_board_and_the_pcb_editor() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "add_mounting_hole",
        json!({ "board": board, "x": 5.0, "y": 6.0, "reference": "H1" }),
    )
    .await;

    assert_editor_unavailable("add_mounting_hole", &result);
    let message = message_of(&result);
    assert_actionable("add_mounting_hole", &message, Some(&board));
    assert!(
        message.contains("The board file was not modified"),
        "{message}"
    );
    assert!(
        !message.contains("may hold this board open"),
        "no editor answered, so none may hold it here: {message}"
    );
    assert!(
        message.contains("no command for that"),
        "Konnect must say it cannot open the board itself: {message}"
    );
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

/// Test 1, second half: `AS_UNIMPLEMENTED` establishes nothing about editors,
/// so the true reason to refuse is still that one may hold the board.
#[tokio::test]
async fn an_unimplemented_open_document_command_keeps_the_may_hold_reason() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnimplemented);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "add_mounting_hole",
        json!({ "board": board, "x": 5.0, "y": 6.0, "reference": "H1" }),
    )
    .await;

    assert!(result.is_error);
    assert_eq!(kind_of(&result).as_deref(), Some("editor_unavailable"));
    assert_eq!(
        body_of(&result)["error"]["reason"],
        "open_documents_unimplemented_at_endpoint (AS_UNIMPLEMENTED)"
    );
    let message = message_of(&result);
    assert!(message.contains("may hold this board open"), "{message}");
    assert!(message.contains("does not implement"), "{message}");
    assert!(!message.contains(RAW_KICAD_TEXT), "{message}");
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

/// Test 2: the `ipc!` macro of `pcb_components`, through
// `with_bound_board_ipc_classified` and `unserved_result`.
#[tokio::test]
async fn a_component_edit_names_the_board_and_the_pcb_editor() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "delete_component",
        json!({ "board": board, "reference": "R1" }),
    )
    .await;

    assert_editor_unavailable("delete_component", &result);
    assert_actionable("delete_component", &message_of(&result), Some(&board));
}

/// Test 3: the `ipc!` macro of `pcb_routing`.
#[tokio::test]
async fn a_routing_edit_names_the_board_and_the_pcb_editor() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "add_via",
        json!({ "board": board, "net_name": "GND", "x": 1.0, "y": 2.0 }),
    )
    .await;

    assert_editor_unavailable("add_via", &result);
    let message = message_of(&result);
    assert_actionable("add_via", &message, Some(&board));
    assert!(
        !message.contains("must be running with the board loaded"),
        "KiCad is running; the board is what is missing: {message}"
    );
}

/// Test 4: `board_source='live'` (`not_live_enough`).
#[tokio::test]
async fn a_live_read_names_the_board_and_the_pcb_editor() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "get_layer_list",
        json!({ "board": board, "board_source": "live" }),
    )
    .await;

    assert_editor_unavailable("get_layer_list", &result);
    let message = message_of(&result);
    assert_actionable("get_layer_list", &message, Some(&board));
    assert!(message.contains("board_source='saved'"), "{message}");
}

// ─── D2 ──────────────────────────────────────────────────────────────────────

/// Test 5: `save_project` has no board argument, so it says "the board".
#[tokio::test]
async fn save_project_reports_a_missing_pcb_editor_as_editor_unavailable() {
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(&handler, "save_project", json!({})).await;

    assert_editor_unavailable("save_project", &result);
    assert_actionable("save_project", &message_of(&result), None);
}

/// Test 6: `export_specctra_dsn` binds the board before its first IPC read.
#[tokio::test]
async fn specctra_export_reports_a_missing_pcb_editor_as_editor_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let output = dir.path().join("out.dsn");
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "export_specctra_dsn",
        json!({ "board": board, "output": output }),
    )
    .await;

    assert_editor_unavailable("export_specctra_dsn", &result);
    let message = message_of(&result);
    assert_actionable("export_specctra_dsn", &message, Some(&board));
    assert!(
        message.contains("Specctra export needs the live board"),
        "{message}"
    );
    assert!(!output.exists());
}

/// Test 7: a board lock beside the board is the trace a standalone pcbnew
/// leaves, which no IPC endpoint Konnect can reach will report.
#[tokio::test]
async fn a_board_lock_turns_the_remedy_into_close_that_editor_first() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let lock = konnect_sexp::writer::kicad_editor_lock_path(&board).expect("a lock path");
    std::fs::write(&lock, "someone@somewhere").unwrap();
    let before = std::fs::read(&board).unwrap();
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "add_mounting_hole",
        json!({ "board": board, "x": 5.0, "y": 6.0, "reference": "H1" }),
    )
    .await;

    assert_editor_unavailable("add_mounting_hole", &result);
    let message = message_of(&result);
    assert_actionable("add_mounting_hole", &message, Some(&board));
    assert!(message.contains("standalone"), "{message}");
    assert!(!message.contains(r"\\?\"), "{message}");
    assert!(
        message.contains(konnect_sexp::paths::display_path(&lock).as_ref()),
        "{message}"
    );
    assert_eq!(std::fs::read(&board).unwrap(), before);
}

/// Test 9: `open_project` with only the project manager running.
#[tokio::test]
async fn open_project_says_no_pcb_editor_is_reachable() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(&handler, "open_project", json!({ "path": board })).await;

    assert!(!result.is_error, "{}", text_of(&result));
    let body = body_of(&result);
    assert_eq!(body["ipc_available"], true, "{body}");
    assert_eq!(body["open_boards_error"], DETAIL, "{body}");
    assert_eq!(body["requested_check_error"], DETAIL, "{body}");
    assert!(
        body["requested_open"].is_null(),
        "a standalone pcbnew may hold the board, so 'not open' is not established: {body}"
    );
    let message = body["message"].as_str().unwrap_or_default();
    assert!(message.contains("no PCB Editor is reachable"), "{message}");
    assert!(!message.contains("is not open"), "{message}");
    assert_actionable("open_project", message, Some(&board));
}

// ─── D3 ──────────────────────────────────────────────────────────────────────

/// Test 11: a board lock alone refuses a `.kicad_pro` writer up front, with
/// the same kind as an unreachable KiCad would get.
#[tokio::test]
async fn a_board_lock_refuses_a_project_file_writer_before_it_reads() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let project = board.with_extension("kicad_pro");
    std::fs::write(
        &project,
        "{\n  \"board\": { \"design_settings\": { \"rules\": {} } }\n}\n",
    )
    .unwrap();
    let lock = konnect_sexp::writer::kicad_editor_lock_path(&board).expect("a lock path");
    std::fs::write(&lock, "someone@somewhere").unwrap();
    let board_before = std::fs::read(&board).unwrap();
    let project_before = std::fs::read(&project).unwrap();
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "set_design_rules",
        json!({ "board": board, "min_clearance": 0.3 }),
    )
    .await;

    assert!(result.is_error, "{}", text_of(&result));
    assert_eq!(
        kind_of(&result).as_deref(),
        Some("unsafe_file_fallback"),
        "{}",
        text_of(&result)
    );
    assert_eq!(body_of(&result)["error"]["reason"], "kicad_lock_present");
    assert_eq!(std::fs::read(&board).unwrap(), board_before);
    assert_eq!(std::fs::read(&project).unwrap(), project_before);
}

// ─── Revision 4 ──────────────────────────────────────────────────────────────

/// F1: a former `with_board_ipc_classified` site, which used to relay the
/// remedy as an untyped error.
#[tokio::test]
async fn check_clearance_reports_a_missing_pcb_editor_as_editor_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "check_clearance",
        json!({ "board": board, "ref1": "R1", "ref2": "R2" }),
    )
    .await;

    assert_editor_unavailable("check_clearance", &result);
    assert_actionable("check_clearance", &message_of(&result), Some(&board));
}

/// F1: `midpoint_failure` used to call this `handler_error`.
#[tokio::test]
async fn jlcpcb_midpoints_report_a_missing_pcb_editor_as_editor_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let output = dir.path().join("fab");
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "export_manufacturing_package",
        json!({ "board": board, "output_dir": output }),
    )
    .await;

    assert_editor_unavailable("export_manufacturing_package", &result);
    let message = message_of(&result);
    assert_actionable("export_manufacturing_package", &message, Some(&board));
    assert!(message.contains("no package was exported"), "{message}");
    assert!(!output.exists());
}

/// F1: `update_footprints_from_library` reported this as a successful
/// preflight conflict (`is_error: false`).
#[tokio::test]
async fn a_footprint_library_update_reports_a_missing_pcb_editor_as_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let kicad = spawn_project_manager(kiapi::common::ApiStatusCode::AsUnhandled);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(
        &handler,
        "update_footprints_from_library",
        json!({ "board": board }),
    )
    .await;

    assert_editor_unavailable("update_footprints_from_library", &result);
    assert_actionable(
        "update_footprints_from_library",
        &message_of(&result),
        Some(&board),
    );
}

/// A KiCad holding `board` that refuses `SaveDocument` with `AS_UNHANDLED`.
fn spawn_kicad_refusing_the_save(board: &Path) -> MockIpcServer {
    use konnect_ipc::builders;
    let document = crate::tools::pcb_board::board_mock::board_document(&board.to_string_lossy());
    MockIpcServer::spawn("refusing-save", move |request| {
        let command = request.message.expect("a command");
        let (status, error_message, message) = if command.type_url.ends_with("GetOpenDocuments") {
            (
                kiapi::common::ApiStatusCode::AsOk,
                String::new(),
                Some(builders::pack_any(
                    &kiapi::common::commands::GetOpenDocumentsResponse {
                        documents: vec![document.clone()],
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                )),
            )
        } else if command.type_url.ends_with("SaveDocument") {
            (
                kiapi::common::ApiStatusCode::AsUnhandled,
                "the save handler is missing".to_string(),
                None,
            )
        } else {
            (kiapi::common::ApiStatusCode::AsOk, String::new(), None)
        };
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: status as i32,
                error_message,
            }),
            header: None,
            message,
        }
    })
}

/// F3: only the document lookup can say "no PCB Editor". A refusal of the
/// save itself is a save failure, worded with what KiCad said.
#[tokio::test]
async fn a_refused_save_is_not_reported_as_a_missing_pcb_editor() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let kicad = spawn_kicad_refusing_the_save(&board);
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(&handler, "save_project", json!({})).await;

    assert!(result.is_error, "{}", text_of(&result));
    assert_ne!(kind_of(&result).as_deref(), Some("editor_unavailable"));
    let text = text_of(&result);
    assert!(!text.contains("no PCB Editor"), "{text}");
    assert!(text.contains("the save handler is missing"), "{text}");
}

/// F4: one classified lookup. An open-document list KiCad does not
/// implement settles the requested check too, so the fields agree.
#[tokio::test]
async fn open_project_reports_an_unimplemented_document_list_consistently() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let lookups = Arc::new(AtomicUsize::new(0));
    let counted = lookups.clone();
    let respond = project_manager_response(kiapi::common::ApiStatusCode::AsUnimplemented);
    let kicad = MockIpcServer::spawn("unimplemented-documents", move |request| {
        if request
            .message
            .as_ref()
            .is_some_and(|command| command.type_url.ends_with("GetOpenDocuments"))
        {
            counted.fetch_add(1, Ordering::SeqCst);
        }
        respond(request)
    });
    let handler = handler_talking_to(kicad.address()).await;

    let result = call(&handler, "open_project", json!({ "path": board })).await;

    let body = body_of(&result);
    let detail = "open_documents_unimplemented_at_endpoint (AS_UNIMPLEMENTED)";
    assert_eq!(body["open_boards_error"], detail, "{body}");
    assert_eq!(body["requested_check_error"], detail, "{body}");
    assert!(body["requested_open"].is_null(), "{body}");
    let message = body["message"].as_str().unwrap_or_default();
    assert!(message.contains("does not implement"), "{message}");
    assert!(!message.contains(RAW_KICAD_TEXT), "{message}");
    assert_eq!(lookups.load(Ordering::SeqCst), 1, "one classified lookup");
}

/// F7: a lock path is shown as a person would type it, never in Windows'
/// verbatim `\\?\` spelling. A no-op on Unix.
#[tokio::test]
async fn a_lock_refusal_names_the_lock_without_a_verbatim_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let lock = konnect_sexp::writer::kicad_editor_lock_path(&board).expect("a lock path");
    std::fs::write(&lock, "someone@somewhere").unwrap();
    let handler = handler_talking_to("").await;

    let result = call(
        &handler,
        "add_mounting_hole",
        json!({ "board": board, "x": 5.0, "y": 6.0, "reference": "H1" }),
    )
    .await;

    assert_eq!(kind_of(&result).as_deref(), Some("unsafe_file_fallback"));
    let message = message_of(&result);
    assert!(message.contains("board.kicad_pcb.lck"), "{message}");
    assert!(!message.contains(r"\\?\"), "{message}");
}
