//! GitHub REST transport.
//!
//! [`GitHubTransport`] is the sync engine's whole view of the API,
//! so tests drive it with an in-memory fake. [`HttpTransport`] is
//! the blocking ureq implementation: pinned to `api.github.com`,
//! no redirects (a renamed repo surfaces as an error instead of
//! silently following — and the bearer token can never be bounced
//! to another host), bounded retries on idempotent calls only.

use std::sync::Mutex;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD as BASE64};

use super::auth::redact;
use super::manifest::RemoteEntry;
use super::{GithubError, GithubResult};

#[derive(Clone, Debug, Default)]
pub struct RateLimit {
    pub limit: u64,
    pub remaining: u64,
    pub reset_unix: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepoInfo {
    pub owner: String,
    pub name: String,
    pub default_branch: String,
    pub fork: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UserInfo {
    pub login: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompareInfo {
    pub merge_base_sha: String,
    pub status: String,
    pub ahead_by: u64,
    pub behind_by: u64,
}

#[derive(Clone, Debug)]
pub struct TreeInfo {
    pub sha: String,
    pub truncated: bool,
    pub entries: Vec<RemoteEntry>,
}

/// One tree creation entry; `sha: None` deletes the path.
#[derive(Clone, Debug)]
pub struct TreeEntryInput {
    pub path: String,
    pub sha: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrInfo {
    pub number: u64,
    pub html_url: String,
    pub title: String,
}

pub trait GitHubTransport: Send + Sync {
    fn rate_limit(&self) -> Option<RateLimit> {
        None
    }
    fn get_user(&self) -> GithubResult<UserInfo>;
    fn get_repo(&self, owner: &str, repo: &str) -> GithubResult<RepoInfo>;
    /// `admin`/`maintain`/`write`/`read`/`none`, or `None` when the
    /// API has no record for this user (typical for non-members).
    fn get_permission(
        &self,
        owner: &str,
        repo: &str,
        username: &str,
    ) -> GithubResult<Option<String>>;
    fn get_ref_sha(&self, owner: &str, repo: &str, branch: &str) -> GithubResult<Option<String>>;
    fn create_ref(&self, owner: &str, repo: &str, branch: &str, sha: &str) -> GithubResult<()>;
    /// Advance a branch without force. Implementations must map a
    /// rejected update to [`GithubError::HeadMoved`].
    fn update_ref(&self, owner: &str, repo: &str, branch: &str, new_sha: &str) -> GithubResult<()>;
    fn get_tree(
        &self,
        owner: &str,
        repo: &str,
        sha: &str,
        recursive: bool,
    ) -> GithubResult<TreeInfo>;
    fn get_commit_tree(&self, owner: &str, repo: &str, commit_sha: &str) -> GithubResult<String>;
    fn get_blob_bytes(&self, owner: &str, repo: &str, sha: &str) -> GithubResult<Vec<u8>>;
    fn create_blob(&self, owner: &str, repo: &str, contents: &[u8]) -> GithubResult<String>;
    fn create_tree(
        &self,
        owner: &str,
        repo: &str,
        base_tree: Option<&str>,
        entries: &[TreeEntryInput],
    ) -> GithubResult<String>;
    fn create_commit(
        &self,
        owner: &str,
        repo: &str,
        message: &str,
        tree: &str,
        parents: &[&str],
    ) -> GithubResult<String>;
    fn compare(&self, owner: &str, repo: &str, base: &str, head: &str)
    -> GithubResult<CompareInfo>;
    fn ensure_fork(
        &self,
        upstream_owner: &str,
        upstream_repo: &str,
        username: &str,
    ) -> GithubResult<RepoInfo>;
    fn list_open_prs(&self, owner: &str, repo: &str, head: &str) -> GithubResult<Vec<PrInfo>>;
    #[allow(clippy::too_many_arguments)]
    fn create_pr(
        &self,
        owner: &str,
        repo: &str,
        title: &str,
        head: &str,
        base: &str,
        body: &str,
        draft: bool,
        maintainer_can_modify: bool,
    ) -> GithubResult<PrInfo>;
}

const API_BASE: &str = "https://api.github.com";
const API_VERSION: &str = "2022-11-28";

pub struct HttpTransport {
    token: Option<String>,
    agent: ureq::Agent,
    rate: Mutex<Option<RateLimit>>,
}

impl HttpTransport {
    pub fn new(token: Option<String>) -> Self {
        let config = ureq::config::Config::builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .max_redirects(0)
            .build();
        Self {
            token,
            agent: ureq::Agent::new_with_config(config),
            rate: Mutex::new(None),
        }
    }

    fn with_headers<T>(
        req: ureq::RequestBuilder<T>,
        token: &Option<String>,
    ) -> ureq::RequestBuilder<T> {
        let req = req
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", API_VERSION)
            .header("User-Agent", "fluent-editor");
        match token {
            Some(token) => req.header("Authorization", format!("Bearer {token}")),
            None => req,
        }
    }

    fn scrub(&self, text: &str) -> String {
        match &self.token {
            Some(token) => redact(text, token),
            None => text.to_string(),
        }
    }

    fn note_rate_limit(&self, response: &ureq::http::Response<ureq::Body>) {
        let get = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
        };
        if let (Some(limit), Some(remaining), Some(reset)) = (
            get("x-ratelimit-limit"),
            get("x-ratelimit-remaining"),
            get("x-ratelimit-reset"),
        ) && let Ok(mut slot) = self.rate.lock()
        {
            *slot = Some(RateLimit {
                limit,
                remaining,
                reset_unix: reset,
            });
        }
    }

    /// One HTTP round trip; on HTTP failure the GitHub `message`
    /// (scrubbed, truncated) is preserved in the typed error.
    fn request_json(
        &self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
        retryable: bool,
    ) -> GithubResult<serde_json::Value> {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let result = self.request_once(method, path, body);
            match result {
                Ok(value) => return Ok(value),
                Err(err) => {
                    let retry_after = match &err {
                        GithubError::RateLimited {
                            retry_after_secs, ..
                        } => Some(*retry_after_secs),
                        GithubError::Http { status, .. } if *status >= 500 => Some(1),
                        _ => None,
                    };
                    if !retryable || attempt >= 3 {
                        return Err(err);
                    }
                    let Some(wait) = retry_after else {
                        return Err(err);
                    };
                    if wait > 60 {
                        return Err(err);
                    }
                    std::thread::sleep(Duration::from_secs(wait.max(1)));
                }
            }
        }
    }

    fn request_once(
        &self,
        method: &str,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> GithubResult<serde_json::Value> {
        let url = format!("{API_BASE}{path}");
        let sent = match (method, body) {
            ("GET", _) => Self::with_headers(self.agent.get(&url), &self.token)
                .call()
                .map_err(|e| self.transport_err(e)),
            ("POST", Some(value)) => Self::with_headers(self.agent.post(&url), &self.token)
                .send_json(value.clone())
                .map_err(|e| self.transport_err(e)),
            ("POST", None) => Self::with_headers(self.agent.post(&url), &self.token)
                .send_empty()
                .map_err(|e| self.transport_err(e)),
            ("PATCH", Some(value)) => Self::with_headers(self.agent.patch(&url), &self.token)
                .send_json(value.clone())
                .map_err(|e| self.transport_err(e)),
            ("PATCH", None) => Self::with_headers(self.agent.patch(&url), &self.token)
                .send_empty()
                .map_err(|e| self.transport_err(e)),
            (other, _) => {
                return Err(GithubError::Transport(format!(
                    "unsupported method {other}"
                )));
            }
        };
        let mut response = sent?;
        self.note_rate_limit(&response);
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap_or_default();
        let message = json_message(&text);
        let remaining_zero = self
            .rate
            .lock()
            .ok()
            .and_then(|r| r.as_ref().map(|r| r.remaining))
            .unwrap_or(1)
            == 0;
        if (200..300).contains(&status) {
            if text.trim().is_empty() {
                return Ok(serde_json::Value::Null);
            }
            return serde_json::from_str(&text).map_err(|e| {
                GithubError::Transport(self.scrub(&format!("invalid API response: {e}")))
            });
        }
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(60);
        let message = self.scrub(&message);
        match status {
            429 | 403 if remaining_zero || status == 429 => Err(GithubError::RateLimited {
                retry_after_secs: retry_after,
                message,
            }),
            401 | 403 => Err(GithubError::PermissionDenied(message)),
            404 => Err(GithubError::NotFound(message)),
            _ => Err(GithubError::Http { status, message }),
        }
    }

    fn transport_err(&self, err: ureq::Error) -> GithubError {
        GithubError::Transport(self.scrub(&err.to_string()))
    }
}

impl GitHubTransport for HttpTransport {
    fn rate_limit(&self) -> Option<RateLimit> {
        self.rate.lock().ok().and_then(|r| r.clone())
    }

    fn get_user(&self) -> GithubResult<UserInfo> {
        let v = self.request_json("GET", "/user", None, true)?;
        let login = str_field(&v, "login");
        if login.is_empty() {
            return Err(GithubError::Transport(
                "GitHub did not return a login".into(),
            ));
        }
        Ok(UserInfo { login })
    }

    fn get_repo(&self, owner: &str, repo: &str) -> GithubResult<RepoInfo> {
        let v = self.request_json(
            "GET",
            &format!("/repos/{}/{}", seg(owner), seg(repo)),
            None,
            true,
        )?;
        Ok(parse_repo(&v))
    }

    fn get_permission(
        &self,
        owner: &str,
        repo: &str,
        username: &str,
    ) -> GithubResult<Option<String>> {
        let path = format!(
            "/repos/{}/{}/collaborator/permission/{}",
            seg(owner),
            seg(repo),
            seg(username)
        );
        match self.request_json("GET", &path, None, true) {
            Ok(v) => Ok(Some(str_field(&v, "permission"))),
            Err(GithubError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn get_ref_sha(&self, owner: &str, repo: &str, branch: &str) -> GithubResult<Option<String>> {
        let path = format!(
            "/repos/{}/{}/git/ref/heads/{}",
            seg(owner),
            seg(repo),
            branch_path(branch)
        );
        match self.request_json("GET", &path, None, true) {
            Ok(v) => Ok(Some(str_field(&v["object"], "sha"))),
            Err(GithubError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn create_ref(&self, owner: &str, repo: &str, branch: &str, sha: &str) -> GithubResult<()> {
        let body = serde_json::json!({
            "ref": format!("refs/heads/{branch}"),
            "sha": sha,
        });
        let path = format!("/repos/{}/{}/git/refs", seg(owner), seg(repo));
        self.request_json("POST", &path, Some(&body), false)?;
        Ok(())
    }

    fn update_ref(&self, owner: &str, repo: &str, branch: &str, new_sha: &str) -> GithubResult<()> {
        let body = serde_json::json!({ "sha": new_sha, "force": false });
        let path = format!(
            "/repos/{}/{}/git/refs/heads/{}",
            seg(owner),
            seg(repo),
            branch_path(branch)
        );
        match self.request_json("PATCH", &path, Some(&body), false) {
            Ok(_) => Ok(()),
            Err(GithubError::Http {
                status: 422,
                message,
            }) => Err(GithubError::HeadMoved(message)),
            Err(GithubError::Http {
                status: 409,
                message,
            }) => Err(GithubError::HeadMoved(message)),
            Err(e) => Err(e),
        }
    }

    fn get_tree(
        &self,
        owner: &str,
        repo: &str,
        sha: &str,
        recursive: bool,
    ) -> GithubResult<TreeInfo> {
        let suffix = if recursive { "?recursive=1" } else { "" };
        let path = format!(
            "/repos/{}/{}/git/trees/{}{suffix}",
            seg(owner),
            seg(repo),
            seg(sha)
        );
        let v = self.request_json("GET", &path, None, true)?;
        let entries = v
            .get("tree")
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|e| RemoteEntry {
                        path: str_field(e, "path"),
                        sha: str_field(e, "sha"),
                        size: e.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
                        mode: str_field(e, "mode"),
                        kind: str_field(e, "type"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(TreeInfo {
            sha: str_field(&v, "sha"),
            truncated: v
                .get("truncated")
                .and_then(|t| t.as_bool())
                .unwrap_or(false),
            entries,
        })
    }

    fn get_commit_tree(&self, owner: &str, repo: &str, commit_sha: &str) -> GithubResult<String> {
        let path = format!(
            "/repos/{}/{}/git/commits/{}",
            seg(owner),
            seg(repo),
            seg(commit_sha)
        );
        let v = self.request_json("GET", &path, None, true)?;
        Ok(str_field(&v["tree"], "sha"))
    }

    fn get_blob_bytes(&self, owner: &str, repo: &str, sha: &str) -> GithubResult<Vec<u8>> {
        let path = format!("/repos/{}/{}/git/blobs/{}", seg(owner), seg(repo), seg(sha));
        let v = self.request_json("GET", &path, None, true)?;
        if str_field(&v, "encoding") != "base64" {
            return Err(GithubError::Unsupported(format!(
                "blob {sha} has unexpected encoding"
            )));
        }
        let compact: String = str_field(&v, "content")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        BASE64
            .decode(compact.as_bytes())
            .map_err(|e| GithubError::Transport(format!("invalid blob content: {e}")))
    }

    fn create_blob(&self, owner: &str, repo: &str, contents: &[u8]) -> GithubResult<String> {
        let body = serde_json::json!({
            "content": BASE64.encode(contents),
            "encoding": "base64",
        });
        let path = format!("/repos/{}/{}/git/blobs", seg(owner), seg(repo));
        let v = self.request_json("POST", &path, Some(&body), true)?;
        Ok(str_field(&v, "sha"))
    }

    fn create_tree(
        &self,
        owner: &str,
        repo: &str,
        base_tree: Option<&str>,
        entries: &[TreeEntryInput],
    ) -> GithubResult<String> {
        let mut body = serde_json::Map::new();
        if let Some(base) = base_tree {
            body.insert("base_tree".into(), base.into());
        }
        let tree: Vec<serde_json::Value> = entries
            .iter()
            .map(|e| {
                serde_json::json!({
                    "path": e.path,
                    "mode": "100644",
                    "type": "blob",
                    "sha": e.sha.clone(),
                })
            })
            .collect();
        body.insert("tree".into(), serde_json::Value::Array(tree));
        let path = format!("/repos/{}/{}/git/trees", seg(owner), seg(repo));
        let v = self.request_json("POST", &path, Some(&serde_json::Value::Object(body)), true)?;
        Ok(str_field(&v, "sha"))
    }

    fn create_commit(
        &self,
        owner: &str,
        repo: &str,
        message: &str,
        tree: &str,
        parents: &[&str],
    ) -> GithubResult<String> {
        let body = serde_json::json!({
            "message": message,
            "tree": tree,
            "parents": parents,
        });
        let path = format!("/repos/{}/{}/git/commits", seg(owner), seg(repo));
        let v = self.request_json("POST", &path, Some(&body), true)?;
        Ok(str_field(&v, "sha"))
    }

    fn compare(
        &self,
        owner: &str,
        repo: &str,
        base: &str,
        head: &str,
    ) -> GithubResult<CompareInfo> {
        let path = format!(
            "/repos/{}/{}/compare/{}...{}",
            seg(owner),
            seg(repo),
            branch_path(base),
            branch_path(head)
        );
        let v = self.request_json("GET", &path, None, true)?;
        Ok(CompareInfo {
            merge_base_sha: str_field(&v["merge_base_commit"], "sha"),
            status: str_field(&v, "status"),
            ahead_by: v.get("ahead_by").and_then(|n| n.as_u64()).unwrap_or(0),
            behind_by: v.get("behind_by").and_then(|n| n.as_u64()).unwrap_or(0),
        })
    }

    fn ensure_fork(
        &self,
        upstream_owner: &str,
        upstream_repo: &str,
        username: &str,
    ) -> GithubResult<RepoInfo> {
        if let Ok(info) = self.get_repo(username, upstream_repo)
            && info.fork
        {
            return Ok(info);
        }
        let path = format!(
            "/repos/{}/{}/forks",
            seg(upstream_owner),
            seg(upstream_repo)
        );
        let v = self.request_json("POST", &path, Some(&serde_json::json!({})), false)?;
        let created = parse_repo(&v);
        for _ in 0..5 {
            if let Ok(info) = self.get_repo(username, upstream_repo) {
                return Ok(info);
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        Ok(created)
    }

    fn list_open_prs(&self, owner: &str, repo: &str, head: &str) -> GithubResult<Vec<PrInfo>> {
        let path = format!(
            "/repos/{}/{}/pulls?head={}&state=open&per_page=100",
            seg(owner),
            seg(repo),
            seg(head)
        );
        let v = self.request_json("GET", &path, None, true)?;
        Ok(v.as_array()
            .map(|arr| arr.iter().map(parse_pr).collect())
            .unwrap_or_default())
    }

    #[allow(clippy::too_many_arguments)]
    fn create_pr(
        &self,
        owner: &str,
        repo: &str,
        title: &str,
        head: &str,
        base: &str,
        body: &str,
        draft: bool,
        maintainer_can_modify: bool,
    ) -> GithubResult<PrInfo> {
        let payload = serde_json::json!({
            "title": title,
            "head": head,
            "base": base,
            "body": body,
            "draft": draft,
            "maintainer_can_modify": maintainer_can_modify,
        });
        let path = format!("/repos/{}/{}/pulls", seg(owner), seg(repo));
        let v = self.request_json("POST", &path, Some(&payload), false)?;
        Ok(parse_pr(&v))
    }
}

fn parse_repo(v: &serde_json::Value) -> RepoInfo {
    RepoInfo {
        owner: str_field(&v["owner"], "login"),
        name: str_field(v, "name"),
        default_branch: str_field(v, "default_branch"),
        fork: v.get("fork").and_then(|f| f.as_bool()).unwrap_or(false),
    }
}

fn parse_pr(v: &serde_json::Value) -> PrInfo {
    PrInfo {
        number: v.get("number").and_then(|n| n.as_u64()).unwrap_or(0),
        html_url: str_field(v, "html_url"),
        title: str_field(v, "title"),
    }
}

fn str_field(v: &serde_json::Value, field: &str) -> String {
    v.get(field)
        .and_then(|f| f.as_str())
        .unwrap_or_default()
        .to_string()
}

fn json_message(text: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text)
        && let Some(message) = v.get("message").and_then(|m| m.as_str())
    {
        return message.to_string();
    }
    text.chars().take(300).collect()
}

/// Percent-encode one path segment (owner/repo/sha/username).
fn seg(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Encode a branch/ref path segment-wise, keeping `/` separators.
fn branch_path(branch: &str) -> String {
    // Compare heads may be `user:branch`; encoding `:` is accepted
    // by the compare endpoint, slashes must survive.
    branch.split('/').map(seg).collect::<Vec<_>>().join("/")
}
