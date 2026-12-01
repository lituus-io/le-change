// Copyright (c) 2024-2026 Lituus-io. All rights reserved.
//! GitHub Actions Workflow API client

use crate::error::{Error, Result};
use crate::http::{
    build_http_client, normalize_base_url, resolve_endpoint, validate_ref, validate_repo_segment,
    Auth,
};
use crate::interner::StringInterner;
use crate::types::{
    InputConfig, InternedString, WorkflowConclusion, WorkflowJob, WorkflowRun, WorkflowStatus,
};
use serde::Deserialize;

/// GitHub API response for workflow runs list
#[derive(Debug, Deserialize)]
struct WorkflowRunsResponse {
    workflow_runs: Vec<GitHubWorkflowRun>,
}

/// GitHub API workflow run object
#[derive(Debug, Deserialize)]
struct GitHubWorkflowRun {
    id: u64,
    name: String,
    status: String,
    conclusion: Option<String>,
    head_branch: String,
    head_sha: String,
    created_at: String,
}

/// GitHub API response for workflow jobs list
#[derive(Debug, Deserialize)]
struct WorkflowJobsResponse {
    jobs: Vec<GitHubWorkflowJob>,
}

/// GitHub API job object
#[derive(Debug, Deserialize)]
struct GitHubWorkflowJob {
    id: u64,
    name: String,
    status: String,
    conclusion: Option<String>,
    started_at: Option<String>,
    completed_at: Option<String>,
}

/// GitHub API response for commit details
#[derive(Debug, Deserialize)]
struct GitHubCommit {
    files: Option<Vec<GitHubCommitFile>>,
}

#[derive(Debug, Deserialize)]
struct GitHubCommitFile {
    filename: String,
}

/// Parse workflow status string to enum
fn parse_status(s: &str) -> WorkflowStatus {
    match s {
        "queued" => WorkflowStatus::Queued,
        "in_progress" => WorkflowStatus::InProgress,
        _ => WorkflowStatus::Completed,
    }
}

/// Parse workflow conclusion string to enum
fn parse_conclusion(s: &str) -> WorkflowConclusion {
    match s {
        "success" => WorkflowConclusion::Success,
        "failure" => WorkflowConclusion::Failure,
        "cancelled" => WorkflowConclusion::Cancelled,
        "skipped" => WorkflowConclusion::Skipped,
        "timed_out" => WorkflowConclusion::TimedOut,
        _ => WorkflowConclusion::Neutral,
    }
}

/// GitHub Actions workflow API client
pub struct WorkflowApiClient {
    client: reqwest::Client,
    base_url: String,
    auth: Auth,
}

impl std::fmt::Debug for WorkflowApiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkflowApiClient")
            .field("base_url", &self.base_url)
            .field("token", &self.auth.has_token().then_some("<redacted>"))
            .finish_non_exhaustive()
    }
}

impl WorkflowApiClient {
    /// Create new workflow API client
    pub fn new(base_url: String, token: Option<String>) -> Self {
        let base_url = normalize_base_url(base_url);
        let auth = Auth::new(&base_url, token.as_deref());

        Self {
            client: build_http_client(),
            base_url,
            auth,
        }
    }

    /// Create from environment variables (`GITHUB_API_URL`, `GITHUB_TOKEN`)
    pub fn from_env() -> Result<Self> {
        let (base_url, token) = resolve_endpoint(None);
        Ok(Self::new(base_url, token))
    }

    /// Create from explicit configuration, falling back to the environment
    /// for any value the configuration leaves unset
    pub fn from_config(config: &InputConfig<'_>) -> Result<Self> {
        let (base_url, token) = resolve_endpoint(Some(config));
        Ok(Self::new(base_url, token))
    }

    /// Build `{base}/repos/{owner}/{repo}` after validating the path segments
    fn repo_url(&self, owner: &str, repo: &str) -> Result<String> {
        validate_repo_segment(owner)?;
        validate_repo_segment(repo)?;
        Ok(format!("{}/repos/{}/{}", self.base_url, owner, repo))
    }

    /// List workflow runs for a branch with filtering
    ///
    /// Endpoint: GET /repos/{owner}/{repo}/actions/runs
    /// Query params: branch, status, per_page, page
    #[allow(clippy::too_many_arguments)]
    pub async fn list_workflow_runs(
        &self,
        owner: &str,
        repo: &str,
        branch: &str,
        status: Option<&str>,
        per_page: u32,
        page: u32,
        interner: &StringInterner,
    ) -> Result<Vec<WorkflowRun>> {
        let url = format!("{}/actions/runs", self.repo_url(owner, repo)?);

        let mut request = self.client.get(&url).query(&[
            ("per_page", per_page.to_string().as_str()),
            ("page", page.to_string().as_str()),
        ]);

        // Add branch filter if not empty (empty = all branches)
        if !branch.is_empty() {
            request = request.query(&[("branch", branch)]);
        }

        if let Some(status_filter) = status {
            request = request.query(&[("status", status_filter)]);
        }

        let request = self.auth.apply(request)?;

        let response = request
            .send()
            .await
            .map_err(|e| Error::Workflow(format!("Failed to fetch workflow runs: {}", e)))?;

        // Check for rate limiting
        if response.status() == reqwest::StatusCode::FORBIDDEN {
            let remaining = response
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("0");

            return Err(Error::RateLimitExceeded(format!(
                "GitHub API rate limit exceeded. Remaining: {}. Consider using GITHUB_TOKEN.",
                remaining
            )));
        }

        if !response.status().is_success() {
            return Err(Error::Workflow(format!(
                "GitHub API returned error: {}",
                response.status()
            )));
        }

        let runs_response: WorkflowRunsResponse = response.json().await.map_err(|e| {
            Error::Workflow(format!("Failed to parse workflow runs response: {}", e))
        })?;

        // Convert to our types
        Ok(runs_response
            .workflow_runs
            .into_iter()
            .map(|run| self.convert_workflow_run(run, interner))
            .collect())
    }

    /// Get files changed in a specific commit
    ///
    /// Endpoint: GET /repos/{owner}/{repo}/commits/{sha}
    /// Handles pagination for commits with >300 files
    pub async fn get_commit_files(
        &self,
        owner: &str,
        repo: &str,
        sha: &str,
        interner: &StringInterner,
    ) -> Result<Vec<InternedString>> {
        validate_ref(sha)?;
        let url = format!("{}/commits/{}", self.repo_url(owner, repo)?, sha);

        let mut all_files = Vec::new();
        let mut page = 1;

        loop {
            let request = self.auth.apply(
                self.client
                    .get(&url)
                    .query(&[("per_page", "100"), ("page", &page.to_string())]),
            )?;

            let response = request
                .send()
                .await
                .map_err(|e| Error::Workflow(format!("Failed to fetch commit: {}", e)))?;

            if !response.status().is_success() {
                return Err(Error::Workflow(format!(
                    "GitHub API returned error for commit: {}",
                    response.status()
                )));
            }

            // Check for pagination via Link header
            let has_next = response
                .headers()
                .get("Link")
                .and_then(|v| v.to_str().ok())
                .map(|link| link.contains("rel=\"next\""))
                .unwrap_or(false);

            let commit: GitHubCommit = response
                .json()
                .await
                .map_err(|e| Error::Workflow(format!("Failed to parse commit response: {}", e)))?;

            // Extract file paths
            if let Some(files) = commit.files {
                all_files.extend(files.into_iter().map(|f| interner.intern(&f.filename)));
            }

            if !has_next {
                break;
            }

            page += 1;

            // Safety limit
            if page > 100 {
                return Err(Error::Workflow(
                    "Commit has too many files (>10000)".to_string(),
                ));
            }
        }

        Ok(all_files)
    }

    /// Get a specific workflow run
    ///
    /// Endpoint: GET /repos/{owner}/{repo}/actions/runs/{run_id}
    pub async fn get_workflow_run(
        &self,
        owner: &str,
        repo: &str,
        run_id: u64,
        interner: &StringInterner,
    ) -> Result<WorkflowRun> {
        let url = format!("{}/actions/runs/{}", self.repo_url(owner, repo)?, run_id);

        let request = self.auth.apply(self.client.get(&url))?;

        let response = request
            .send()
            .await
            .map_err(|e| Error::Workflow(format!("Failed to fetch workflow run: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Workflow(format!(
                "GitHub API error checking workflow: {}",
                response.status()
            )));
        }

        let run: GitHubWorkflowRun = response
            .json()
            .await
            .map_err(|e| Error::Workflow(format!("Failed to parse workflow run: {}", e)))?;

        Ok(self.convert_workflow_run(run, interner))
    }

    /// Wait for a specific workflow to complete with exponential backoff
    ///
    /// Returns when workflow completes or timeout is reached
    pub async fn wait_for_workflow(
        &self,
        owner: &str,
        repo: &str,
        run_id: u64,
        max_wait_seconds: u32,
        interner: &StringInterner,
    ) -> Result<WorkflowRun> {
        let start = std::time::Instant::now();
        let mut backoff_ms = 1000u64; // Start at 1 second
        const MAX_BACKOFF_MS: u64 = 30000; // Cap at 30 seconds

        loop {
            // Check timeout
            if start.elapsed().as_secs() >= max_wait_seconds as u64 {
                return Err(Error::WorkflowTimeout(format!(
                    "Workflow {} did not complete within {} seconds. Consider increasing workflow_max_wait_seconds.",
                    run_id, max_wait_seconds
                )));
            }

            // Fetch current workflow status
            let workflow_run = self.get_workflow_run(owner, repo, run_id, interner).await?;

            // Check if completed
            if workflow_run.status == WorkflowStatus::Completed {
                return Ok(workflow_run);
            }

            // Exponential backoff
            tokio::time::sleep(tokio::time::Duration::from_millis(backoff_ms)).await;
            backoff_ms = (backoff_ms * 2).min(MAX_BACKOFF_MS);
        }
    }

    /// List jobs for a workflow run
    ///
    /// Endpoint: GET /repos/{owner}/{repo}/actions/runs/{run_id}/jobs
    pub async fn list_workflow_jobs(
        &self,
        owner: &str,
        repo: &str,
        run_id: u64,
        interner: &StringInterner,
    ) -> Result<Vec<WorkflowJob>> {
        let url = format!(
            "{}/actions/runs/{}/jobs",
            self.repo_url(owner, repo)?,
            run_id
        );

        let request = self
            .auth
            .apply(self.client.get(&url).query(&[("per_page", "100")]))?;

        let response = request
            .send()
            .await
            .map_err(|e| Error::Workflow(format!("Failed to fetch workflow jobs: {}", e)))?;

        if !response.status().is_success() {
            return Err(Error::Workflow(format!(
                "GitHub API error fetching jobs: {}",
                response.status()
            )));
        }

        let jobs_response: WorkflowJobsResponse = response.json().await.map_err(|e| {
            Error::Workflow(format!("Failed to parse workflow jobs response: {}", e))
        })?;

        Ok(jobs_response
            .jobs
            .into_iter()
            .map(|job| self.convert_workflow_job(job, run_id, interner))
            .collect())
    }

    /// Convert GitHub API job to our type
    fn convert_workflow_job(
        &self,
        job: GitHubWorkflowJob,
        run_id: u64,
        interner: &StringInterner,
    ) -> WorkflowJob {
        let status = parse_status(&job.status);
        let conclusion = job.conclusion.as_ref().map(|c| parse_conclusion(c));

        let started_at = job
            .started_at
            .as_ref()
            .and_then(|s| parse_rfc3339_epoch(s))
            .unwrap_or(0);

        let completed_at = job
            .completed_at
            .as_ref()
            .and_then(|s| parse_rfc3339_epoch(s))
            .unwrap_or(0);

        WorkflowJob {
            id: job.id,
            name: interner.intern(&job.name),
            status,
            conclusion,
            run_id,
            started_at,
            completed_at,
        }
    }

    /// Convert GitHub API workflow run to our type
    fn convert_workflow_run(
        &self,
        run: GitHubWorkflowRun,
        interner: &StringInterner,
    ) -> WorkflowRun {
        let status = parse_status(&run.status);
        let conclusion = run.conclusion.as_ref().map(|c| parse_conclusion(c));

        // Parse ISO 8601 timestamp to Unix epoch
        let created_at = parse_rfc3339_epoch(&run.created_at).unwrap_or(0);

        WorkflowRun {
            id: run.id,
            name: interner.intern(&run.name),
            status,
            conclusion,
            branch: interner.intern(&run.head_branch),
            head_sha: interner.intern(&run.head_sha),
            created_at,
        }
    }
}

/// Parse an RFC 3339 timestamp (as emitted by the GitHub API) to Unix epoch seconds
fn parse_rfc3339_epoch(s: &str) -> Option<i64> {
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|dt| dt.unix_timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_workflow_api_client_creation() {
        let client = WorkflowApiClient::new("https://api.github.com".to_string(), None);
        assert_eq!(client.base_url, "https://api.github.com");
        assert!(!client.auth.has_token());
    }

    #[test]
    fn test_workflow_api_client_with_token() {
        let client = WorkflowApiClient::new(
            "https://api.github.com".to_string(),
            Some("test_token".to_string()),
        );
        assert!(matches!(client.auth, Auth::Bearer(_)));
    }

    #[test]
    fn test_workflow_status_conversion() {
        let interner = StringInterner::new();
        let client = WorkflowApiClient::new("https://api.github.com".to_string(), None);

        let run = GitHubWorkflowRun {
            id: 123,
            name: "CI".to_string(),
            status: "queued".to_string(),
            conclusion: None,
            head_branch: "main".to_string(),
            head_sha: "abc123".to_string(),
            created_at: "2024-01-01T00:00:00Z".to_string(),
        };

        let converted = client.convert_workflow_run(run, &interner);
        assert_eq!(converted.status, WorkflowStatus::Queued);
        assert_eq!(converted.conclusion, None);
    }

    #[test]
    fn test_workflow_conclusion_conversion() {
        let interner = StringInterner::new();
        let client = WorkflowApiClient::new("https://api.github.com".to_string(), None);

        let run = GitHubWorkflowRun {
            id: 456,
            name: "Test".to_string(),
            status: "completed".to_string(),
            conclusion: Some("failure".to_string()),
            head_branch: "feature".to_string(),
            head_sha: "def456".to_string(),
            created_at: "2024-01-01T12:00:00Z".to_string(),
        };

        let converted = client.convert_workflow_run(run, &interner);
        assert_eq!(converted.status, WorkflowStatus::Completed);
        assert_eq!(converted.conclusion, Some(WorkflowConclusion::Failure));
    }

    #[test]
    fn test_convert_workflow_job_success() {
        let interner = StringInterner::new();
        let client = WorkflowApiClient::new("https://api.github.com".to_string(), None);

        let job = GitHubWorkflowJob {
            id: 100,
            name: "build".to_string(),
            status: "completed".to_string(),
            conclusion: Some("success".to_string()),
            started_at: Some("2024-01-01T10:00:00Z".to_string()),
            completed_at: Some("2024-01-01T10:05:00Z".to_string()),
        };

        let converted = client.convert_workflow_job(job, 1, &interner);
        assert_eq!(converted.id, 100);
        assert_eq!(converted.status, WorkflowStatus::Completed);
        assert_eq!(converted.conclusion, Some(WorkflowConclusion::Success));
        assert_eq!(converted.run_id, 1);
        assert!(converted.started_at > 0);
        assert!(converted.completed_at > 0);
        assert!(converted.completed_at > converted.started_at);
        assert_eq!(interner.resolve(converted.name), Some("build"));
    }

    #[test]
    fn test_convert_workflow_job_failure() {
        let interner = StringInterner::new();
        let client = WorkflowApiClient::new("https://api.github.com".to_string(), None);

        let job = GitHubWorkflowJob {
            id: 200,
            name: "test".to_string(),
            status: "completed".to_string(),
            conclusion: Some("failure".to_string()),
            started_at: Some("2024-01-01T10:00:00Z".to_string()),
            completed_at: Some("2024-01-01T10:03:00Z".to_string()),
        };

        let converted = client.convert_workflow_job(job, 2, &interner);
        assert_eq!(converted.conclusion, Some(WorkflowConclusion::Failure));
    }

    #[test]
    fn test_parse_status_all_variants() {
        assert_eq!(parse_status("queued"), WorkflowStatus::Queued);
        assert_eq!(parse_status("in_progress"), WorkflowStatus::InProgress);
        assert_eq!(parse_status("completed"), WorkflowStatus::Completed);
        // Unknown strings default to Completed
        assert_eq!(parse_status("waiting"), WorkflowStatus::Completed);
        assert_eq!(parse_status(""), WorkflowStatus::Completed);
        assert_eq!(parse_status("QUEUED"), WorkflowStatus::Completed); // case-sensitive
    }

    #[test]
    fn test_parse_conclusion_all_variants() {
        assert_eq!(parse_conclusion("success"), WorkflowConclusion::Success);
        assert_eq!(parse_conclusion("failure"), WorkflowConclusion::Failure);
        assert_eq!(parse_conclusion("cancelled"), WorkflowConclusion::Cancelled);
        assert_eq!(parse_conclusion("skipped"), WorkflowConclusion::Skipped);
        assert_eq!(parse_conclusion("timed_out"), WorkflowConclusion::TimedOut);
        // Unknown strings default to Neutral
        assert_eq!(parse_conclusion("neutral"), WorkflowConclusion::Neutral);
        assert_eq!(
            parse_conclusion("action_required"),
            WorkflowConclusion::Neutral
        );
        assert_eq!(parse_conclusion(""), WorkflowConclusion::Neutral);
        assert_eq!(parse_conclusion("SUCCESS"), WorkflowConclusion::Neutral); // case-sensitive
    }

    #[test]
    fn test_convert_workflow_job_no_timestamps() {
        let interner = StringInterner::new();
        let client = WorkflowApiClient::new("https://api.github.com".to_string(), None);

        let job = GitHubWorkflowJob {
            id: 300,
            name: "pending".to_string(),
            status: "queued".to_string(),
            conclusion: None,
            started_at: None,
            completed_at: None,
        };

        let converted = client.convert_workflow_job(job, 3, &interner);
        assert_eq!(converted.started_at, 0);
        assert_eq!(converted.completed_at, 0);
        assert_eq!(converted.status, WorkflowStatus::Queued);
        assert_eq!(converted.conclusion, None);
    }

    #[test]
    fn test_workflow_client_debug_redacts_token() {
        let client = WorkflowApiClient::new(
            "https://api.github.com".to_string(),
            Some("ghp_WorkflowSecret99".to_string()),
        );
        let debug_output = format!("{:?}", client);
        assert!(
            !debug_output.contains("ghp_WorkflowSecret99"),
            "Debug output must not contain the actual token: {}",
            debug_output
        );
        assert!(
            debug_output.contains("<redacted>"),
            "Debug output should show <redacted>: {}",
            debug_output
        );
    }

    #[test]
    fn test_workflow_client_debug_no_token() {
        let client = WorkflowApiClient::new("https://api.github.com".to_string(), None);
        let debug_output = format!("{:?}", client);
        assert!(!debug_output.contains("<redacted>"));
        assert!(debug_output.contains("token: None"));
    }

    /// Serve exactly one HTTP response on loopback and return the raw request
    fn serve_once(body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).to_lowercase()
        });
        (format!("http://{addr}"), handle)
    }

    /// Regression: a token/API URL supplied through `InputConfig` must be
    /// the one used on the wire (it used to be ignored in favour of the env).
    #[tokio::test]
    async fn test_from_config_sends_configured_token_to_configured_url() {
        let (base_url, server) = serve_once(r#"{"workflow_runs":[]}"#);
        let config = InputConfig {
            api_url: Some(std::borrow::Cow::Owned(base_url)),
            token: Some(std::borrow::Cow::Borrowed("cfg_token_123")),
            ..Default::default()
        };
        let client = WorkflowApiClient::from_config(&config).unwrap();
        let interner = StringInterner::new();

        let runs = client
            .list_workflow_runs("owner", "repo", "main", None, 10, 1, &interner)
            .await
            .unwrap();
        assert!(runs.is_empty());

        let request = server.join().unwrap();
        assert!(request.starts_with("get /repos/owner/repo/actions/runs?"));
        assert!(request.contains("authorization: bearer cfg_token_123\r\n"));
        assert!(request.contains(concat!("user-agent: lechange/", env!("CARGO_PKG_VERSION"))));
    }

    /// Security regression: the token is never put on the wire for plain HTTP
    #[tokio::test]
    async fn test_token_never_sent_over_plain_http() {
        let client = WorkflowApiClient::new(
            "http://ghes.invalid/api/v3".to_string(),
            Some("ghp_MustNotLeak".to_string()),
        );
        let interner = StringInterner::new();
        let err = client
            .get_workflow_run("owner", "repo", 1, &interner)
            .await
            .unwrap_err();
        let msg = format!("{err} {err:?}");
        assert!(msg.contains("non-HTTPS"), "unexpected error: {msg}");
        assert!(!msg.contains("ghp_MustNotLeak"));
    }

    /// Security regression: hostile path segments cannot retarget a request
    #[tokio::test]
    async fn test_rejects_hostile_path_segments() {
        let client = WorkflowApiClient::new("https://api.github.com".to_string(), None);
        let interner = StringInterner::new();
        assert!(client
            .get_workflow_run("owner/../..", "repo", 1, &interner)
            .await
            .is_err());
        assert!(client
            .get_workflow_run("owner", "repo?x=1", 1, &interner)
            .await
            .is_err());
        assert!(client
            .get_commit_files("owner", "repo", "abc/../../user", &interner)
            .await
            .is_err());
    }
}
