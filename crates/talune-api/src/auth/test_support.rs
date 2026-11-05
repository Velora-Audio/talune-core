use super::device::Polling;
use super::{Auth, Endpoints};
use crate::config::Config;
use crate::secret::memory::MemoryStore;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub(super) const DEVICE_BODY: &str = r#"{"deviceCode":"fixture-device-code","userCode":"ABCDE","verificationUri":"https://link.example/ABCDE","verificationUriComplete":"https://link.example/ABCDE?flow=device","expiresIn":300,"interval":0}"#;
pub(super) const TOKEN_BODY: &str = r#"{"access_token":"fixture-access","refresh_token":"fixture-refresh","expires_in":14400,"token_type":"Bearer","scope":"r_usr"}"#;
pub(super) const PENDING_BODY: &str = r#"{"status":400,"error":"authorization_pending"}"#;
pub(super) const SLOW_DOWN_BODY: &str = r#"{"status":400,"error":"slow_down"}"#;
pub(super) const EXPIRED_BODY: &str = r#"{"status":400,"error":"expired_token"}"#;
pub(super) const DENIED_BODY: &str = r#"{"status":400,"error":"access_denied"}"#;
pub(super) const INVALID_GRANT_BODY: &str = r#"{"status":400,"error":"invalid_grant"}"#;

pub(super) const SLOW_DOWN_STEP: Duration = Duration::from_millis(80);

pub(super) type Reply = (u16, &'static str);

#[derive(Clone, Debug)]
pub(super) struct Recorded {
    pub(super) body: String,
    pub(super) at: Instant,
}

struct State {
    device_body: String,
    token_script: VecDeque<Reply>,
    last_token: Reply,
    requests: Vec<(String, Recorded)>,
}

pub(super) struct TestServer {
    pub(super) base: String,
    state: Arc<Mutex<State>>,
    task: tokio::task::JoinHandle<()>,
}

impl TestServer {
    pub(super) async fn start(device_body: &str, token_script: &[Reply]) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let last_token = token_script.last().copied().unwrap_or((500, "{}"));
        let state = Arc::new(Mutex::new(State {
            device_body: device_body.to_string(),
            token_script: token_script.iter().copied().collect(),
            last_token,
            requests: Vec::new(),
        }));
        let shared = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(serve(stream, shared.clone()));
            }
        });
        Self { base, state, task }
    }

    pub(super) fn requests(&self, path: &str) -> Vec<Recorded> {
        self.state
            .lock()
            .expect("server state")
            .requests
            .iter()
            .filter(|(recorded, _)| recorded == path)
            .map(|(_, request)| request.clone())
            .collect()
    }

    pub(super) fn count(&self, path: &str) -> usize {
        self.requests(path).len()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(mut stream: TcpStream, state: Arc<Mutex<State>>) {
    let Some((path, body)) = read_request(&mut stream).await else {
        return;
    };
    let (status, reply) = {
        let mut state = state.lock().expect("server state");
        state.requests.push((
            path.clone(),
            Recorded {
                body,
                at: Instant::now(),
            },
        ));
        match path.as_str() {
            "/device" => (200, state.device_body.clone()),
            "/token" => {
                let (status, body) = state.token_script.pop_front().unwrap_or(state.last_token);
                (status, body.to_string())
            }
            _ => (200, "{}".to_string()),
        }
    };
    let response = format!(
        "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(position) = find(&buffer, b"\r\n\r\n") {
            break position + 4;
        }
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    while buffer.len() < header_end + length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let path = head.split_whitespace().nth(1)?.to_string();
    let body = String::from_utf8_lossy(&buffer[header_end..]).to_string();
    Some((path, body))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub(super) struct TempPath(PathBuf);

impl TempPath {
    fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self(std::env::temp_dir().join(format!("talune-login-{}-{nanos}.json", std::process::id())))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPath {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(super) struct Fixture {
    pub(super) server: TestServer,
    pub(super) store: Arc<MemoryStore>,
    pub(super) auth: Auth,
    path: TempPath,
}

impl Fixture {
    pub(super) fn token_path(&self) -> &Path {
        self.path.path()
    }
}

fn config() -> Config {
    Config {
        client_id: "client".to_string(),
        client_secret: None,
        redirect_uri: "http://127.0.0.1:8788/callback".to_string(),
        scopes: "r_usr w_usr".to_string(),
        country: "BR".to_string(),
        client_unique_key: None,
    }
}

pub(super) async fn fixture(device_body: &str, token_script: &[Reply]) -> Fixture {
    let server = TestServer::start(device_body, token_script).await;
    let store = Arc::new(MemoryStore::new());
    let path = TempPath::new();
    let auth = auth_for(&server.base, &store, &path);
    Fixture {
        server,
        store,
        auth,
        path,
    }
}

fn auth_for(base: &str, store: &Arc<MemoryStore>, path: &TempPath) -> Auth {
    Auth::new(config(), store.clone())
        .with_endpoints(Endpoints {
            auth: format!("{base}/authorize"),
            token: format!("{base}/token"),
            api: format!("{base}/v1"),
            device: format!("{base}/device"),
        })
        .with_token_path(path.path().to_path_buf())
        .with_polling(Polling {
            min_interval: Duration::ZERO,
            slow_down_step: SLOW_DOWN_STEP,
        })
}
