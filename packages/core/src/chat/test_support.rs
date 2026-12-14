use std::sync::{Arc, Mutex};

use crate::AppConfig;

pub(crate) fn state(
    config: AppConfig,
) -> (crate::SharedState, crate::store::Store, std::path::PathBuf) {
    let root = crate::tools::test_support::temp_root("compaction-run");
    let database = root.join("oaklet.db");
    let store = crate::store::Store::open(&database).unwrap();
    let state = Arc::new(crate::AppState {
        exit: Mutex::new(crate::app::shutdown::ExitState::Running),
        config: Mutex::new(config),
        config_path: Default::default(),
        config_write: Mutex::new(()),
        windows: Mutex::new(Default::default()),
        spill_root: Default::default(),
        approvals: Mutex::new(Default::default()),
        chat: crate::chat::ChatState::open(&database).unwrap(),
        task_operations: Default::default(),
        command_allow_all: Mutex::new(Default::default()),
        terminal: Mutex::new(Default::default()),
        jobs: Arc::new(crate::tools::jobs::JobRegistry::new()),
        architecture: Mutex::new(Default::default()),
        ids: std::sync::atomic::AtomicU64::new(0),
    });
    (state, store, root)
}

/// A one-request OpenAI-compatible SSE provider for agent tests.
pub(crate) fn sse_server(chunks: &'static [&'static str]) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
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
                    break;
                }
            }
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"
        )
        .unwrap();
        for chunk in chunks {
            stream.write_all(chunk.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });
    (format!("http://{address}"), server)
}
