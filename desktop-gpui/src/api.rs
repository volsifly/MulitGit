use anyhow::{Context, Result, anyhow};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;
use url::Url;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub watch_roots: Vec<String>,
    #[serde(default)]
    pub last_fetches: HashMap<String, String>,
    #[serde(default)]
    pub settings: AppSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_font_size")]
    pub font_size: i32,
    #[serde(default = "default_font_family")]
    pub font_family: String,
    #[serde(default = "default_word_wrap")]
    pub word_wrap: bool,
    #[serde(default)]
    pub commit_template: String,
    #[serde(default)]
    pub commit_guidelines: String,
}

fn default_font_size() -> i32 {
    13
}

fn default_font_family() -> String {
    "system".to_string()
}

fn default_word_wrap() -> bool {
    true
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
            font_size: 13,
            font_family: "system".to_string(),
            word_wrap: true,
            commit_template: "<type>(<scope>): <subject>\n\n<body>\n\n<footer>".to_string(),
            commit_guidelines: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    pub path: String,
    pub name: String,
    pub branch: String,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub files: Vec<ChangedFile>,
    #[serde(default)]
    pub upstream: String,
    #[serde(default)]
    pub ahead: i32,
    #[serde(default)]
    pub behind: i32,
    #[serde(default)]
    pub last_fetch: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub last_modified: i64,
    #[serde(default)]
    pub fetch_error: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    pub path: String,
    #[serde(default)]
    pub original_path: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub staged: bool,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ReposResponse {
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub repos: Vec<Repository>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct FileDetail {
    pub path: String,
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub diff: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommitResponse {
    #[serde(default)]
    pub hash: String,
    pub repo: Repository,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PushResponse {
    pub repo: Repository,
    #[serde(default)]
    pub published: bool,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ContentBody {
    content: String,
}

#[derive(Debug, Deserialize)]
struct MessageBody {
    message: String,
}

#[derive(Clone)]
pub struct ApiClient {
    base_url: String,
    http: Client,
}

impl ApiClient {
    pub fn new(base_url: impl Into<String>) -> Result<Self> {
        let http = Client::builder()
            .timeout(Duration::from_secs(95))
            .build()
            .context("初始化 HTTP 客户端失败")?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            http,
        })
    }

    pub fn terminal_ws_url(&self, repo_path: &str) -> Result<String> {
        let mut url = Url::parse(&format!("{}/api/terminal", self.base_url))?;
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme)
            .map_err(|_| anyhow!("无法转换为 WebSocket URL"))?;
        url.query_pairs_mut().append_pair("repo", repo_path);
        Ok(url.to_string())
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn parse_response<T: for<'de> Deserialize<'de>>(
        resp: reqwest::blocking::Response,
    ) -> Result<T> {
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            if let Ok(err) = serde_json::from_str::<ErrorBody>(&text)
                && let Some(msg) = err.error
            {
                return Err(anyhow!(msg));
            }
            return Err(anyhow!("请求失败 (HTTP {}): {}", status.as_u16(), text));
        }
        serde_json::from_str(&text).with_context(|| format!("解析 JSON 失败: {text}"))
    }

    pub fn list_repos(&self) -> Result<ReposResponse> {
        let resp = self.http.get(self.url("/api/repos")).send()?;
        Self::parse_response(resp)
    }

    pub fn add_root(&self, path: &str) -> Result<Config> {
        let resp = self
            .http
            .post(self.url("/api/roots"))
            .json(&serde_json::json!({ "path": path }))
            .send()?;
        Self::parse_response(resp)
    }

    pub fn remove_root(&self, index: usize) -> Result<Config> {
        let mut url = Url::parse(&self.url("/api/roots"))?;
        url.query_pairs_mut()
            .append_pair("index", &index.to_string());
        let resp = self.http.delete(url).send()?;
        Self::parse_response(resp)
    }

    pub fn get_repo(&self, repo_path: &str) -> Result<Repository> {
        let mut url = Url::parse(&self.url("/api/repo"))?;
        url.query_pairs_mut().append_pair("path", repo_path);
        let resp = self.http.get(url).send()?;
        Self::parse_response(resp)
    }

    pub fn get_file(&self, repo_path: &str, file_path: &str) -> Result<FileDetail> {
        let mut url = Url::parse(&self.url("/api/file"))?;
        url.query_pairs_mut()
            .append_pair("repo", repo_path)
            .append_pair("path", file_path);
        let resp = self.http.get(url).send()?;
        Self::parse_response(resp)
    }

    pub fn fetch_repo(&self, repo_path: &str) -> Result<Repository> {
        let resp = self
            .http
            .post(self.url("/api/fetch"))
            .json(&serde_json::json!({ "path": repo_path }))
            .send()?;
        Self::parse_response(resp)
    }

    pub fn pull_repo(&self, repo_path: &str) -> Result<Repository> {
        let resp = self
            .http
            .post(self.url("/api/pull"))
            .json(&serde_json::json!({ "path": repo_path }))
            .send()?;
        Self::parse_response(resp)
    }

    pub fn push_repo(&self, repo_path: &str) -> Result<PushResponse> {
        let resp = self
            .http
            .post(self.url("/api/push"))
            .json(&serde_json::json!({ "path": repo_path }))
            .send()?;
        Self::parse_response(resp)
    }

    pub fn commit(&self, repo_path: &str, files: &[String], message: &str) -> Result<CommitResponse> {
        let resp = self
            .http
            .post(self.url("/api/commit"))
            .json(&serde_json::json!({
                "path": repo_path,
                "files": files,
                "message": message,
            }))
            .send()?;
        Self::parse_response(resp)
    }

    pub fn discard(&self, repo_path: &str, file: &str) -> Result<Repository> {
        let resp = self
            .http
            .post(self.url("/api/discard"))
            .json(&serde_json::json!({
                "path": repo_path,
                "file": file,
            }))
            .send()?;
        Self::parse_response(resp)
    }

    pub fn get_settings(&self) -> Result<AppSettings> {
        let resp = self.http.get(self.url("/api/settings")).send()?;
        Self::parse_response(resp)
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<AppSettings> {
        let resp = self
            .http
            .put(self.url("/api/settings"))
            .json(settings)
            .send()?;
        Self::parse_response(resp)
    }

    pub fn test_ai(&self, api_key: &str) -> Result<String> {
        let resp = self
            .http
            .post(self.url("/api/ai/test"))
            .json(&serde_json::json!({ "apiKey": api_key }))
            .send()?;
        let body: MessageBody = Self::parse_response(resp)?;
        Ok(body.message)
    }

    pub fn ai_chat(
        &self,
        repo_path: &str,
        scope: &str,
        file_path: Option<&str>,
        messages: &[ChatMessage],
    ) -> Result<String> {
        let resp = self
            .http
            .post(self.url("/api/ai/generate"))
            .json(&serde_json::json!({
                "repo": repo_path,
                "task": "chat",
                "scope": scope,
                "path": file_path.unwrap_or(""),
                "messages": messages,
            }))
            .send()?;
        let body: ContentBody = Self::parse_response(resp)?;
        Ok(body.content)
    }

    pub fn ai_commit_message(&self, repo_path: &str, files: &[String]) -> Result<String> {
        let resp = self
            .http
            .post(self.url("/api/ai/generate"))
            .json(&serde_json::json!({
                "repo": repo_path,
                "task": "commit",
                "files": files,
            }))
            .send()?;
        let body: ContentBody = Self::parse_response(resp)?;
        Ok(body.content)
    }
}
