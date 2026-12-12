//! GitHub synchronization (feature `github`, off by default).
//!
//! Manual, API-only sync of a local project folder with a GitHub
//! repository: no clone, no git subprocess, no background polling.
//! Approval metadata stays local unless the upstream repository
//! opts in through its policy file (see [`policy`]). Layout:
//! [`config`] local connection config, [`discover`] remote layout
//! detection, [`auth`] credential storage, [`client`] transport,
//! [`manifest`]/[`plan`]/[`merge`] pure sync planning, [`sync`]
//! orchestration, [`state`] local bookkeeping.

pub mod auth;
pub mod client;
pub mod config;
pub mod discover;
pub mod manifest;
pub mod merge;
pub mod plan;
pub mod policy;
pub mod state;
pub mod sync;

use std::fmt;

/// Errors surfaced by GitHub sync. Messages are user-facing and must
/// never contain credentials (the HTTP layer redacts the token).
/// API errors carry the failing endpoint (`METHOD /path`), the HTTP
/// status, and the permission the endpoint needs, so a failure like
/// GitHub's "Resource not accessible by personal access token" is
/// actionable without exposing the token itself.
#[derive(Debug)]
pub enum GithubError {
    InvalidConfig(String),
    Io(String),
    Transport(String),
    Http {
        status: u16,
        endpoint: String,
        required: String,
        message: String,
    },
    PermissionDenied {
        status: u16,
        endpoint: String,
        required: String,
        message: String,
    },
    NotFound {
        endpoint: String,
        required: String,
        message: String,
    },
    RateLimited {
        retry_after_secs: u64,
        endpoint: String,
        required: String,
        message: String,
    },
    HeadMoved(String),
    Conflict(String),
    Integrity(String),
    Unsupported(String),
}

impl fmt::Display for GithubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GithubError::InvalidConfig(msg) => write!(f, "Invalid GitHub configuration: {msg}"),
            GithubError::Io(msg) => write!(f, "GitHub sync file error: {msg}"),
            GithubError::Transport(msg) => write!(f, "GitHub connection failed: {msg}"),
            GithubError::Http {
                status,
                endpoint,
                required,
                message,
            } => write!(
                f,
                "GitHub API error ({status}) on {endpoint}: {message} (requires: {required})"
            ),
            GithubError::PermissionDenied {
                status,
                endpoint,
                required,
                message,
            } => write!(
                f,
                "Permission denied ({status}) on {endpoint}: {message} (requires: {required})"
            ),
            GithubError::NotFound {
                endpoint,
                required,
                message,
            } => write!(
                f,
                "Not found (404) on {endpoint}: {message} (requires: {required})"
            ),
            GithubError::RateLimited {
                retry_after_secs,
                endpoint,
                required,
                message,
            } => write!(
                f,
                "GitHub rate limit reached on {endpoint}; retry in {retry_after_secs}s (requires: {required}; {message})"
            ),
            GithubError::HeadMoved(msg) => write!(f, "Branch moved on GitHub: {msg}"),
            GithubError::Conflict(msg) => write!(f, "Sync conflict: {msg}"),
            GithubError::Integrity(msg) => write!(f, "Integrity check failed: {msg}"),
            GithubError::Unsupported(msg) => write!(f, "Unsupported: {msg}"),
        }
    }
}

impl std::error::Error for GithubError {}

impl From<crate::project::ProjectError> for GithubError {
    fn from(err: crate::project::ProjectError) -> Self {
        match err {
            crate::project::ProjectError::Conflict(path) => GithubError::Conflict(format!(
                "{} changed on disk; reload the project first",
                path.display()
            )),
            crate::project::ProjectError::Io { path, message } => {
                GithubError::Io(format!("{}: {message}", path.display()))
            }
            other => GithubError::Io(other.to_string()),
        }
    }
}

pub type GithubResult<T> = Result<T, GithubError>;

pub(crate) fn invalid(message: impl Into<String>) -> GithubError {
    GithubError::InvalidConfig(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_errors_show_endpoint_status_and_required_permission() {
        let err = GithubError::PermissionDenied {
            status: 403,
            endpoint: "GET /repos/acme/app/git/refs/heads/main".into(),
            required: "Contents: Read and write".into(),
            message: "Resource not accessible by personal access token".into(),
        };
        let text = err.to_string();
        assert!(text.contains("403"), "{text}");
        assert!(
            text.contains("GET /repos/acme/app/git/refs/heads/main"),
            "{text}"
        );
        assert!(text.contains("Contents: Read and write"), "{text}");
        assert!(text.contains("Resource not accessible"), "{text}");

        let http = GithubError::Http {
            status: 422,
            endpoint: "POST /repos/acme/app/pulls".into(),
            required: "Pull requests: Read and write".into(),
            message: "Validation Failed".into(),
        }
        .to_string();
        assert!(http.contains("422") && http.contains("/pulls"), "{http}");
    }
}
