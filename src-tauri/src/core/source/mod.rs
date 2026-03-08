use crate::core::error::AppError;
use crate::core::types::{now_iso, Source, SourceType};
use flate2::read::GzDecoder;
use futures::stream::{self, StreamExt};
use regex::Regex;
use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED, USER_AGENT};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use tokio::time::{sleep, Duration};
use url::Url;
use zip::ZipArchive;

const MAX_REPO_FILE_BYTES: u64 = 1_000_000;
const MAX_RELEASE_ASSET_BYTES: u64 = 4_000_000;
const MAX_RELEASES_TO_SCAN: usize = 6;
const MAX_RELEASE_ASSETS_TO_SCAN: usize = 25;
const MAX_ARCHIVE_ENTRIES: usize = 40;
const MAX_ARCHIVE_ENTRY_BYTES: u64 = 512_000;
const MAX_TEXT_BYTES: u64 = 2_000_000;

#[derive(Debug, Clone, Default)]
pub struct SourceCacheMeta {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SourceRefreshResult {
    pub status: String,
    pub contents: Vec<String>,
    pub meta: SourceCacheMeta,
}

#[derive(Clone)]
pub struct SourceCollector {
    client: Client,
    cache: HashMap<String, SourceCacheMeta>,
    scan_path_hints: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    items: Vec<RepoItem>,
}

#[derive(Debug, Deserialize)]
struct RepoItem {
    full_name: String,
    html_url: String,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    stargazers_count: i64,
    pushed_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RepoMeta {
    default_branch: String,
}

#[derive(Debug, Deserialize)]
struct TreeResponse {
    tree: Vec<TreeEntry>,
}

#[derive(Debug, Deserialize)]
struct TreeEntry {
    path: String,
    #[serde(rename = "type")]
    entry_type: String,
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct CommitResponse {
    sha: String,
}

#[derive(Debug, Deserialize, Clone)]
struct ReleaseMeta {
    tag_name: Option<String>,
    name: Option<String>,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Deserialize, Clone)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
}

impl SourceCollector {
    pub fn new(
        token: Option<String>,
        request_timeout_ms: u64,
        repo_scan_paths: Vec<String>,
    ) -> Result<Self, AppError> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            USER_AGENT,
            reqwest::header::HeaderValue::from_static("CommonProxy/0.1"),
        );
        let mut builder = Client::builder().default_headers(headers);
        if let Some(token) = token.filter(|t| !t.is_empty()) {
            builder = builder.default_headers({
                let mut h = reqwest::header::HeaderMap::new();
                let auth = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
                    .map_err(|e| {
                        AppError::RuntimeFatal(format!("build auth header failed: {e}"))
                    })?;
                h.insert(reqwest::header::AUTHORIZATION, auth);
                h.insert(
                    USER_AGENT,
                    reqwest::header::HeaderValue::from_static("CommonProxy/0.1"),
                );
                h
            });
        }
        let client = builder
            .timeout(Duration::from_millis(request_timeout_ms.max(1000)))
            .build()
            .map_err(|e| AppError::RuntimeFatal(format!("build http client failed: {e}")))?;
        Ok(Self {
            client,
            cache: HashMap::new(),
            scan_path_hints: normalize_scan_hints(repo_scan_paths),
        })
    }

    pub async fn discover_topic(
        &self,
        topic_url: &str,
        page_limit: usize,
    ) -> Result<Vec<Source>, AppError> {
        let topic = extract_topic_name(topic_url).unwrap_or_else(|| "freeproxylist".to_string());
        let mut repos = HashSet::new();
        let max_parallel = page_limit.clamp(1, 8);
        let topic_url_owned = topic_url.to_string();
        let page_results = stream::iter(1..=page_limit)
            .map(|page| {
                let topic = topic.clone();
                let topic_url_owned = topic_url_owned.clone();
                async move {
                    let api_url = format!(
                        "https://api.github.com/search/repositories?q=topic:{topic}&sort=updated&order=desc&per_page=100&page={page}"
                    );
                    match self.fetch_json::<SearchResponse>(&api_url).await {
                        Ok(resp) => Ok(resp
                            .items
                            .into_iter()
                            .filter(is_repo_active_candidate)
                            .map(|item| (item.full_name, item.html_url))
                            .collect::<Vec<_>>()),
                        Err(_) => self.discover_by_html(&topic_url_owned, page).await,
                    }
                }
            })
            .buffer_unordered(max_parallel)
            .collect::<Vec<_>>()
            .await;

        for page in page_results {
            for pair in page? {
                repos.insert(pair);
            }
        }

        let now = now_iso();
        Ok(repos
            .into_iter()
            .map(|(repo, url)| Source {
                id: stable_source_id("github_repo", repo.as_str(), None),
                name: repo.clone(),
                source_type: SourceType::GithubTopicRepo,
                url,
                repo_full_name: Some(repo),
                file_path: None,
                enabled: true,
                last_fetch_at: None,
                last_status: Some("discovered".to_string()),
                created_at: now.clone(),
                updated_at: now.clone(),
                node_count: None,
                up_count: None,
            })
            .collect())
    }

    pub async fn refresh_source(
        &mut self,
        source: &Source,
    ) -> Result<SourceRefreshResult, AppError> {
        match source.source_type {
            SourceType::RawUrl | SourceType::Manual => {
                let meta = self.cache.get(&source.id).cloned();
                let (status, body, new_meta) = self.fetch_with_cache(&source.url, meta).await?;
                let mut normalized = Vec::new();
                for chunk in body {
                    normalized.extend(normalize_source_payload(source.url.as_str(), &chunk));
                }
                dedup_contents(&mut normalized);
                self.cache.insert(source.id.clone(), new_meta.clone());
                Ok(SourceRefreshResult {
                    status,
                    contents: normalized,
                    meta: new_meta,
                })
            }
            SourceType::GithubRepo | SourceType::GithubTopicRepo => {
                let repo = source
                    .repo_full_name
                    .clone()
                    .or_else(|| extract_repo_full_name(&source.url))
                    .ok_or_else(|| {
                        AppError::ParseFailed(format!("invalid github repo url: {}", source.url))
                    })?;

                let branch_candidates = self.repo_branch_candidates(&repo).await;
                let mut branch_fingerprint_parts = Vec::new();
                for branch in &branch_candidates {
                    if let Ok(head_sha) = self.repo_head_sha(&repo, branch).await {
                        if !head_sha.is_empty() {
                            branch_fingerprint_parts.push(format!("{branch}:{head_sha}"));
                        }
                    }
                }
                let releases = self.repo_releases(&repo).await.unwrap_or_default();
                let releases_fingerprint = releases_fingerprint(&releases);
                let fingerprint = make_refresh_fingerprint(
                    branch_fingerprint_parts.join("|").as_str(),
                    releases_fingerprint.as_str(),
                );

                if let (Some(cached), Some(current_fingerprint)) =
                    (self.cache.get(&source.id), fingerprint.as_ref())
                {
                    if cached.etag.as_deref() == Some(current_fingerprint.as_str()) {
                        return Ok(SourceRefreshResult {
                            status: "not_modified".to_string(),
                            contents: Vec::new(),
                            meta: cached.clone(),
                        });
                    }
                }

                let mut contents = self.fetch_release_contents(&releases).await;
                for branch in &branch_candidates {
                    let candidate_paths = match self.repo_candidate_files(&repo, branch).await {
                        Ok(paths) => paths,
                        Err(_) => continue,
                    };
                    if candidate_paths.is_empty() {
                        continue;
                    }
                    let mut branch_contents = self
                        .fetch_branch_contents(&repo, branch, candidate_paths)
                        .await;
                    contents.append(&mut branch_contents);
                    if !contents.is_empty() {
                        break;
                    }
                }

                if contents.is_empty() {
                    for branch in &branch_candidates {
                        let mut fallback = self.fetch_branch_fallback_contents(&repo, branch).await;
                        if !fallback.is_empty() {
                            contents.append(&mut fallback);
                            break;
                        }
                    }
                }

                dedup_contents(&mut contents);
                let meta = SourceCacheMeta {
                    etag: fingerprint,
                    last_modified: None,
                };
                self.cache.insert(source.id.clone(), meta.clone());
                let status = if contents.is_empty() {
                    "no_proxy_files".to_string()
                } else {
                    format!("ok:{}", contents.len())
                };
                Ok(SourceRefreshResult {
                    status,
                    contents,
                    meta,
                })
            }
        }
    }

    async fn repo_branch_candidates(&self, repo: &str) -> Vec<String> {
        let mut candidates = Vec::new();
        if let Ok(default_branch) = self.repo_default_branch(repo).await {
            if !default_branch.trim().is_empty() {
                candidates.push(default_branch);
            }
        }
        for fallback in ["main", "master"] {
            if !candidates.iter().any(|branch| branch == fallback) {
                candidates.push(fallback.to_string());
            }
        }
        candidates
    }

    async fn repo_releases(&self, repo: &str) -> Result<Vec<ReleaseMeta>, AppError> {
        let url = format!(
            "https://api.github.com/repos/{repo}/releases?per_page={}",
            MAX_RELEASES_TO_SCAN
        );
        let releases = self.fetch_json::<Vec<ReleaseMeta>>(&url).await?;
        Ok(releases
            .into_iter()
            .filter(|release| !release.draft)
            .collect())
    }

    async fn fetch_release_contents(&self, releases: &[ReleaseMeta]) -> Vec<String> {
        let mut contents = Vec::new();
        for release in releases
            .iter()
            .filter(|release| !release.draft && !release.prerelease)
            .take(MAX_RELEASES_TO_SCAN)
        {
            if let Some(body) = release.body.as_ref().map(|s| s.trim()) {
                if body.len() > 8 && looks_like_proxy_content("release_body.md", body) {
                    contents.push(body.to_string());
                }
            }
            for asset in release.assets.iter().take(MAX_RELEASE_ASSETS_TO_SCAN) {
                if asset.size.unwrap_or(0) > MAX_RELEASE_ASSET_BYTES {
                    continue;
                }
                if !is_release_asset_candidate(&asset.name) {
                    continue;
                }
                let asset_bytes = match self.fetch_bytes(&asset.browser_download_url, None).await {
                    Ok(bytes) => bytes,
                    Err(_) => continue,
                };
                for (virtual_path, body) in extract_release_asset_contents(
                    asset.name.as_str(),
                    asset_bytes.as_slice(),
                    self.scan_path_hints.as_slice(),
                ) {
                    if looks_like_proxy_content(&virtual_path, &body) {
                        contents.push(body);
                    }
                }
            }
        }
        contents
    }

    async fn fetch_branch_contents(
        &self,
        repo: &str,
        branch: &str,
        candidate_paths: Vec<String>,
    ) -> Vec<String> {
        let collector = &*self;
        let file_fetches = stream::iter(candidate_paths.into_iter().take(45))
            .map(|path| {
                let raw_url = format!("https://raw.githubusercontent.com/{repo}/{branch}/{path}");
                async move {
                    match collector.fetch_text(&raw_url, None).await {
                        Ok(body) if looks_like_proxy_content(&path, &body) => Some(body),
                        _ => None,
                    }
                }
            })
            .buffer_unordered(8)
            .collect::<Vec<_>>()
            .await;
        file_fetches.into_iter().flatten().collect::<Vec<_>>()
    }

    async fn fetch_branch_fallback_contents(&self, repo: &str, branch: &str) -> Vec<String> {
        let mut paths = default_repo_scan_paths();
        for hint in &self.scan_path_hints {
            let normalized = hint.trim().trim_start_matches('/').to_string();
            if normalized.is_empty() {
                continue;
            }
            if !paths.iter().any(|path| path == &normalized) {
                paths.push(normalized);
            }
        }
        let mut contents = Vec::new();
        for path in paths {
            let raw_url = format!("https://raw.githubusercontent.com/{repo}/{branch}/{path}");
            if let Ok(body) = self.fetch_text(&raw_url, None).await {
                if looks_like_proxy_content(path.as_str(), &body) {
                    contents.push(body);
                }
            }
        }
        contents
    }

    async fn discover_by_html(
        &self,
        topic_url: &str,
        page: usize,
    ) -> Result<Vec<(String, String)>, AppError> {
        let repo_re = Regex::new(r#"href="/([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+)""#)
            .map_err(|e| AppError::RuntimeFatal(e.to_string()))?;
        let url = format!("{topic_url}?page={page}");
        let html = self.fetch_text(&url, None).await?;
        let mut repos = HashSet::new();
        for cap in repo_re.captures_iter(&html) {
            if let Some(name) = cap.get(1).map(|m| m.as_str().to_string()) {
                if !name.contains('/') {
                    continue;
                }
                repos.insert((name.clone(), format!("https://github.com/{name}")));
            }
        }
        Ok(repos.into_iter().collect())
    }

    async fn repo_default_branch(&self, repo: &str) -> Result<String, AppError> {
        let url = format!("https://api.github.com/repos/{repo}");
        let meta = self.fetch_json::<RepoMeta>(&url).await?;
        Ok(meta.default_branch)
    }

    async fn repo_head_sha(&self, repo: &str, branch: &str) -> Result<String, AppError> {
        let url = format!("https://api.github.com/repos/{repo}/commits/{branch}");
        let commit = self.fetch_json::<CommitResponse>(&url).await?;
        Ok(commit.sha)
    }

    async fn repo_candidate_files(
        &self,
        repo: &str,
        branch: &str,
    ) -> Result<Vec<String>, AppError> {
        let url = format!("https://api.github.com/repos/{repo}/git/trees/{branch}?recursive=1");
        let tree = self.fetch_json::<TreeResponse>(&url).await?;
        let mut files = tree
            .tree
            .into_iter()
            .filter(|e| e.entry_type == "blob")
            .filter(|e| e.size.unwrap_or(0) <= MAX_REPO_FILE_BYTES)
            .map(|e| e.path)
            .filter(|path| is_candidate_file(path, self.scan_path_hints.as_slice()))
            .collect::<Vec<_>>();
        files.sort_by(|a, b| {
            candidate_path_score(b, self.scan_path_hints.as_slice())
                .cmp(&candidate_path_score(a, self.scan_path_hints.as_slice()))
                .then_with(|| a.cmp(b))
        });
        files.dedup();
        Ok(files)
    }

    async fn fetch_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T, AppError> {
        let text = self.fetch_text(url, None).await?;
        serde_json::from_str::<T>(&text)
            .map_err(|e| AppError::ParseFailed(format!("json decode failed for {url}: {e}")))
    }

    async fn fetch_text(
        &self,
        url: &str,
        headers: Option<SourceCacheMeta>,
    ) -> Result<String, AppError> {
        let mut req = self.client.get(url);
        if let Some(meta) = headers {
            if let Some(etag) = meta.etag {
                req = req.header(IF_NONE_MATCH, etag);
            }
            if let Some(last_modified) = meta.last_modified {
                req = req.header(IF_MODIFIED_SINCE, last_modified);
            }
        }
        for retry in 0..3 {
            let res = req
                .try_clone()
                .ok_or_else(|| AppError::RuntimeFatal("clone request failed".to_string()))?
                .send()
                .await;
            match res {
                Ok(response) => {
                    if response.status() == StatusCode::TOO_MANY_REQUESTS {
                        sleep(Duration::from_millis(300 * 2_u64.pow(retry))).await;
                        continue;
                    }
                    if response.status() == StatusCode::FORBIDDEN {
                        let is_rate_limit = response
                            .headers()
                            .get("x-ratelimit-remaining")
                            .and_then(|v| v.to_str().ok())
                            .map(|v| v == "0")
                            .unwrap_or(false);
                        if is_rate_limit {
                            return Err(AppError::SourceRateLimited);
                        }
                    }
                    if response.status() == StatusCode::REQUEST_TIMEOUT {
                        sleep(Duration::from_millis(200 * 2_u64.pow(retry))).await;
                        continue;
                    }
                    if response.status().is_success() {
                        return response.text().await.map_err(|e| {
                            AppError::ParseFailed(format!("decode response failed: {e}"))
                        });
                    }
                    return Err(AppError::ParseFailed(format!(
                        "fetch {} failed: {}",
                        url,
                        response.status()
                    )));
                }
                Err(err) => {
                    if retry == 2 {
                        return Err(AppError::ParseFailed(format!("request failed: {err}")));
                    }
                    sleep(Duration::from_millis(150 * 2_u64.pow(retry))).await;
                }
            }
        }
        Err(AppError::SourceFetchTimeout)
    }

    async fn fetch_bytes(
        &self,
        url: &str,
        headers: Option<SourceCacheMeta>,
    ) -> Result<Vec<u8>, AppError> {
        let mut req = self.client.get(url);
        if let Some(meta) = headers {
            if let Some(etag) = meta.etag {
                req = req.header(IF_NONE_MATCH, etag);
            }
            if let Some(last_modified) = meta.last_modified {
                req = req.header(IF_MODIFIED_SINCE, last_modified);
            }
        }
        for retry in 0..3 {
            let res = req
                .try_clone()
                .ok_or_else(|| AppError::RuntimeFatal("clone request failed".to_string()))?
                .send()
                .await;
            match res {
                Ok(response) => {
                    if response.status() == StatusCode::TOO_MANY_REQUESTS {
                        sleep(Duration::from_millis(300 * 2_u64.pow(retry))).await;
                        continue;
                    }
                    if response.status() == StatusCode::REQUEST_TIMEOUT {
                        sleep(Duration::from_millis(200 * 2_u64.pow(retry))).await;
                        continue;
                    }
                    if response.status().is_success() {
                        let bytes = response.bytes().await.map_err(|e| {
                            AppError::ParseFailed(format!("decode response failed: {e}"))
                        })?;
                        if bytes.len() as u64 > MAX_RELEASE_ASSET_BYTES {
                            return Err(AppError::ParseFailed(
                                "release asset too large".to_string(),
                            ));
                        }
                        return Ok(bytes.to_vec());
                    }
                    return Err(AppError::ParseFailed(format!(
                        "fetch {} failed: {}",
                        url,
                        response.status()
                    )));
                }
                Err(err) => {
                    if retry == 2 {
                        return Err(AppError::ParseFailed(format!("request failed: {err}")));
                    }
                    sleep(Duration::from_millis(150 * 2_u64.pow(retry))).await;
                }
            }
        }
        Err(AppError::SourceFetchTimeout)
    }

    async fn fetch_with_cache(
        &self,
        url: &str,
        cache_meta: Option<SourceCacheMeta>,
    ) -> Result<(String, Vec<String>, SourceCacheMeta), AppError> {
        let mut req = self.client.get(url);
        if let Some(meta) = cache_meta {
            if let Some(etag) = meta.etag {
                req = req.header(IF_NONE_MATCH, etag);
            }
            if let Some(last_modified) = meta.last_modified {
                req = req.header(IF_MODIFIED_SINCE, last_modified);
            }
        }
        let resp = req
            .send()
            .await
            .map_err(|e| AppError::ParseFailed(format!("fetch source failed: {e}")))?;
        if resp.status() == StatusCode::NOT_MODIFIED {
            return Ok((
                "not_modified".to_string(),
                Vec::new(),
                SourceCacheMeta::default(),
            ));
        }
        if resp.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err(AppError::SourceRateLimited);
        }
        if !resp.status().is_success() {
            return Err(AppError::ParseFailed(format!(
                "bad status: {}",
                resp.status()
            )));
        }
        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let last_modified = resp
            .headers()
            .get(LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = resp
            .text()
            .await
            .map_err(|e| AppError::ParseFailed(format!("decode source body failed: {e}")))?;
        Ok((
            "ok".to_string(),
            vec![body],
            SourceCacheMeta {
                etag,
                last_modified,
            },
        ))
    }
}

fn extract_repo_full_name(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    if parsed.host_str()? != "github.com" {
        return None;
    }
    let segs = parsed.path_segments()?.collect::<Vec<_>>();
    if segs.len() < 2 {
        return None;
    }
    Some(format!("{}/{}", segs[0], segs[1]))
}

fn extract_topic_name(topic_url: &str) -> Option<String> {
    let parsed = Url::parse(topic_url).ok()?;
    let segs = parsed.path_segments()?.collect::<Vec<_>>();
    if segs.len() < 2 {
        return None;
    }
    if segs[0] != "topics" {
        return None;
    }
    Some(segs[1].to_string())
}

fn is_repo_active_candidate(item: &RepoItem) -> bool {
    if item.archived || item.disabled {
        return false;
    }
    if item.stargazers_count >= 5 {
        return true;
    }
    let pushed_at = match item.pushed_at.as_deref() {
        Some(v) => v,
        None => return true,
    };
    let pushed = match chrono::DateTime::parse_from_rfc3339(pushed_at) {
        Ok(v) => v.with_timezone(&chrono::Utc),
        Err(_) => return true,
    };
    let age_days = (chrono::Utc::now() - pushed).num_days();
    age_days <= 180
}

fn normalize_source_payload(url: &str, body: &str) -> Vec<String> {
    let mut out = vec![body.to_string()];
    if !looks_like_html_document(body) {
        return out;
    }
    let mut pairs = HashSet::new();
    for pair in extract_proxy_pairs_from_html_table(body) {
        pairs.insert(pair);
    }
    for pair in extract_proxy_pairs_from_text(body) {
        pairs.insert(pair);
    }
    if pairs.is_empty() {
        return out;
    }
    let mut sorted_pairs = pairs.into_iter().collect::<Vec<_>>();
    sorted_pairs.sort();
    let plain_text = sorted_pairs.join("\n");
    if !plain_text.is_empty() {
        out.push(plain_text);
    }
    if let Some(scheme) = infer_source_scheme(url) {
        let uri_text = sorted_pairs
            .iter()
            .map(|pair| format!("{scheme}://{pair}"))
            .collect::<Vec<_>>()
            .join("\n");
        if !uri_text.is_empty() {
            out.push(uri_text);
        }
    }
    out
}

fn looks_like_html_document(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("<html")
        || lower.contains("<table")
        || lower.contains("<tr")
        || lower.contains("<td")
        || lower.contains("</")
}

fn extract_proxy_pairs_from_html_table(body: &str) -> Vec<String> {
    let re = match Regex::new(
        r#"(?is)<td[^>]*>\s*((?:\d{1,3}\.){3}\d{1,3})\s*</td>\s*<td[^>]*>\s*(\d{2,5})\s*</td>"#,
    ) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for cap in re.captures_iter(body) {
        let ip = cap.get(1).map(|m| m.as_str()).unwrap_or_default().trim();
        let port = cap.get(2).map(|m| m.as_str()).unwrap_or_default().trim();
        if is_valid_ip_port_pair(ip, port) {
            out.push(format!("{ip}:{port}"));
        }
    }
    out
}

fn extract_proxy_pairs_from_text(body: &str) -> Vec<String> {
    let re = match Regex::new(r#"((?:\d{1,3}\.){3}\d{1,3})\s*[:：]\s*(\d{2,5})"#) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for cap in re.captures_iter(body) {
        let ip = cap.get(1).map(|m| m.as_str()).unwrap_or_default().trim();
        let port = cap.get(2).map(|m| m.as_str()).unwrap_or_default().trim();
        if is_valid_ip_port_pair(ip, port) {
            out.push(format!("{ip}:{port}"));
        }
    }
    out
}

fn is_valid_ip_port_pair(ip: &str, port: &str) -> bool {
    if ip.parse::<std::net::Ipv4Addr>().is_err() {
        return false;
    }
    let port_num = match port.parse::<u16>() {
        Ok(v) => v,
        Err(_) => return false,
    };
    (1..=65535).contains(&port_num)
}

fn infer_source_scheme(url: &str) -> Option<&'static str> {
    let lower = url.to_ascii_lowercase();
    if lower.contains("socks5") {
        return Some("socks5");
    }
    if lower.contains("socks4") {
        return Some("socks4");
    }
    None
}

fn normalize_scan_hints(paths: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::new();
    for raw in paths {
        let value = raw
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .trim_start_matches('/')
            .to_ascii_lowercase();
        if value.is_empty() {
            continue;
        }
        if !normalized.iter().any(|existing| existing == &value) {
            normalized.push(value);
        }
    }
    normalized
}

fn default_repo_scan_paths() -> Vec<String> {
    vec![
        "README.md".to_string(),
        "proxies.txt".to_string(),
        "proxy.txt".to_string(),
        "list.txt".to_string(),
        "proxies/all.txt".to_string(),
        "data/proxies.txt".to_string(),
    ]
}

fn candidate_path_score(path: &str, scan_hints: &[String]) -> i32 {
    let lower = path.to_ascii_lowercase();
    let mut score = 0_i32;
    if lower.ends_with("readme.md") {
        score += 2;
    }
    if [".txt", ".csv", ".json", ".yaml", ".yml"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        score += 3;
    }
    if ["proxy", "proxies", "socks", "list", "free"]
        .iter()
        .any(|hint| lower.contains(hint))
    {
        score += 4;
    }
    if ["/proxies/", "/proxy/", "/list/", "/data/", "/dataset/"]
        .iter()
        .any(|hint| lower.contains(hint))
    {
        score += 5;
    }
    for hint in scan_hints {
        let normalized = hint.trim().trim_start_matches('/').to_ascii_lowercase();
        if normalized.is_empty() {
            continue;
        }
        if normalized.ends_with('/') {
            if lower.starts_with(&normalized) || lower.contains(format!("/{normalized}").as_str()) {
                score += 8;
            }
            continue;
        }
        if lower == normalized {
            score += 12;
            continue;
        }
        if lower.contains(normalized.as_str()) {
            score += 6;
        }
    }
    score
}

fn is_candidate_file(path: &str, scan_hints: &[String]) -> bool {
    let lower = path.to_ascii_lowercase();
    let ext_ok = [".txt", ".csv", ".json", ".yaml", ".yml", ".md"]
        .iter()
        .any(|ext| lower.ends_with(ext));
    if !ext_ok {
        return false;
    }
    candidate_path_score(path, scan_hints) > 0
}

fn is_release_asset_candidate(asset_name: &str) -> bool {
    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".txt")
        || lower.ends_with(".csv")
        || lower.ends_with(".json")
        || lower.ends_with(".yaml")
        || lower.ends_with(".yml")
        || lower.ends_with(".md")
        || lower.ends_with(".zip")
        || lower.ends_with(".whl")
        || lower.ends_with(".tar")
        || lower.ends_with(".gz")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
    {
        return true;
    }
    ["proxy", "proxies", "socks", "list", "free"]
        .iter()
        .any(|hint| lower.contains(hint))
}

fn extract_release_asset_contents(
    asset_name: &str,
    bytes: &[u8],
    scan_hints: &[String],
) -> Vec<(String, String)> {
    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".zip") || lower.ends_with(".whl") {
        return extract_zip_contents(bytes, scan_hints);
    }
    if lower.ends_with(".tar") {
        return extract_tar_contents(bytes, scan_hints);
    }
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        return extract_tar_gz_contents(bytes, scan_hints);
    }
    if lower.ends_with(".gz") {
        if let Some(text) = extract_gz_text(bytes) {
            return vec![(asset_name.to_string(), text)];
        }
        return Vec::new();
    }
    if let Ok(text) = String::from_utf8(bytes.to_vec()) {
        return vec![(asset_name.to_string(), text)];
    }
    Vec::new()
}

fn extract_zip_contents(bytes: &[u8], scan_hints: &[String]) -> Vec<(String, String)> {
    let cursor = Cursor::new(bytes.to_vec());
    let mut archive = match ZipArchive::new(cursor) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let mut contents = Vec::new();
    let max_entries = archive.len().min(MAX_ARCHIVE_ENTRIES);
    for index in 0..max_entries {
        let mut entry = match archive.by_index(index) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if !entry.is_file() {
            continue;
        }
        let name = entry.name().replace('\\', "/");
        if !is_candidate_file(name.as_str(), scan_hints) {
            continue;
        }
        if entry.size() > MAX_ARCHIVE_ENTRY_BYTES {
            continue;
        }
        if let Some(text) = read_to_string_limited(&mut entry, MAX_ARCHIVE_ENTRY_BYTES) {
            contents.push((name, text));
        }
    }
    contents
}

fn extract_tar_gz_contents(bytes: &[u8], scan_hints: &[String]) -> Vec<(String, String)> {
    let decoder = GzDecoder::new(Cursor::new(bytes.to_vec()));
    let mut archive = tar::Archive::new(decoder);
    extract_tar_archive_contents(&mut archive, scan_hints)
}

fn extract_tar_contents(bytes: &[u8], scan_hints: &[String]) -> Vec<(String, String)> {
    let mut archive = tar::Archive::new(Cursor::new(bytes.to_vec()));
    extract_tar_archive_contents(&mut archive, scan_hints)
}

fn extract_tar_archive_contents<R: Read>(
    archive: &mut tar::Archive<R>,
    scan_hints: &[String],
) -> Vec<(String, String)> {
    let entries = match archive.entries() {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let mut contents = Vec::new();
    for (index, entry_result) in entries.enumerate() {
        if index >= MAX_ARCHIVE_ENTRIES {
            break;
        }
        let mut entry = match entry_result {
            Ok(v) => v,
            Err(_) => continue,
        };
        let path = match entry.path() {
            Ok(v) => v.to_string_lossy().to_string().replace('\\', "/"),
            Err(_) => continue,
        };
        if !is_candidate_file(path.as_str(), scan_hints) {
            continue;
        }
        if entry.size() > MAX_ARCHIVE_ENTRY_BYTES {
            continue;
        }
        if let Some(text) = read_to_string_limited(&mut entry, MAX_ARCHIVE_ENTRY_BYTES) {
            contents.push((path, text));
        }
    }
    contents
}

fn extract_gz_text(bytes: &[u8]) -> Option<String> {
    let mut decoder = GzDecoder::new(Cursor::new(bytes.to_vec()));
    read_to_string_limited(&mut decoder, MAX_TEXT_BYTES)
}

fn read_to_string_limited<R: Read>(reader: &mut R, limit: u64) -> Option<String> {
    let mut limited = reader.take(limit + 1);
    let mut buf = Vec::new();
    limited.read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > limit {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn releases_fingerprint(releases: &[ReleaseMeta]) -> String {
    releases
        .iter()
        .take(MAX_RELEASES_TO_SCAN)
        .map(|release| {
            let tag = release.tag_name.clone().unwrap_or_default();
            let name = release.name.clone().unwrap_or_default();
            let published_at = release.published_at.clone().unwrap_or_default();
            let body_len = release.body.as_ref().map(|body| body.len()).unwrap_or(0);
            let asset_summary = release
                .assets
                .iter()
                .take(MAX_RELEASE_ASSETS_TO_SCAN)
                .map(|asset| format!("{}:{}", asset.name, asset.size.unwrap_or(0)))
                .collect::<Vec<_>>()
                .join("|");
            format!("{tag}:{name}:{published_at}:{body_len}:{asset_summary}")
        })
        .collect::<Vec<_>>()
        .join("||")
}

fn make_refresh_fingerprint(branch_fingerprint: &str, release_fingerprint: &str) -> Option<String> {
    if branch_fingerprint.is_empty() && release_fingerprint.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(branch_fingerprint.as_bytes());
    hasher.update(b"|");
    hasher.update(release_fingerprint.as_bytes());
    Some(format!("{:x}", hasher.finalize()))
}

fn dedup_contents(contents: &mut Vec<String>) {
    let mut seen = HashSet::new();
    contents.retain(|content| {
        let mut hasher = Sha256::new();
        hasher.update(content.as_bytes());
        seen.insert(format!("{:x}", hasher.finalize()))
    });
}

fn looks_like_proxy_content(path: &str, body: &str) -> bool {
    let lower_path = path.to_ascii_lowercase();
    if lower_path.ends_with(".json")
        || lower_path.ends_with(".yaml")
        || lower_path.ends_with(".yml")
    {
        return true;
    }
    let hits = body
        .lines()
        .take(3000)
        .filter(|line| {
            let l = line.trim().to_ascii_lowercase();
            (l.contains(':') && l.chars().filter(|c| *c == '.').count() >= 2)
                || l.contains("socks5://")
                || l.contains("http://")
                || l.contains("https://")
        })
        .count();
    hits >= 3
}

fn stable_source_id(source_type: &str, key: &str, file_path: Option<&str>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source_type.as_bytes());
    hasher.update(b":");
    hasher.update(key.as_bytes());
    if let Some(file_path) = file_path {
        hasher.update(b":");
        hasher.update(file_path.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn test_candidate_file_filter() {
        let hints = normalize_scan_hints(vec!["list/".to_string()]);
        assert!(is_candidate_file("proxies/http.txt", &hints));
        assert!(is_candidate_file("data/free_proxy_list.json", &hints));
        assert!(is_candidate_file("README.md", &hints));
        assert!(is_candidate_file("list/http.csv", &hints));
        assert!(!is_candidate_file("src/main.rs", &hints));
    }

    #[test]
    fn test_proxy_content_detection() {
        let body = "1.1.1.1:80\n2.2.2.2:8080\nsocks5://3.3.3.3:1080\n";
        assert!(looks_like_proxy_content("list.txt", body));
    }

    #[test]
    fn test_normalize_source_payload_extracts_html_table_pairs() {
        let html = r#"
        <table>
          <tr><td>1.1.1.1</td><td>80</td></tr>
          <tr><td>2.2.2.2</td><td>8080</td></tr>
          <tr><td>invalid</td><td>99999</td></tr>
        </table>
        "#;
        let payloads = normalize_source_payload("https://free-proxy-list.net/", html);
        assert!(payloads.len() >= 2);
        assert!(payloads.iter().any(|v| v.contains("1.1.1.1:80")));
        assert!(payloads.iter().any(|v| v.contains("2.2.2.2:8080")));
    }

    #[test]
    fn test_repo_active_candidate_filter() {
        let active = RepoItem {
            full_name: "owner/repo".to_string(),
            html_url: "https://github.com/owner/repo".to_string(),
            archived: false,
            disabled: false,
            stargazers_count: 0,
            pushed_at: Some(chrono::Utc::now().to_rfc3339()),
        };
        assert!(is_repo_active_candidate(&active));
        let inactive = RepoItem {
            full_name: "owner/old".to_string(),
            html_url: "https://github.com/owner/old".to_string(),
            archived: true,
            disabled: false,
            stargazers_count: 0,
            pushed_at: Some("2020-01-01T00:00:00Z".to_string()),
        };
        assert!(!is_repo_active_candidate(&inactive));
    }

    #[test]
    fn test_stable_source_id() {
        let a = stable_source_id("github_repo", "owner/repo", None);
        let b = stable_source_id("github_repo", "owner/repo", None);
        assert_eq!(a, b);
    }

    #[test]
    fn test_release_asset_candidate_filter() {
        assert!(is_release_asset_candidate("proxy-list.zip"));
        assert!(is_release_asset_candidate(
            "proxygrabkit-0.1.5-py3-none-any.whl"
        ));
        assert!(is_release_asset_candidate("all_proxies.txt"));
        assert!(!is_release_asset_candidate("screenshot.png"));
    }

    #[test]
    fn test_extract_release_zip_contents() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::<u8>::new()));
        let options = SimpleFileOptions::default();
        writer
            .start_file("proxies/http.txt", options)
            .expect("start zip file");
        writer
            .write_all(b"1.1.1.1:80\n2.2.2.2:8080\n3.3.3.3:3128\n")
            .expect("write zip body");
        let cursor = writer.finish().expect("finish zip");
        let bytes = cursor.into_inner();
        let hints = normalize_scan_hints(vec!["proxies/".to_string()]);
        let extracted = extract_release_asset_contents("proxy-list.zip", &bytes, &hints);
        assert_eq!(extracted.len(), 1);
        assert!(extracted[0].1.contains("1.1.1.1:80"));
    }

    #[test]
    fn test_extract_release_gz_contents() {
        let mut encoder = GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(b"1.1.1.1:80\n2.2.2.2:8080\n3.3.3.3:1080\n")
            .expect("write gz body");
        let bytes = encoder.finish().expect("finish gz");
        let scan_hints: Vec<String> = Vec::new();
        let extracted = extract_release_asset_contents("proxy-list.txt.gz", &bytes, &scan_hints);
        assert_eq!(extracted.len(), 1);
        assert!(extracted[0].1.contains("2.2.2.2:8080"));
    }

    #[test]
    fn test_extract_release_tar_gz_contents() {
        let mut tar_builder = tar::Builder::new(Vec::new());
        let payload = b"1.1.1.1:80\n2.2.2.2:8080\n3.3.3.3:1080\n";
        let mut header = tar::Header::new_gnu();
        header.set_size(payload.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar_builder
            .append_data(&mut header, "data/proxies.txt", &payload[..])
            .expect("append tar entry");
        let tar_bytes = tar_builder.into_inner().expect("tar bytes");
        let mut encoder = GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&tar_bytes).expect("write tar.gz body");
        let tar_gz_bytes = encoder.finish().expect("finish tar.gz");
        let hints = normalize_scan_hints(vec!["data/".to_string()]);
        let extracted = extract_release_asset_contents("proxy-list.tar.gz", &tar_gz_bytes, &hints);
        assert_eq!(extracted.len(), 1);
        assert!(extracted[0].1.contains("3.3.3.3:1080"));
    }

    #[test]
    fn test_refresh_fingerprint_generation() {
        let fingerprint = make_refresh_fingerprint("main:sha1|master:sha2", "tag:v1");
        assert!(fingerprint.is_some());
        assert_eq!(fingerprint.unwrap().len(), 64);
    }
}
