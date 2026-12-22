//! The built program as an app starts it: over stdin and stdout, without touching the desktop.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn soil(arguments: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_soil"))
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("soil starts")
}

fn send(child: &mut Child, message: Value) {
    let stdin = child.stdin.as_mut().unwrap();
    writeln!(stdin, "{message}").unwrap();
    stdin.flush().unwrap();
}

fn ends_within(child: &mut Child, limit: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < limit {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    false
}

fn hello(version: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": version, "capabilities": {}, "clientInfo": {"name": "test", "version": "1"},
    }})
}

#[test]
fn speaks_only_mcp_and_ends_when_the_host_closes_it() {
    let mut child = soil(&["--mode", "manual"]);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    send(&mut child, hello("2025-06-18"));
    let mut next =
        || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).expect("a line of JSON");
    let info = next();
    assert_eq!(info["result"]["serverInfo"]["name"], "soil");
    assert_eq!(info["result"]["protocolVersion"], "2025-06-18");
    send(
        &mut child,
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    );
    send(
        &mut child,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    );
    assert_eq!(next()["result"]["tools"].as_array().unwrap().len(), 13);
    drop(child.stdin.take());
    assert!(ends_within(&mut child, Duration::from_secs(5)));
    assert!(lines.next().is_none(), "nothing else on stdout");
}

#[cfg(unix)]
#[test]
fn ends_when_told_to() {
    let mut child = soil(&[]);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    send(&mut child, hello("2025-11-25"));
    lines.next().unwrap().unwrap();
    let told = Command::new("kill")
        .arg(child.id().to_string())
        .status()
        .unwrap();
    assert!(told.success());
    assert!(ends_within(&mut child, Duration::from_secs(5)));
}

#[test]
fn a_wrong_setting_is_refused_at_the_start() {
    let output = soil(&["--mode", "yolo"]).wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("manual, auto, autopilot"));
}
