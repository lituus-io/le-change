// Copyright (c) 2024-2026 Lituus-io. All rights reserved.
//! HTTP client for GitHub API

pub mod client;
pub mod workflows;

pub use client::GitHubApiClient;
pub use workflows::WorkflowApiClient;

use crate::error::{Error, Result};
use crate::types::InputConfig;
use reqwest::header::HeaderValue;
use std::time::Duration;

/// Default GitHub REST API endpoint
pub(crate) const DEFAULT_API_URL: &str = "https://api.github.com";

/// Total per-request timeout (connect + response body)
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// TCP/TLS connect timeout
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Credential state for an API client.
///
/// The token is converted once into a header value flagged as sensitive, so
/// it is never rendered by `Debug` output of requests or headers and is not
/// re-formatted on every request.
pub(crate) enum Auth {
    /// No token configured: requests are sent unauthenticated
    None,
    /// `Authorization: Bearer <token>` (sensitive)
    Bearer(HeaderValue),
    /// A token was supplied but must not be sent; requests fail closed
    Rejected(&'static str),
}

impl Auth {
    /// Build the credential state for `base_url`.
    ///
    /// A token is only ever attached to HTTPS endpoints (plain HTTP is
    /// tolerated for loopback hosts, e.g. local test servers), so it cannot
    /// leak in cleartext through a mis-set `GITHUB_API_URL`.
    pub(crate) fn new(base_url: &str, token: Option<&str>) -> Self {
        let token = match token.map(str::trim) {
            Some(t) if !t.is_empty() => t,
            _ => return Auth::None,
        };

        if !is_secure_endpoint(base_url) {
            return Auth::Rejected(
                "Refusing to send the GitHub token to a non-HTTPS API URL. \
                 Use an https:// GITHUB_API_URL.",
            );
        }

        match HeaderValue::from_str(&format!("Bearer {token}")) {
            Ok(mut value) => {
                value.set_sensitive(true);
                Auth::Bearer(value)
            }
            Err(_) => Auth::Rejected(
                "GitHub token contains characters that are not valid in an HTTP header",
            ),
        }
    }

    /// Whether a token was supplied (even if it was rejected)
    pub(crate) fn has_token(&self) -> bool {
        !matches!(self, Auth::None)
    }

    /// Attach credentials to a request, failing closed on a rejected token
    pub(crate) fn apply(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder> {
        match self {
            Auth::None => Ok(request),
            Auth::Bearer(value) => Ok(request.header(reqwest::header::AUTHORIZATION, value)),
            Auth::Rejected(reason) => Err(Error::Config((*reason).to_string())),
        }
    }
}

/// True when credentials may be sent to `base_url`: HTTPS, or HTTP to loopback
fn is_secure_endpoint(base_url: &str) -> bool {
    let lower = base_url.trim().to_ascii_lowercase();
    if lower.starts_with("https://") {
        return true;
    }
    let Some(rest) = lower.strip_prefix("http://") else {
        return false;
    };
    // Authority ends at the first '/', '?' or '#'. Userinfo is not accepted.
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// Build the shared, hardened HTTP client (bounded timeouts, versioned UA)
pub(crate) fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("lechange/", env!("CARGO_PKG_VERSION")))
        .timeout(REQUEST_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Normalize an API base URL (no trailing slash)
pub(crate) fn normalize_base_url(base_url: String) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.len() == base_url.len() {
        base_url
    } else {
        trimmed.to_string()
    }
}

/// Resolve API endpoint and token: explicit config first, then environment.
///
/// Empty values are treated as unset (GitHub Actions passes empty strings
/// for omitted inputs).
pub(crate) fn resolve_endpoint(config: Option<&InputConfig<'_>>) -> (String, Option<String>) {
    fn non_empty(s: String) -> Option<String> {
        if s.trim().is_empty() {
            None
        } else {
            Some(s)
        }
    }

    let base_url = config
        .and_then(|c| c.api_url.as_deref())
        .map(str::to_string)
        .and_then(non_empty)
        .or_else(|| std::env::var("GITHUB_API_URL").ok().and_then(non_empty))
        .unwrap_or_else(|| DEFAULT_API_URL.to_string());

    let token = config
        .and_then(|c| c.token.as_deref())
        .map(str::to_string)
        .and_then(non_empty)
        .or_else(|| std::env::var("GITHUB_TOKEN").ok().and_then(non_empty));

    (base_url, token)
}

/// Validate a repository owner or name before it is placed in a URL path
pub(crate) fn validate_repo_segment(segment: &str) -> Result<()> {
    let ok = !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(Error::Config(format!(
            "Invalid repository owner/name for GitHub API request: {segment:?}"
        )))
    }
}

/// Validate a commit SHA / ref before it is placed in a URL path.
///
/// Rejects anything that could change the request target (query or fragment
/// delimiters, path traversal, whitespace and control characters).
pub(crate) fn validate_ref(reference: &str) -> Result<()> {
    let ok = !reference.is_empty()
        && !reference.contains("..")
        && !reference
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '\\' | '%'));
    if ok {
        Ok(())
    } else {
        Err(Error::Config(format!(
            "Invalid git reference for GitHub API request: {reference:?}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_secure_endpoint_detection() {
        assert!(is_secure_endpoint("https://api.github.com"));
        assert!(is_secure_endpoint("HTTPS://ghes.example.com/api/v3"));
        assert!(is_secure_endpoint("http://localhost:8080"));
        assert!(is_secure_endpoint("http://127.0.0.1:1234/api"));
        assert!(is_secure_endpoint("http://[::1]:9000"));

        assert!(!is_secure_endpoint("http://api.github.com"));
        assert!(!is_secure_endpoint("http://localhost.evil.example"));
        assert!(!is_secure_endpoint("http://localhost@evil.example"));
        assert!(!is_secure_endpoint("http://127.0.0.1.evil.example/"));
        assert!(!is_secure_endpoint("ftp://localhost"));
        assert!(!is_secure_endpoint(""));
    }

    #[test]
    fn test_auth_none_for_missing_or_blank_token() {
        assert!(!Auth::new(DEFAULT_API_URL, None).has_token());
        assert!(!Auth::new(DEFAULT_API_URL, Some("")).has_token());
        assert!(!Auth::new(DEFAULT_API_URL, Some("  \n")).has_token());
    }

    #[test]
    fn test_auth_bearer_is_sensitive_and_trimmed() {
        match Auth::new(DEFAULT_API_URL, Some("ghp_SuperSecretToken12345\n")) {
            Auth::Bearer(value) => {
                assert!(value.is_sensitive());
                assert_eq!(
                    value.to_str().ok(),
                    Some("Bearer ghp_SuperSecretToken12345")
                );
                assert!(!format!("{value:?}").contains("ghp_SuperSecretToken12345"));
            }
            _ => panic!("expected bearer auth"),
        }
    }

    #[test]
    fn test_auth_rejects_token_over_plain_http() {
        let auth = Auth::new("http://ghes.example.com/api/v3", Some("ghp_secret"));
        assert!(matches!(auth, Auth::Rejected(_)));

        let request = build_http_client().get("http://ghes.example.com/api/v3/x");
        let err = auth.apply(request).err().map(|e| e.to_string());
        let msg = err.unwrap_or_default();
        assert!(msg.contains("non-HTTPS"), "unexpected error: {msg}");
        assert!(!msg.contains("ghp_secret"));
    }

    #[test]
    fn test_auth_rejects_token_with_header_injection() {
        let auth = Auth::new(DEFAULT_API_URL, Some("abc\r\nX-Evil: 1"));
        assert!(matches!(auth, Auth::Rejected(_)));
    }

    #[test]
    fn test_normalize_base_url() {
        assert_eq!(
            normalize_base_url("https://api.github.com/".to_string()),
            "https://api.github.com"
        );
        assert_eq!(
            normalize_base_url("https://api.github.com".to_string()),
            "https://api.github.com"
        );
    }

    #[test]
    fn test_resolve_endpoint_prefers_config() {
        let config = InputConfig {
            api_url: Some(std::borrow::Cow::Borrowed(
                "https://ghes.example.com/api/v3",
            )),
            token: Some(std::borrow::Cow::Borrowed("from-config")),
            ..Default::default()
        };
        let (url, token) = resolve_endpoint(Some(&config));
        assert_eq!(url, "https://ghes.example.com/api/v3");
        assert_eq!(token.as_deref(), Some("from-config"));
    }

    #[test]
    fn test_validate_repo_segment() {
        assert!(validate_repo_segment("lituus-io").is_ok());
        assert!(validate_repo_segment("le-change.rs_2").is_ok());
        for bad in ["", ".", "..", "a/b", "a?b", "a#b", "a b", "a%2e"] {
            assert!(validate_repo_segment(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn test_validate_ref() {
        assert!(validate_ref("0123456789abcdef0123456789abcdef01234567").is_ok());
        assert!(validate_ref("feature/my-branch").is_ok());
        assert!(validate_ref("HEAD~1").is_ok());
        for bad in ["", "a..b", "a?x=1", "a#frag", "a b", "a\nb", "a%2f", "a\\b"] {
            assert!(validate_ref(bad).is_err(), "accepted {bad:?}");
        }
    }
}
