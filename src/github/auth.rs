//! Credential storage for GitHub tokens.
//!
//! Precedence: `FLUENT_EDITOR_GITHUB_TOKEN` environment variable
//! (process lifetime only) → session-only paste held by the UI →
//! OS keychain. Tokens are never written to project files.

use std::sync::Mutex;

use super::{GithubError, GithubResult};

pub const TOKEN_ENV_VAR: &str = "FLUENT_EDITOR_GITHUB_TOKEN";
const KEYRING_SERVICE: &str = "fluent-editor";
const KEYRING_ACCOUNT: &str = "github";

/// Minimal credential backend, so engine/UI code never depends on
/// a particular OS store (and tests use the in-memory fake).
pub trait CredentialStore: Send + Sync {
    fn get(&self) -> Option<String>;
    fn set(&self, token: &str) -> GithubResult<()>;
    fn delete(&self) -> GithubResult<()>;
}

#[derive(Default)]
pub struct MemoryStore {
    value: Mutex<Option<String>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialStore for MemoryStore {
    fn get(&self) -> Option<String> {
        self.value.lock().ok().and_then(|v| v.clone())
    }
    fn set(&self, token: &str) -> GithubResult<()> {
        match self.value.lock() {
            Ok(mut v) => {
                *v = Some(token.to_string());
                Ok(())
            }
            Err(_) => Err(GithubError::Io(
                "credential store lock poisoned; token was not stored".to_string(),
            )),
        }
    }
    fn delete(&self) -> GithubResult<()> {
        if let Ok(mut v) = self.value.lock() {
            *v = None;
        }
        Ok(())
    }
}

/// OS keychain via the `keyring` crate (macOS Keychain, Windows
/// Credential Manager, Linux Secret Service). Failures surface as
/// sync errors at connect time, never as silent no-ops.
#[derive(Default)]
pub struct KeyringStore;

impl KeyringStore {
    pub fn new() -> Self {
        Self
    }

    fn entry() -> GithubResult<keyring::Entry> {
        keyring::Entry::new(KEYRING_SERVICE, KEYRING_ACCOUNT)
            .map_err(|e| GithubError::Io(format!("OS credential store unavailable: {e}")))
    }
}

impl CredentialStore for KeyringStore {
    fn get(&self) -> Option<String> {
        Self::entry().ok()?.get_password().ok()
    }
    fn set(&self, token: &str) -> GithubResult<()> {
        let entry = Self::entry()?;
        entry
            .set_password(token)
            .map_err(|e| GithubError::Io(format!("could not store token in OS keychain: {e}")))?;
        // Verify the store actually retained the value (a no-op or
        // per-instance backend would otherwise look like success
        // here and surface later as "no token available").
        match entry.get_password() {
            Ok(got) if got == token => Ok(()),
            Ok(_) => Err(GithubError::Io(
                "OS keychain stored a different value than the token".into(),
            )),
            Err(e) => Err(GithubError::Io(format!(
                "token could not be verified in OS keychain: {e}"
            ))),
        }
    }
    fn delete(&self) -> GithubResult<()> {
        match Self::entry()?.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(GithubError::Io(format!(
                "could not delete token from OS keychain: {e}"
            ))),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialSource {
    Environment,
    Keyring,
    Session,
    None,
}

pub fn env_token() -> Option<String> {
    std::env::var(TOKEN_ENV_VAR).ok().and_then(|v| {
        let v = v.trim().to_string();
        if v.is_empty() { None } else { Some(v) }
    })
}

/// Resolve the effective token and where it came from. Precedence:
/// environment (operator-controlled, wins for automation) → the
/// session/explicitly-entered token (what the user just pasted must be
/// the token actually used, even when an older keychain token exists)
/// → the OS keychain.
pub fn resolve_token(
    store: &dyn CredentialStore,
    session: Option<&str>,
) -> (Option<String>, CredentialSource) {
    if let Some(token) = env_token() {
        return (Some(token), CredentialSource::Environment);
    }
    if let Some(token) = session
        && !token.trim().is_empty()
    {
        return (Some(token.to_string()), CredentialSource::Session);
    }
    match store.get() {
        Some(token) if !token.trim().is_empty() => (Some(token), CredentialSource::Keyring),
        _ => (None, CredentialSource::None),
    }
}

/// Display hint only (`…last4`); never the token itself.
pub fn token_hint(token: &str) -> String {
    let tail: String = token
        .chars()
        .rev()
        .take(4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if tail.is_empty() {
        String::new()
    } else {
        format!("…{tail}")
    }
}

/// Scrub a token out of any text about to be displayed or logged.
pub fn redact(text: &str, token: &str) -> String {
    if token.is_empty() {
        text.to_string()
    } else {
        text.replace(token, "[redacted]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_roundtrips_and_deletes() {
        let store = MemoryStore::new();
        assert_eq!(store.get(), None);
        store.set("tok123").unwrap();
        assert_eq!(store.get().as_deref(), Some("tok123"));
        store.delete().unwrap();
        assert_eq!(store.get(), None);
    }

    #[test]
    fn session_token_used_when_store_and_env_absent() {
        // Env var is process-global; only assert the fallback when unset.
        if std::env::var_os(TOKEN_ENV_VAR).is_none() {
            let store = MemoryStore::new();
            let (token, source) = resolve_token(&store, Some("session-tok"));
            assert_eq!(token.as_deref(), Some("session-tok"));
            assert_eq!(source, CredentialSource::Session);
            let (token, source) = resolve_token(&store, None);
            assert_eq!(token, None);
            assert_eq!(source, CredentialSource::None);
        }
    }

    #[test]
    fn session_token_beats_stored_token() {
        if std::env::var_os(TOKEN_ENV_VAR).is_none() {
            let store = MemoryStore::new();
            store.set("stored-tok").unwrap();
            let (token, source) = resolve_token(&store, Some(" pasted-tok "));
            assert_eq!(source, CredentialSource::Session);
            assert_eq!(token.as_deref(), Some(" pasted-tok "));
            // No session token: the stored one is used.
            let (token, source) = resolve_token(&store, None);
            assert_eq!(source, CredentialSource::Keyring);
            assert_eq!(token.as_deref(), Some("stored-tok"));
        }
    }

    #[test]
    fn default_entry_is_not_the_mock_store() {
        // Regression: keyring v3 without a platform feature
        // (apple-native/windows-native/sync-secret-service)
        // silently uses an in-memory mock whose entries are
        // invisible to later Entry instances — tokens "saved" there
        // vanish, and sync reports no token available.
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            let entry = KeyringStore::entry().expect("entry constructs");
            let debug = format!("{entry:?}");
            assert!(
                !debug.contains("MockCredential"),
                "keyring platform backend feature is missing: {debug}"
            );
        }
    }

    #[test]
    fn redaction_removes_token_everywhere() {
        assert_eq!(
            redact("bad token tok123 at tok123", "tok123"),
            "bad token [redacted] at [redacted]"
        );
        assert_eq!(redact("unchanged", ""), "unchanged");
        assert_eq!(token_hint("github_pat_abcdef"), "…cdef");
    }
}
