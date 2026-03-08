export type RuntimeState = "STOPPED" | "STARTING" | "RUNNING" | "SWITCHING" | "DEGRADED" | "ERROR";
export type NodeStatus = "NEW" | "CHECKING" | "UP" | "DOWN" | "COOLDOWN" | "AUTH_COOLDOWN" | "BANNED";
export type Protocol = "HTTP" | "HTTPS" | "SOCKS4" | "SOCKS5";
export type AuthType = "none" | "basic" | "socks_userpass" | "unknown";
export type RuleMatchType = "domain_suffix" | "wildcard" | "keyword" | "cidr" | "global";
export type RuleAction = "DIRECT" | "PROXY" | "BLOCK";
export type SourceType = "github_topic_repo" | "github_repo" | "raw_url" | "manual";

export interface ApiError {
  code: string;
  message: string;
  details?: unknown;
}

export interface ApiResponse<T> {
  ok: boolean;
  data?: T;
  error?: ApiError;
}

export interface ProxyNode {
  id: string;
  ip: string;
  port: number;
  protocol: Protocol;
  auth_type: AuthType;
  username?: string | null;
  password_ref?: string | null;
  capabilities?: Record<string, unknown> | null;
  status: NodeStatus;
  score: number;
  first_seen_at: string;
  last_seen_at: string;
  last_success_at?: string | null;
  last_failure_at?: string | null;
}

export interface Source {
  id: string;
  name: string;
  type: SourceType;
  url: string;
  repo_full_name?: string | null;
  file_path?: string | null;
  enabled: boolean;
  last_fetch_at?: string | null;
  last_status?: string | null;
  created_at: string;
  updated_at: string;
  node_count?: number | null;
  up_count?: number | null;
}

export interface Rule {
  id: string;
  priority: number;
  match_type: RuleMatchType;
  pattern: string;
  action: RuleAction;
  enabled: boolean;
  created_at: string;
  updated_at: string;
}

export interface RuntimeEvent {
  id: string;
  event_type: string;
  level: "INFO" | "WARN" | "ERROR";
  payload: Record<string, unknown>;
  created_at: string;
}

export interface Paged<T> {
  items: T[];
  total: number;
}

export interface RuntimeStatus {
  state: RuntimeState;
  currentNode?: ProxyNode | null;
  uptime: number;
  lockedNodeId?: string | null;
}

export interface RuleTestResult {
  matchedRule?: Rule | null;
  action: RuleAction;
}

export interface NodePingResult {
  node_id: string;
  ok: boolean;
  sent?: number;
  received?: number;
  loss_percent?: number;
  current_latency_ms?: number | null;
  avg_latency_ms?: number | null;
  min_latency_ms?: number | null;
  max_latency_ms?: number | null;
  tcp_latency_ms?: number | null;
  score?: number;
  status?: NodeStatus | string;
  error_code?: string | null;
}

export interface NodePingBatchResult {
  items: NodePingResult[];
  total: number;
  success: number;
  failed: number;
}

export interface NodeChangeIpResult {
  ok: boolean;
  nodeId: string;
  state: RuntimeState;
  lockedNodeId?: string | null;
}

export interface ConfigModel {
  app: { language: string; auto_start: boolean };
  proxy: {
    http_listen: string;
    socks5_listen: string;
    default_action: RuleAction;
    prefer_same_protocol: boolean;
    protocol_fallback_order: string[];
  };
  auth: {
    enable_upstream_auth: boolean;
    auth_failure_threshold: number;
    auth_cooldown_sec: number;
  };
  health_check: {
    interval_sec: number;
    timeout_ms: number;
    concurrency: number;
    enable_auth_handshake_check: boolean;
    ping_enabled: boolean;
    ping_timeout_ms: number;
  };
  switch: {
    failure_threshold: number;
    latency_threshold_ms: number;
    cooldown_sec: number;
    strategy: string;
    adaptive_by_protocol: boolean;
    adaptive_by_auth: boolean;
    auto_switch_enabled: boolean;
    auto_switch_latency_ms: number;
    auto_switch_loss_percent: number;
    auto_switch_check_interval_sec: number;
  };
  source: {
    refresh_interval_min: number;
    github_token: string;
    topic_discovery_enabled: boolean;
    topic_url: string;
    topic_max_pages: number;
    repo_scan_paths: string[];
    request_timeout_ms: number;
    task_timeout_sec: number;
  };
}
