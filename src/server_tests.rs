//! A real MCP client against the server, on the scripted desktop.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use rmcp::ServiceExt;
use rmcp::handler::client::ClientHandler;
use rmcp::model::{ClientCapabilities, ClientConfig, ElicitationCapability};
use rmcp::service::{ClientLifecycleMode, RoleClient, RunningService, serve_client_with_lifecycle};
use serde_json::json;

use super::*;
use crate::desktop::fake::Fake;
use crate::frame::ImageFormat;
use crate::pipeline::Settings;
use crate::policy::Mode;

#[derive(Clone)]
struct Host {
    asks: bool,
    version: ProtocolVersion,
    answer: ElicitationAction,
    questions: Arc<Mutex<Vec<String>>>,
    /// How long the user takes to answer.
    thinks: Duration,
}

impl Host {
    fn new(version: ProtocolVersion, answer: ElicitationAction) -> Self {
        Self {
            asks: true,
            version,
            answer,
            questions: Arc::default(),
            thinks: Duration::ZERO,
        }
    }
}

impl ClientHandler for Host {
    fn get_info(&self) -> ClientConfig {
        let mut capabilities = ClientCapabilities::default();
        if self.asks {
            capabilities.elicitation = Some(ElicitationCapability::new());
        }
        ClientConfig::new(capabilities, Implementation::new("test-host", "1"))
            .with_protocol_version(self.version.clone())
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        if let ElicitRequestParams::FormElicitationParams { message, .. } = request {
            self.questions.lock().unwrap().push(message);
        }
        tokio::time::sleep(self.thinks).await;
        Ok(ElicitResult::new(self.answer.clone()))
    }
}

#[derive(Default)]
struct NoDialog(AtomicUsize);

impl Dialog for NoDialog {
    fn show(&self, _: &str, _: Duration, _: &CancellationToken) -> Answer {
        self.0.fetch_add(1, Ordering::SeqCst);
        Answer::Allow
    }
}

struct Setup {
    client: RunningService<RoleClient, Host>,
    desktop: Arc<Fake>,
    dialog: Arc<NoDialog>,
    soil: Soil,
}

async fn setup(mode: Mode, way: AskWay, host: Host) -> Setup {
    setup_with(mode, way, host, Duration::from_secs(45)).await
}

async fn setup_with(mode: Mode, way: AskWay, host: Host, ask_timeout: Duration) -> Setup {
    let desktop = Fake::new();
    let dialog = Arc::new(NoDialog::default());
    let settings = Settings {
        mode,
        ask_timeout,
        max_edge: 800,
        format: ImageFormat::Jpeg,
        budget: crate::pipeline::BUDGET,
    };
    let soil = Soil::new(desktop.clone(), settings, CancellationToken::new());
    let server = Server::new(soil.clone(), way, dialog.clone());
    let (near, far) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let running = server.serve(far).await.expect("the server starts");
        let _ = running.waiting().await;
    });
    // The 2026-07-28 protocol has no initialize handshake: the client discovers the server instead.
    let lifecycle = if host.version >= ProtocolVersion::V_2026_07_28 {
        ClientLifecycleMode::Discover {
            preferred_versions: vec![host.version.clone()],
        }
    } else {
        ClientLifecycleMode::Initialize
    };
    let client = serve_client_with_lifecycle(host, near, lifecycle)
        .await
        .expect("the client connects");
    Setup {
        client,
        desktop,
        dialog,
        soil,
    }
}

async fn use_tool(s: &Setup, tool: &'static str, arguments: Value) -> CallToolResult {
    let params =
        CallToolRequestParams::new(tool).with_arguments(arguments.as_object().unwrap().clone());
    s.client.call_tool(params).await.expect("a result")
}

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .find_map(|c| c.as_text().map(|t| t.text.clone()))
        .unwrap_or_default()
}

fn image(result: &CallToolResult) -> Option<Vec<u8>> {
    let image = result.content.iter().find_map(|c| c.as_image())?;
    assert_eq!(image.mime_type, "image/jpeg");
    STANDARD.decode(&image.data).ok()
}

const TYPE: &str = "type_text";

fn hello() -> Value {
    json!({"text": "hello", "intent": "greet", "risky": false})
}

#[tokio::test(flavor = "multi_thread")]
async fn the_loop_works_over_mcp() {
    let s = setup(
        Mode::Autopilot,
        AskWay::Auto,
        Host::new(ProtocolVersion::V_2025_11_25, ElicitationAction::Decline),
    )
    .await;
    let tools = s.client.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 13);
    let shot = use_tool(&s, "screenshot", json!({})).await;
    assert_eq!(&image(&shot).unwrap()[..3], &[0xFF, 0xD8, 0xFF]);
    let click = json!({"x": 400, "y": 320, "intent": "open it", "risky": true});
    let after = use_tool(&s, "click", click).await;
    assert_ne!(after.is_error, Some(true), "{}", text(&after));
    assert!(image(&after).is_some());
    assert_eq!(s.desktop.inputs()[0], "move 500 400");
    let bad = use_tool(&s, "click", json!({"x": 1, "y": 1})).await;
    assert_eq!(bad.is_error, Some(true));
    let info = use_tool(&s, "screen_info", json!({})).await;
    assert!(
        text(&info).contains("\"mode\": \"autopilot\""),
        "{}",
        text(&info)
    );
    assert!(
        s.client
            .call_tool(CallToolRequestParams::new("shell"))
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn both_protocols_ask_through_the_host() {
    for version in [ProtocolVersion::V_2025_11_25, ProtocolVersion::V_2026_07_28] {
        let host = Host::new(version.clone(), ElicitationAction::Accept);
        let s = setup(Mode::Manual, AskWay::Auto, host.clone()).await;
        let result = use_tool(&s, TYPE, hello()).await;
        assert_ne!(result.is_error, Some(true), "{version}: {}", text(&result));
        assert_eq!(s.desktop.inputs(), ["text hello"], "{version}");
        let questions = host.questions.lock().unwrap().clone();
        assert_eq!(questions.len(), 1, "{version}");
        assert!(
            questions[0].contains("The agent says: \"greet\""),
            "{}",
            questions[0]
        );
        assert_eq!(s.dialog.0.load(Ordering::SeqCst), 0);
        let between_calls = version >= ProtocolVersion::V_2026_07_28;
        assert_eq!(
            s.soil.questions_between_calls(),
            u32::from(between_calls),
            "{version}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn declining_and_dismissing_are_both_a_no() {
    for version in [ProtocolVersion::V_2025_11_25, ProtocolVersion::V_2026_07_28] {
        for answer in [ElicitationAction::Decline, ElicitationAction::Cancel] {
            let s = setup(
                Mode::Manual,
                AskWay::Auto,
                Host::new(version.clone(), answer),
            )
            .await;
            let result = use_tool(&s, TYPE, hello()).await;
            assert_eq!(result.is_error, Some(true), "{version}");
            assert!(text(&result).contains("said no"), "{}", text(&result));
            assert!(s.desktop.inputs().is_empty());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_host_that_asks_there_is_the_dialog_or_a_refusal() {
    let host = Host {
        asks: false,
        ..Host::new(ProtocolVersion::V_2025_11_25, ElicitationAction::Accept)
    };
    let s = setup(Mode::Manual, AskWay::Auto, host.clone()).await;
    assert_ne!(use_tool(&s, TYPE, hello()).await.is_error, Some(true));
    assert_eq!(s.dialog.0.load(Ordering::SeqCst), 1);
    let s = setup(Mode::Manual, AskWay::Host, host).await;
    let refused = use_tool(&s, TYPE, hello()).await;
    assert!(
        text(&refused).contains("no way to ask"),
        "{}",
        text(&refused)
    );
    assert!(s.desktop.inputs().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn no_answer_in_time_is_a_no() {
    let host = Host {
        thinks: Duration::from_secs(3),
        ..Host::new(ProtocolVersion::V_2025_11_25, ElicitationAction::Accept)
    };
    let s = setup_with(Mode::Manual, AskWay::Auto, host, Duration::from_millis(300)).await;
    let late = use_tool(&s, TYPE, hello()).await;
    assert_eq!(late.is_error, Some(true));
    assert!(
        text(&late).contains("didn't answer in time"),
        "{}",
        text(&late)
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(s.desktop.inputs().is_empty(), "a late yes does nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_dialog_can_be_forced() {
    let host = Host::new(ProtocolVersion::V_2026_07_28, ElicitationAction::Decline);
    let s = setup(Mode::Manual, AskWay::Dialog, host).await;
    assert_ne!(use_tool(&s, TYPE, hello()).await.is_error, Some(true));
    assert_eq!(s.dialog.0.load(Ordering::SeqCst), 1);
}

#[test]
fn a_call_is_the_same_in_any_order() {
    let a = json!({"x": 1, "y": 2});
    let mut b = Map::new();
    b.insert("y".into(), 2.into());
    b.insert("x".into(), 1.into());
    assert_eq!(
        identity("click", a.as_object().unwrap()),
        identity("click", &b)
    );
    assert_ne!(identity("click", &b), identity("move", &b));
}

#[test]
fn a_missing_answer_is_a_no() {
    let request = CallToolRequestParams::new("click").with_request_state("h");
    assert!(!resume(&request).unwrap().allowed);
    assert!(resume(&CallToolRequestParams::new("click")).is_none());
}
