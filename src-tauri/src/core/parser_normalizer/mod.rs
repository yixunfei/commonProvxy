use crate::core::error::AppError;
use crate::core::types::{now_iso, AuthType, NodeStatus, Protocol, ProxyNode};
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use url::Url;

#[derive(Debug, Clone)]
pub struct ParsedCredential {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone)]
pub struct ParsedNode {
    pub node: ProxyNode,
    pub credential: Option<ParsedCredential>,
}

#[derive(Clone, Default)]
pub struct ParserNormalizer;

impl ParserNormalizer {
    pub fn parse_content(
        &self,
        source_id: &str,
        content: &str,
    ) -> Result<Vec<ParsedNode>, AppError> {
        let mut candidates = Vec::new();
        candidates.extend(self.parse_text_lines(source_id, content)?);
        candidates.extend(self.parse_csv(source_id, content)?);
        candidates.extend(self.parse_json(source_id, content)?);
        candidates.extend(self.parse_yaml(source_id, content)?);

        let mut dedup = HashSet::new();
        let mut normalized = Vec::new();
        for candidate in candidates {
            let key = format!(
                "{}:{}:{}:{}:{}",
                protocol_to_key(&candidate.node.protocol),
                candidate.node.ip,
                candidate.node.port,
                auth_to_key(&candidate.node.auth_type),
                candidate.node.username.clone().unwrap_or_default()
            );
            if dedup.insert(key) {
                normalized.push(candidate);
            }
        }
        Ok(normalized)
    }

    fn parse_text_lines(
        &self,
        source_id: &str,
        content: &str,
    ) -> Result<Vec<ParsedNode>, AppError> {
        let uri_re = Regex::new(r"(?i)\b(https?|socks4|socks5)://([^\s]+)")
            .map_err(|e| AppError::ParseFailed(e.to_string()))?;
        let ip_port_re = Regex::new(r"\b(\d{1,3}(?:\.\d{1,3}){3}):(\d{1,5})\b")
            .map_err(|e| AppError::ParseFailed(e.to_string()))?;
        let mut out = Vec::new();
        for line in content.lines() {
            let clean = line.trim();
            if clean.is_empty() {
                continue;
            }
            for cap in uri_re.captures_iter(clean) {
                if let Some(uri) = cap.get(0) {
                    if let Some(parsed) = parse_uri_node(source_id, uri.as_str())? {
                        out.push(parsed);
                    }
                }
            }
            if clean.contains("://") {
                continue;
            }
            for cap in ip_port_re.captures_iter(clean) {
                let ip = cap.get(1).map(|m| m.as_str()).unwrap_or_default();
                let port = cap
                    .get(2)
                    .and_then(|m| m.as_str().parse::<i64>().ok())
                    .unwrap_or(0);
                if is_valid_ipv4(ip) && is_valid_port(port) {
                    out.push(make_node(
                        source_id,
                        ip,
                        port,
                        Protocol::HTTP,
                        AuthType::None,
                        None,
                        None,
                    ));
                }
            }
        }
        Ok(out)
    }

    fn parse_csv(&self, source_id: &str, content: &str) -> Result<Vec<ParsedNode>, AppError> {
        let mut rdr = csv::ReaderBuilder::new()
            .has_headers(true)
            .from_reader(content.as_bytes());
        let headers = match rdr.headers() {
            Ok(h) => h.iter().map(|s| s.to_ascii_lowercase()).collect::<Vec<_>>(),
            Err(_) => return Ok(Vec::new()),
        };
        let idx = build_header_index(&headers);
        if idx.get("ip").is_none() && idx.get("host").is_none() && idx.get("address").is_none() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for record in rdr.records() {
            let record = match record {
                Ok(v) => v,
                Err(_) => continue,
            };
            let ip = pick_by_alias(&record, &idx, &["ip", "host", "server", "address"])
                .unwrap_or_default();
            let port = pick_by_alias(&record, &idx, &["port"])
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0);
            if !is_valid_ipv4(&ip) || !is_valid_port(port) {
                continue;
            }
            let protocol = pick_by_alias(&record, &idx, &["type", "scheme", "protocol"])
                .map(|v| str_to_protocol(v.as_str()))
                .unwrap_or(Protocol::HTTP);
            let username = pick_by_alias(&record, &idx, &["user", "username"]);
            let password = pick_by_alias(&record, &idx, &["pass", "password", "auth"]);
            let auth_type = infer_auth_type(&protocol, username.as_deref(), password.as_deref());
            out.push(make_node(
                source_id, &ip, port, protocol, auth_type, username, password,
            ));
        }
        Ok(out)
    }

    fn parse_json(&self, source_id: &str, content: &str) -> Result<Vec<ParsedNode>, AppError> {
        let value: Value = match serde_json::from_str(content) {
            Ok(v) => v,
            Err(_) => return Ok(Vec::new()),
        };
        let mut out = Vec::new();
        extract_nodes_from_value(source_id, &value, &mut out);
        Ok(out)
    }

    fn parse_yaml(&self, source_id: &str, content: &str) -> Result<Vec<ParsedNode>, AppError> {
        let value: Value = match serde_yaml::from_str(content) {
            Ok(v) => v,
            Err(_) => return Ok(Vec::new()),
        };
        let mut out = Vec::new();
        extract_nodes_from_value(source_id, &value, &mut out);
        Ok(out)
    }
}

fn extract_nodes_from_value(source_id: &str, value: &Value, out: &mut Vec<ParsedNode>) {
    match value {
        Value::Array(arr) => {
            for v in arr {
                extract_nodes_from_value(source_id, v, out);
            }
        }
        Value::Object(map) => {
            let ip = get_map_alias(map, &["ip", "host", "server", "address"]);
            let port = get_map_alias(map, &["port"]).and_then(|v| v.parse::<i64>().ok());
            if let (Some(ip), Some(port)) = (ip, port) {
                if is_valid_ipv4(&ip) && is_valid_port(port) {
                    let protocol = get_map_alias(map, &["type", "scheme", "protocol"])
                        .map(|v| str_to_protocol(v.as_str()))
                        .unwrap_or(Protocol::HTTP);
                    let username = get_map_alias(map, &["user", "username"]);
                    let password = get_map_alias(map, &["pass", "password", "auth"]);
                    let auth_type =
                        infer_auth_type(&protocol, username.as_deref(), password.as_deref());
                    out.push(make_node(
                        source_id, &ip, port, protocol, auth_type, username, password,
                    ));
                }
            }
            for (_, v) in map {
                extract_nodes_from_value(source_id, v, out);
            }
        }
        Value::String(s) => {
            if let Ok(Some(n)) = parse_uri_node(source_id, s) {
                out.push(n);
            }
        }
        _ => {}
    }
}

fn parse_uri_node(source_id: &str, uri: &str) -> Result<Option<ParsedNode>, AppError> {
    let url = match Url::parse(uri) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let host = match url.host_str() {
        Some(v) => v.to_string(),
        None => return Ok(None),
    };
    let port = url.port_or_known_default().unwrap_or(0) as i64;
    if !is_valid_ipv4(&host) || !is_valid_port(port) {
        return Ok(None);
    }
    let protocol = str_to_protocol(url.scheme());
    let username = if url.username().is_empty() {
        None
    } else {
        Some(url.username().to_string())
    };
    let password = url.password().map(|v| v.to_string());
    let auth_type = infer_auth_type(&protocol, username.as_deref(), password.as_deref());
    Ok(Some(make_node(
        source_id, &host, port, protocol, auth_type, username, password,
    )))
}

fn make_node(
    source_id: &str,
    ip: &str,
    port: i64,
    protocol: Protocol,
    auth_type: AuthType,
    username: Option<String>,
    password: Option<String>,
) -> ParsedNode {
    let now = now_iso();
    let id = hash_key(format!(
        "{}:{}:{}:{}:{}",
        protocol_to_key(&protocol),
        ip,
        port,
        auth_to_key(&auth_type),
        username.clone().unwrap_or_default()
    ));
    ParsedNode {
        node: ProxyNode {
            id,
            ip: ip.to_string(),
            port,
            protocol,
            auth_type,
            username: username.clone(),
            password_ref: None,
            anonymity: None,
            country: None,
            capabilities: Some(serde_json::json!({ "source_hint": source_id })),
            status: NodeStatus::NEW,
            score: 0.0,
            last_success_at: None,
            last_failure_at: None,
            first_seen_at: now.clone(),
            last_seen_at: now.clone(),
            created_at: now.clone(),
            updated_at: now,
        },
        credential: match (username, password) {
            (Some(u), Some(p)) if !u.is_empty() => Some(ParsedCredential {
                username: u,
                password: p,
            }),
            _ => None,
        },
    }
}

fn infer_auth_type(
    protocol: &Protocol,
    username: Option<&str>,
    password: Option<&str>,
) -> AuthType {
    match (username, password) {
        (Some(u), Some(p)) if !u.is_empty() && !p.is_empty() => match protocol {
            Protocol::SOCKS5 => AuthType::SocksUserPass,
            _ => AuthType::Basic,
        },
        _ => AuthType::None,
    }
}

fn build_header_index(headers: &[String]) -> HashMap<String, usize> {
    headers
        .iter()
        .enumerate()
        .map(|(i, h)| (h.clone(), i))
        .collect::<HashMap<_, _>>()
}

fn pick_by_alias(
    record: &csv::StringRecord,
    index: &HashMap<String, usize>,
    aliases: &[&str],
) -> Option<String> {
    for alias in aliases {
        if let Some(i) = index.get(*alias) {
            if let Some(v) = record.get(*i) {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

fn get_map_alias(map: &serde_json::Map<String, Value>, aliases: &[&str]) -> Option<String> {
    for alias in aliases {
        if let Some(v) = map.get(*alias) {
            if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            } else if v.is_number() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn is_valid_port(port: i64) -> bool {
    (1..=65535).contains(&port)
}

fn is_valid_ipv4(ip: &str) -> bool {
    ip.parse::<std::net::Ipv4Addr>().is_ok()
}

fn str_to_protocol(s: &str) -> Protocol {
    match s.to_ascii_lowercase().as_str() {
        "https" => Protocol::HTTPS,
        "socks4" => Protocol::SOCKS4,
        "socks5" => Protocol::SOCKS5,
        _ => Protocol::HTTP,
    }
}

fn protocol_to_key(protocol: &Protocol) -> &'static str {
    match protocol {
        Protocol::HTTP => "HTTP",
        Protocol::HTTPS => "HTTPS",
        Protocol::SOCKS4 => "SOCKS4",
        Protocol::SOCKS5 => "SOCKS5",
    }
}

fn auth_to_key(auth: &AuthType) -> &'static str {
    match auth {
        AuthType::None => "none",
        AuthType::Basic => "basic",
        AuthType::SocksUserPass => "socks_userpass",
        AuthType::Unknown => "unknown",
    }
}

fn hash_key(input: String) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input);
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uri_with_auth() {
        let parser = ParserNormalizer::default();
        let content = "http://user:pass@1.2.3.4:8080\nsocks5://foo:bar@5.6.7.8:1080";
        let nodes = parser.parse_content("s1", content).unwrap();
        assert_eq!(nodes.len(), 2);
        assert!(nodes
            .iter()
            .any(|n| n.node.username.as_deref() == Some("user")));
        assert!(nodes
            .iter()
            .any(|n| n.node.username.as_deref() == Some("foo")));
    }

    #[test]
    fn dedup_nodes() {
        let parser = ParserNormalizer::default();
        let content = "1.2.3.4:8080\nhttp://1.2.3.4:8080";
        let nodes = parser.parse_content("s1", content).unwrap();
        assert_eq!(nodes.len(), 1);
    }
}
