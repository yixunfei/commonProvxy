use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiResponse<T> {
    pub ok: bool,
    pub data: Option<T>,
    pub error: Option<ApiError>,
}

impl<T> ApiResponse<T> {
    pub fn ok(data: T) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(error: ApiError) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(error),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiError {
    pub code: String,
    pub message: String,
    pub details: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Protocol {
    HTTP,
    HTTPS,
    SOCKS4,
    SOCKS5,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum AuthType {
    #[serde(rename = "none")]
    None,
    #[serde(rename = "basic")]
    Basic,
    #[serde(rename = "socks_userpass")]
    SocksUserPass,
    #[serde(rename = "unknown")]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum NodeStatus {
    NEW,
    CHECKING,
    UP,
    DOWN,
    COOLDOWN,
    AUTH_COOLDOWN,
    BANNED,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum RuntimeState {
    STOPPED,
    STARTING,
    RUNNING,
    SWITCHING,
    DEGRADED,
    ERROR,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum SourceType {
    #[serde(rename = "github_topic_repo")]
    GithubTopicRepo,
    #[serde(rename = "github_repo")]
    GithubRepo,
    #[serde(rename = "raw_url")]
    RawUrl,
    #[serde(rename = "manual")]
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum RuleMatchType {
    #[serde(rename = "domain_suffix")]
    DomainSuffix,
    #[serde(rename = "wildcard")]
    Wildcard,
    #[serde(rename = "keyword")]
    Keyword,
    #[serde(rename = "cidr")]
    Cidr,
    #[serde(rename = "global")]
    Global,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum RuleAction {
    DIRECT,
    PROXY,
    BLOCK,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyNode {
    pub id: String,
    pub ip: String,
    pub port: i64,
    pub protocol: Protocol,
    pub auth_type: AuthType,
    pub username: Option<String>,
    pub password_ref: Option<String>,
    pub anonymity: Option<String>,
    pub country: Option<String>,
    pub capabilities: Option<Value>,
    pub status: NodeStatus,
    pub score: f64,
    pub last_success_at: Option<String>,
    pub last_failure_at: Option<String>,
    pub first_seen_at: String,
    pub last_seen_at: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub source_type: SourceType,
    pub url: String,
    pub repo_full_name: Option<String>,
    pub file_path: Option<String>,
    pub enabled: bool,
    pub last_fetch_at: Option<String>,
    pub last_status: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub node_count: Option<i64>,
    pub up_count: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthCheckRecord {
    pub id: String,
    pub node_id: String,
    pub check_type: String,
    pub success: bool,
    pub latency_ms: Option<i64>,
    pub error_code: Option<String>,
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub priority: i64,
    pub match_type: RuleMatchType,
    pub pattern: String,
    pub action: RuleAction,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeEventPayload {
    pub id: String,
    pub event_type: String,
    pub level: String,
    pub payload: Value,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeStatus {
    pub state: RuntimeState,
    #[serde(rename = "currentNode")]
    pub current_node: Option<ProxyNode>,
    pub uptime: f64,
    #[serde(rename = "lockedNodeId")]
    pub locked_node_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paged<T> {
    pub items: Vec<T>,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PageInput {
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeSortInput {
    pub by: Option<String>,
    pub order: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleTestResult {
    #[serde(rename = "matchedRule")]
    pub matched_rule: Option<Rule>,
    pub action: RuleAction,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CredentialInput {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeFilterInput {
    pub protocol: Option<Protocol>,
    pub status: Option<NodeStatus>,
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}
