use crate::core::error::AppError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub app: AppSection,
    pub proxy: ProxySection,
    pub auth: AuthSection,
    pub health_check: HealthCheckSection,
    #[serde(rename = "switch", default)]
    pub switch_conf: SwitchSection,
    pub source: SourceSection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSection {
    pub language: String,
    pub auto_start: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxySection {
    pub http_listen: String,
    pub socks5_listen: String,
    pub default_action: String,
    pub prefer_same_protocol: bool,
    pub protocol_fallback_order: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthSection {
    pub enable_upstream_auth: bool,
    pub auth_failure_threshold: u32,
    pub auth_cooldown_sec: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthCheckSection {
    pub interval_sec: u64,
    pub timeout_ms: u64,
    pub concurrency: usize,
    pub enable_auth_handshake_check: bool,
    #[serde(default = "default_true")]
    pub ping_enabled: bool,
    #[serde(default = "default_ping_timeout_ms")]
    pub ping_timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwitchSection {
    pub failure_threshold: u32,
    pub latency_threshold_ms: u64,
    pub cooldown_sec: u64,
    pub strategy: String,
    pub adaptive_by_protocol: bool,
    pub adaptive_by_auth: bool,
    #[serde(default = "default_false")]
    pub auto_switch_enabled: bool,
    #[serde(default = "default_auto_switch_latency_ms")]
    pub auto_switch_latency_ms: u64,
    #[serde(default = "default_auto_switch_loss_percent")]
    pub auto_switch_loss_percent: f64,
    #[serde(default = "default_auto_switch_check_interval_sec")]
    pub auto_switch_check_interval_sec: u64,
}

impl Default for SwitchSection {
    fn default() -> Self {
        Self {
            failure_threshold: 3,
            latency_threshold_ms: 2500,
            cooldown_sec: 20,
            strategy: "highest_score".to_string(),
            adaptive_by_protocol: true,
            adaptive_by_auth: true,
            auto_switch_enabled: false,
            auto_switch_latency_ms: 500,
            auto_switch_loss_percent: 50.0,
            auto_switch_check_interval_sec: 8,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceSection {
    pub refresh_interval_min: u64,
    pub github_token: String,
    pub topic_discovery_enabled: bool,
    pub topic_url: String,
    pub topic_max_pages: usize,
    pub repo_scan_paths: Vec<String>,
    #[serde(default = "default_source_request_timeout_ms")]
    pub request_timeout_ms: u64,
    #[serde(default = "default_source_task_timeout_sec")]
    pub task_timeout_sec: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            app: AppSection {
                language: "zh-CN".to_string(),
                auto_start: false,
            },
            proxy: ProxySection {
                http_listen: "127.0.0.1:7890".to_string(),
                socks5_listen: "127.0.0.1:7891".to_string(),
                default_action: "DIRECT".to_string(),
                prefer_same_protocol: true,
                protocol_fallback_order: vec!["http".to_string(), "socks5".to_string()],
            },
            auth: AuthSection {
                enable_upstream_auth: true,
                auth_failure_threshold: 2,
                auth_cooldown_sec: 300,
            },
            health_check: HealthCheckSection {
                interval_sec: 120,
                timeout_ms: 4000,
                concurrency: 100,
                enable_auth_handshake_check: true,
                ping_enabled: true,
                ping_timeout_ms: 1000,
            },
            switch_conf: SwitchSection {
                ..SwitchSection::default()
            },
            source: SourceSection {
                refresh_interval_min: 30,
                github_token: String::new(),
                topic_discovery_enabled: true,
                topic_url: "https://github.com/topics/freeproxylist".to_string(),
                topic_max_pages: 10,
                repo_scan_paths: vec![
                    "README.md".to_string(),
                    "proxies/".to_string(),
                    "list/".to_string(),
                    "data/".to_string(),
                ],
                request_timeout_ms: 25000,
                task_timeout_sec: 45,
            },
        }
    }
}

pub struct ConfigManager {
    path: PathBuf,
}

impl ConfigManager {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load_or_init(&self) -> Result<AppConfig, AppError> {
        if self.path.exists() {
            let content = fs::read_to_string(&self.path)
                .map_err(|e| AppError::ConfigInvalid(format!("read config failed: {e}")))?;
            let cfg: AppConfig = serde_yaml::from_str(&content)
                .map_err(|e| AppError::ConfigInvalid(format!("yaml parse failed: {e}")))?;
            Self::validate(&cfg)?;
            Ok(cfg)
        } else {
            let cfg = AppConfig::default();
            self.save(&cfg)?;
            Ok(cfg)
        }
    }

    pub fn save(&self, cfg: &AppConfig) -> Result<(), AppError> {
        Self::validate(cfg)?;
        let serialized = serde_yaml::to_string(cfg)
            .map_err(|e| AppError::ConfigInvalid(format!("yaml serialize failed: {e}")))?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| AppError::ConfigInvalid(e.to_string()))?;
        }
        fs::write(&self.path, serialized).map_err(|e| AppError::ConfigInvalid(e.to_string()))?;
        Ok(())
    }

    pub fn update_with_patch(&self, cfg: &mut AppConfig, patch: Value) -> Result<(), AppError> {
        let mut origin = serde_json::to_value(cfg.clone())
            .map_err(|e| AppError::ConfigInvalid(e.to_string()))?;
        merge_json(&mut origin, patch);
        let merged: AppConfig =
            serde_json::from_value(origin).map_err(|e| AppError::ConfigInvalid(e.to_string()))?;
        Self::validate(&merged)?;
        *cfg = merged;
        self.save(cfg)?;
        Ok(())
    }

    pub fn export_config(&self, cfg: &AppConfig, format: &str) -> Result<String, AppError> {
        match format {
            "yaml" => serde_yaml::to_string(cfg)
                .map_err(|e| AppError::ConfigInvalid(format!("yaml export failed: {e}"))),
            "json" => serde_json::to_string_pretty(cfg)
                .map_err(|e| AppError::ConfigInvalid(format!("json export failed: {e}"))),
            _ => Err(AppError::ConfigInvalid(
                "unsupported export format".to_string(),
            )),
        }
    }

    pub fn import_config(&self, content: &str) -> Result<AppConfig, AppError> {
        let as_yaml = serde_yaml::from_str::<AppConfig>(content);
        let cfg = match as_yaml {
            Ok(v) => v,
            Err(_) => serde_json::from_str::<AppConfig>(content)
                .map_err(|e| AppError::ConfigInvalid(format!("import parse failed: {e}")))?,
        };
        Self::validate(&cfg)?;
        self.save(&cfg)?;
        Ok(cfg)
    }

    fn validate(cfg: &AppConfig) -> Result<(), AppError> {
        if cfg.health_check.timeout_ms < 100 {
            return Err(AppError::ConfigInvalid(
                "health_check.timeout_ms must >= 100".to_string(),
            ));
        }
        if cfg.source.topic_max_pages == 0 {
            return Err(AppError::ConfigInvalid(
                "source.topic_max_pages must > 0".to_string(),
            ));
        }
        if !cfg.proxy.http_listen.contains(':') || !cfg.proxy.socks5_listen.contains(':') {
            return Err(AppError::ConfigInvalid(
                "proxy listen address must be host:port".to_string(),
            ));
        }
        if cfg.source.request_timeout_ms < 1000 {
            return Err(AppError::ConfigInvalid(
                "source.request_timeout_ms must >= 1000".to_string(),
            ));
        }
        if cfg.source.task_timeout_sec == 0 {
            return Err(AppError::ConfigInvalid(
                "source.task_timeout_sec must > 0".to_string(),
            ));
        }
        if cfg.switch_conf.auto_switch_latency_ms < 50 {
            return Err(AppError::ConfigInvalid(
                "switch.auto_switch_latency_ms must >= 50".to_string(),
            ));
        }
        if !(0.0..=100.0).contains(&cfg.switch_conf.auto_switch_loss_percent) {
            return Err(AppError::ConfigInvalid(
                "switch.auto_switch_loss_percent must be in [0,100]".to_string(),
            ));
        }
        if cfg.switch_conf.auto_switch_check_interval_sec == 0 {
            return Err(AppError::ConfigInvalid(
                "switch.auto_switch_check_interval_sec must > 0".to_string(),
            ));
        }
        Ok(())
    }
}

fn merge_json(base: &mut Value, patch: Value) {
    match (base, patch) {
        (Value::Object(base_obj), Value::Object(patch_obj)) => {
            for (k, v) in patch_obj {
                merge_json(base_obj.entry(k).or_insert(Value::Null), v);
            }
        }
        (base_slot, patch_value) => {
            *base_slot = patch_value;
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_false() -> bool {
    false
}

fn default_ping_timeout_ms() -> u64 {
    1000
}

fn default_auto_switch_latency_ms() -> u64 {
    500
}

fn default_auto_switch_loss_percent() -> f64 {
    50.0
}

fn default_auto_switch_check_interval_sec() -> u64 {
    8
}

fn default_source_request_timeout_ms() -> u64 {
    25000
}

fn default_source_task_timeout_sec() -> u64 {
    45
}
