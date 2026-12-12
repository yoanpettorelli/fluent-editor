//! Actual-HTTP integration tests: the real `HttpTransport` (ureq)
//! against a local stub GitHub API server.
//!
//! The stub deliberately answers the collaborators-permission
//! endpoint with GitHub's realistic fine-grained-token failure
//! (`403 Resource not accessible by personal access token`) if it
//! is ever called — the engine must not depend on it: maintainer
//! detection comes from the repo object's `permissions` block.

#![cfg(feature = "github")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use fluent_editor::github::client::HttpTransport;
use fluent_editor::github::config::RemoteConfig;
use fluent_editor::github::manifest::blob_sha1;
use fluent_editor::github::sync::{SyncRequest, TargetKind, preview_sync};
use fluent_editor::project::LocalSyncFile;

const TOKEN: &str = "github_pat_SECRETTESTVALUE123";
const MAIN_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const EN: &str = "hello = Hello\n";
const FR_BASE: &str = "hello = Bonjour\n";
const FR_CHANGED: &str = "hello = Salut\n";

#[derive(Clone)]
struct StubOptions {
    repo_forbidden: bool,
    push: bool,
}

struct StubServer {
    base_url: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl StubServer {
    fn start(options: StubOptions) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_requests = requests.clone();
        let thread_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            loop {
                if thread_stop.load(Ordering::SeqCst) {
                    break;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        let reqs = thread_requests.clone();
                        let opts = options.clone();
                        std::thread::spawn(move || handle_connection(stream, opts, reqs));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn request_lines(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for StubServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    options: StubOptions,
    requests: Arc<Mutex<Vec<String>>>,
) {
    // Accepted sockets inherit the listener's non-blocking flag on some
    // platforms (BSD/macOS): reads would return WouldBlock before the
    // client even sends, dropping the socket mid-request (client sees
    // "Connection reset by peer" — a rare flake before this was forced).
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut received: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    // Serve sequential requests on this connection (keep-alive safe):
    // ureq may reuse the connection, and closing after one response
    // raced with its next request under parallel tests.
    loop {
        let header_end = loop {
            if let Some(pos) = received.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => received.extend_from_slice(&chunk[..n]),
            }
        };
        let header_text = String::from_utf8_lossy(&received[..header_end]).to_string();
        let content_length: usize = header_text
            .lines()
            .filter_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse().ok()
                } else {
                    None
                }
            })
            .next()
            .unwrap_or(0);
        let total = header_end + 4 + content_length;
        while received.len() < total {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => received.extend_from_slice(&chunk[..n]),
            }
        }
        let request: Vec<u8> = received.drain(..total).collect();
        let text = String::from_utf8_lossy(&request).to_string();
        let first_line = text.lines().next().unwrap_or_default().to_string();
        let mut parts = first_line.split_whitespace();
        let method = parts.next().unwrap_or_default().to_string();
        let path = parts.next().unwrap_or_default().to_string();
        requests.lock().unwrap().push(format!("{method} {path}"));

        let (status, body) = route(&method, &path, &options);
        let reason = match status {
            200 => "OK",
            403 => "Forbidden",
            404 => "Not Found",
            _ => "Error",
        };
        let close = header_text.to_lowercase().contains("connection: close");
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{}\r\n\r\n{body}",
            body.len(),
            if close {
                "connection: close"
            } else {
                "connection: keep-alive"
            }
        );
        if stream.write_all(response.as_bytes()).is_err() || close {
            return;
        }
    }
}

fn route(method: &str, path: &str, options: &StubOptions) -> (u16, String) {
    let forbidden = || {
        (
            403,
            r#"{"message":"Resource not accessible by personal access token","documentation_url":"https://docs.github.com/rest"}"#
                .to_string(),
        )
    };
    if path.contains("/collaborators/") {
        // The endpoint the engine must never depend on.
        return forbidden();
    }
    match (method, path) {
        ("GET", "/user") => (200, r#"{"login":"maira"}"#.to_string()),
        ("GET", "/repos/acme/app") => {
            if options.repo_forbidden {
                forbidden()
            } else {
                (
                    200,
                    format!(
                        r#"{{"name":"app","owner":{{"login":"acme"}},"default_branch":"main","fork":false,"permissions":{{"admin":false,"maintain":false,"push":{},"pull":true}}}}"#,
                        options.push
                    ),
                )
            }
        }
        ("GET", "/repos/acme/app/git/ref/heads/main") => {
            (200, format!(r#"{{"object":{{"sha":"{MAIN_SHA}"}}}}"#))
        }
        ("GET", p) if p.contains("/git/ref/heads/fluent-editor/translations") => {
            (404, r#"{"message":"Not Found"}"#.to_string())
        }
        ("GET", p) if p.starts_with(&format!("/repos/acme/app/git/trees/{MAIN_SHA}")) => {
            let entry = |path: &str, text: &str| {
                format!(
                    r#"{{"path":"{path}","mode":"100644","type":"blob","sha":"{}","size":{}}}"#,
                    blob_sha1(text.as_bytes()),
                    text.len()
                )
            };
            (
                200,
                format!(
                    r#"{{"sha":"{}","truncated":false,"tree":[{},{}]}}"#,
                    "b".repeat(40),
                    entry("locales/en-US/app.ftl", EN),
                    entry("locales/fr/app.ftl", FR_BASE)
                ),
            )
        }
        _ => (404, r#"{"message":"Not Found"}"#.to_string()),
    }
}

fn request(files: Vec<LocalSyncFile>) -> SyncRequest {
    SyncRequest {
        config: RemoteConfig::new("acme", "app"),
        locale: None,
        local_files: files,
        local_locales_root_rel: "locales".into(),
        local_single_locale: false,
        state: fluent_editor::github::state::SyncState::default(),
    }
}

fn local(path: &str, text: &str) -> LocalSyncFile {
    LocalSyncFile {
        relative_path: PathBuf::from(path),
        text: text.to_string(),
    }
}

#[test]
fn preview_succeeds_without_calling_collaborators_endpoint() {
    let server = StubServer::start(StubOptions {
        repo_forbidden: false,
        push: true,
    });
    let transport = HttpTransport::with_base_url(Some(TOKEN.into()), server.base_url.clone());
    let req = request(vec![
        local("locales/en-US/app.ftl", EN),
        local("locales/fr/app.ftl", FR_CHANGED),
    ]);
    let preview = preview_sync(&transport, &req).unwrap();
    assert_eq!(preview.target.kind, TargetKind::Direct);
    assert_eq!(preview.branch, "fluent-editor/translations");
    assert_eq!(preview.uploads, vec!["locales/fr/app.ftl".to_string()]);
    let seen = server.request_lines().join("\n");
    assert!(
        !seen.contains("collaborators"),
        "engine called the forbidden collaborators endpoint:\n{seen}"
    );
    assert!(seen.contains("GET /repos/acme/app"), "{seen}");
}

#[test]
fn repo_forbidden_error_names_endpoint_status_and_required_permission() {
    let server = StubServer::start(StubOptions {
        repo_forbidden: true,
        push: false,
    });
    let transport = HttpTransport::with_base_url(Some(TOKEN.into()), server.base_url.clone());
    let req = request(vec![local("locales/fr/app.ftl", FR_CHANGED)]);
    let err = preview_sync(&transport, &req).unwrap_err();
    let text = err.to_string();
    assert!(text.contains("403"), "{text}");
    assert!(text.contains("GET /repos/acme/app"), "{text}");
    assert!(text.contains("Metadata: Read"), "{text}");
    assert!(
        text.contains("Resource not accessible by personal access token"),
        "{text}"
    );
    assert!(
        !text.contains(TOKEN),
        "error must never expose the token: {text}"
    );
}

#[test]
fn read_only_repo_permissions_route_to_fork_target() {
    let server = StubServer::start(StubOptions {
        repo_forbidden: false,
        push: false,
    });
    let transport = HttpTransport::with_base_url(Some(TOKEN.into()), server.base_url.clone());
    // A fork-target preview would call ensure_fork; instead assert via
    // validate: direct-vs-fork decision comes from repo permissions.
    let info = fluent_editor::github::sync::validate_and_discover(
        &transport,
        &RemoteConfig::new("acme", "app"),
    )
    .unwrap();
    assert_eq!(info.target_kind, TargetKind::Fork);
    assert_eq!(info.permission.as_deref(), Some("read"));
    let seen = server.request_lines().join("\n");
    assert!(!seen.contains("collaborators"), "{seen}");
}
