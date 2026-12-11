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
#[derive(Debug)]
pub enum GithubError {
    InvalidConfig(String),
    Io(String),
    Transport(String),
    Http {
        status: u16,
        message: String,
    },
    PermissionDenied(String),
    NotFound(String),
    RateLimited {
        retry_after_secs: u64,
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
            GithubError::Http { status, message } => {
                write!(f, "GitHub API error ({status}): {message}")
            }
            GithubError::PermissionDenied(msg) => write!(f, "Permission denied: {msg}"),
            GithubError::NotFound(msg) => write!(f, "Not found: {msg}"),
            GithubError::RateLimited {
                retry_after_secs,
                message,
            } => write!(
                f,
                "GitHub rate limit reached; retry in {retry_after_secs}s ({message})"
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
