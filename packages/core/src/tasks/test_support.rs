//! Fixtures shared by the task module's tests.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use crate::app::config::{AppConfig, ProxyMode};
use crate::store::{EventPayload, NewUserTurn, PlanDetails, PlanStep, RunEnd, RunUsage};

pub(super) fn server(
    response_body: &str,
) -> (String, Arc<Mutex<String>>, std::thread::JoinHandle<()>) {
    let response_body = response_body.to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(String::new()));
    let seen_by_server = seen.clone();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut raw = Vec::new();
        let mut buffer = [0_u8; 4096];
        loop {
            let read = stream.read(&mut buffer).unwrap();
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&buffer[..read]);
            if let Some(head) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&raw[..head]).to_ascii_lowercase();
                let length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if raw.len() >= head + 4 + length {
                    *seen_by_server.lock().unwrap() = String::from_utf8_lossy(&raw).into_owned();
                    break;
                }
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            response_body.len(),
            response_body
        );
        stream.write_all(response.as_bytes()).unwrap();
    });
    (format!("http://{address}"), seen, handle)
}

pub(super) fn planner_response(content: &str) -> String {
    json!({
        "choices": [{
            "message": {
                "content": [{ "type": "text", "text": content }]
            }
        }]
    })
    .to_string()
}

pub(super) fn plan_body() -> String {
    json!({
        "objective": "Implement the Queue view",
        "changes": "Add the queue page and its task list.",
        "steps": [
            {
                "title": "Add the view",
                "outcome": "The queue page renders.",
                "files": ["src/queue/Queue.tsx"],
                "verification": "pnpm test"
            },
            {
                "title": "Add the board",
                "outcome": "Steps appear as cards.",
                "dependsOn": [0],
                "verification": "pnpm test"
            }
        ],
        "risks": ["The board may grow large."],
        "questions": []
    })
    .to_string()
}

pub(super) fn config(base_url: String) -> AppConfig {
    AppConfig {
        base_url,
        api_key: "secret".into(),
        model: "planner".into(),
        proxy_mode: ProxyMode::Direct,
        context_window: 64_000,
        ..Default::default()
    }
}

pub(super) fn seed_chat(store: &crate::store::Store, workspace: &str) {
    store.create_session("s", workspace, 1).unwrap();
    let turn = NewUserTurn {
        message: json!({ "role": "user", "content": "Plan a queue view" }),
        display: None,
        title: Some("Plan a queue view".into()),
    };
    store.begin_run("s", "r", &turn, 2).unwrap();
    store
        .finish_run(&RunEnd {
            session_id: "s".into(),
            run_id: "r".into(),
            start_seq: 1,
            status: "done",
            finished_at: 3,
            appended: vec![EventPayload::Message {
                message: json!({
                    "role": "assistant",
                    "content": "The plan is in docs/queue.md and the board should be read-only."
                }),
                display: Some(json!({ "runId": "r" })),
            }],
            compaction: None,
            context: None,
            usage: RunUsage::default(),
            error: None,
        })
        .unwrap();
}

pub(super) fn initialized_repository(root: &Path) {
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    std::fs::write(root.join("tracked.txt"), "initial\n").unwrap();
    crate::workspace::git::commit_all(root, "Initial").unwrap();
}

pub(super) fn branch_present(root: &Path, branch: &str) -> bool {
    std::process::Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(root)
        .status()
        .unwrap()
        .success()
}

pub(super) fn head_sha(root: &Path) -> String {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

pub(super) fn two_card_plan() -> PlanDetails {
    PlanDetails {
        objective: "Ship it".into(),
        changes: "Add the queue".into(),
        steps: vec![
            PlanStep {
                title: "First".into(),
                outcome: "First works".into(),
                files: vec!["src/first.rs".into()],
                components: Vec::new(),
                depends_on: Vec::new(),
                verification: "cargo test".into(),
            },
            PlanStep {
                title: "Second".into(),
                outcome: "Second works".into(),
                files: vec!["src/second.rs".into()],
                components: Vec::new(),
                depends_on: vec![1],
                verification: "pnpm test".into(),
            },
        ],
        risks: Vec::new(),
        questions: Vec::new(),
    }
}
