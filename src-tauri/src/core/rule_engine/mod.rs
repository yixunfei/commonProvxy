use crate::core::types::{Rule, RuleAction, RuleMatchType, RuleTestResult};
use ipnet::IpNet;
use std::net::IpAddr;
use url::Url;

#[derive(Clone, Default)]
pub struct RuleEngine;

impl RuleEngine {
    pub fn validate_rule(&self, match_type: &RuleMatchType, pattern: &str) -> Result<(), String> {
        let trimmed = pattern.trim();
        if trimmed.is_empty() {
            return Err("pattern is required".to_string());
        }
        let pattern_set = parse_rule_pattern(trimmed);
        if pattern_set.has_except_clause && pattern_set.exclude.is_empty() {
            return Err("except clause requires at least one exception token".to_string());
        }
        if !matches!(match_type, RuleMatchType::Global) && pattern_set.include.is_empty() {
            return Err("non-global rule requires at least one positive pattern".to_string());
        }
        for token in pattern_set.include.iter().chain(pattern_set.exclude.iter()) {
            validate_token(match_type, token)?;
        }
        Ok(())
    }

    pub fn test_rules(
        &self,
        rules: &[Rule],
        input: &str,
        default_action: RuleAction,
    ) -> RuleTestResult {
        let host = extract_host(input);
        let ip = input
            .parse::<IpAddr>()
            .ok()
            .or_else(|| host.parse::<IpAddr>().ok());
        let mut ordered = rules.iter().filter(|r| r.enabled).collect::<Vec<_>>();
        // Always treat global rules as fallback.
        ordered.sort_by_key(|rule| {
            (
                if matches!(rule.match_type, RuleMatchType::Global) {
                    1_i32
                } else {
                    0_i32
                },
                rule.priority,
            )
        });
        for rule in ordered {
            if matches_rule(rule, input, &host, ip) {
                return RuleTestResult {
                    matched_rule: Some(rule.clone()),
                    action: rule.action.clone(),
                };
            }
        }
        RuleTestResult {
            matched_rule: None,
            action: default_action,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct RulePatternSet {
    include: Vec<String>,
    exclude: Vec<String>,
    has_except_clause: bool,
}

fn matches_rule(rule: &Rule, input: &str, host: &str, ip: Option<IpAddr>) -> bool {
    let pattern_set = parse_rule_pattern(rule.pattern.as_str());
    let include_match = if matches!(rule.match_type, RuleMatchType::Global) {
        if pattern_set.include.is_empty() {
            true
        } else {
            pattern_set
                .include
                .iter()
                .any(|token| matches_global_token(token, input, host, ip))
        }
    } else if pattern_set.include.is_empty() {
        false
    } else {
        pattern_set
            .include
            .iter()
            .any(|token| matches_token(&rule.match_type, token, input, host, ip))
    };
    if !include_match {
        return false;
    }
    let excluded = if matches!(rule.match_type, RuleMatchType::Global) {
        pattern_set
            .exclude
            .iter()
            .any(|token| matches_global_token(token, input, host, ip))
    } else {
        pattern_set
            .exclude
            .iter()
            .any(|token| matches_token(&rule.match_type, token, input, host, ip))
    };
    !excluded
}

fn parse_rule_pattern(pattern: &str) -> RulePatternSet {
    let raw = pattern.trim();
    if raw.is_empty() {
        return RulePatternSet::default();
    }
    let mut include_tokens = Vec::new();
    let mut exclude_tokens = Vec::new();
    let mut has_except_clause = false;

    if let Some(marker_pos) = find_except_clause(raw) {
        has_except_clause = true;
        let include_raw = raw[..marker_pos]
            .trim()
            .trim_end_matches([';', ',', '|', ' ']);
        include_tokens.extend(parse_token_list(include_raw));
        let mut except_raw = &raw[marker_pos + "except=".len()..];
        except_raw = except_raw.trim().trim_start_matches([';', ',', '|', ' ']);
        exclude_tokens.extend(parse_token_list(except_raw));
    } else {
        include_tokens.extend(parse_token_list(raw));
    }

    let mut include = Vec::new();
    let mut exclude = Vec::new();
    for token in include_tokens {
        if let Some(neg) = token.strip_prefix('!') {
            let cleaned = neg.trim();
            if !cleaned.is_empty() {
                exclude.push(cleaned.to_string());
            }
        } else {
            include.push(token);
        }
    }
    for token in exclude_tokens {
        if let Some(neg) = token.strip_prefix('!') {
            let cleaned = neg.trim();
            if !cleaned.is_empty() {
                exclude.push(cleaned.to_string());
            }
            continue;
        }
        if !token.trim().is_empty() {
            exclude.push(token);
        }
    }
    RulePatternSet {
        include,
        exclude,
        has_except_clause,
    }
}

fn parse_token_list(raw: &str) -> Vec<String> {
    raw.split(|c| c == ',' || c == '\n' || c == '\r' || c == ';' || c == '|')
        .filter_map(|chunk| normalize_token(chunk))
        .collect::<Vec<_>>()
}

fn normalize_token(token: &str) -> Option<String> {
    let trimmed = token.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn find_except_clause(raw: &str) -> Option<usize> {
    let marker = "except=";
    let lower = raw.to_ascii_lowercase();
    let mut offset = 0usize;
    while let Some(idx) = lower[offset..].find(marker) {
        let marker_pos = offset + idx;
        let boundary_ok = if marker_pos == 0 {
            true
        } else {
            raw[..marker_pos]
                .chars()
                .last()
                .map(is_except_boundary)
                .unwrap_or(false)
        };
        if boundary_ok {
            return Some(marker_pos);
        }
        offset = marker_pos + marker.len();
    }
    None
}

fn is_except_boundary(c: char) -> bool {
    matches!(c, ',' | ';' | '|' | '\n' | '\r' | ' ' | '\t')
}

fn validate_token(match_type: &RuleMatchType, token: &str) -> Result<(), String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err("pattern token must not be empty".to_string());
    }
    if trimmed.to_ascii_lowercase().starts_with("except=") {
        return Err("only one except= clause is supported".to_string());
    }
    match match_type {
        RuleMatchType::Cidr => match trimmed.parse::<IpNet>() {
            Ok(_) => Ok(()),
            Err(_) => Err(format!("invalid cidr token: {trimmed}")),
        },
        RuleMatchType::Global => validate_global_token(trimmed),
        _ => Ok(()),
    }
}

fn validate_global_token(token: &str) -> Result<(), String> {
    let tk = token.trim();
    if tk.is_empty() {
        return Err("global token must not be empty".to_string());
    }
    let lower = tk.to_ascii_lowercase();
    if matches!(lower.as_str(), "*" | "global" | "all") {
        return Ok(());
    }
    if let Some(v) = lower.strip_prefix("keyword:") {
        if v.trim().is_empty() {
            return Err("global token keyword: must include content".to_string());
        }
        return Ok(());
    }
    if let Some(v) = lower.strip_prefix("wildcard:") {
        if v.trim().is_empty() {
            return Err("global token wildcard: must include content".to_string());
        }
        return Ok(());
    }
    if let Some(v) = lower.strip_prefix("domain:") {
        if v.trim().is_empty() {
            return Err("global token domain: must include content".to_string());
        }
        return Ok(());
    }
    if let Some(v) = lower.strip_prefix("cidr:") {
        return match v.parse::<IpNet>() {
            Ok(_) => Ok(()),
            Err(_) => Err(format!("invalid global cidr token: {tk}")),
        };
    }
    if let Some(v) = lower.strip_prefix("ip:") {
        return match v.parse::<IpAddr>() {
            Ok(_) => Ok(()),
            Err(_) => Err(format!("invalid global ip token: {tk}")),
        };
    }
    if lower.contains('/') {
        return match lower.parse::<IpNet>() {
            Ok(_) => Ok(()),
            Err(_) => Err(format!("invalid global cidr token: {tk}")),
        };
    }
    Ok(())
}

fn matches_token(
    match_type: &RuleMatchType,
    token: &str,
    input: &str,
    host: &str,
    ip: Option<IpAddr>,
) -> bool {
    match match_type {
        RuleMatchType::DomainSuffix => matches_domain_suffix(host, token),
        RuleMatchType::Wildcard => matches_wildcard(input, host, token),
        RuleMatchType::Keyword => matches_keyword(input, token),
        RuleMatchType::Cidr => matches_cidr(ip, token),
        RuleMatchType::Global => matches_global_token(token, input, host, ip),
    }
}

fn matches_global_token(token: &str, input: &str, host: &str, ip: Option<IpAddr>) -> bool {
    let tk = token.trim();
    if tk.is_empty() {
        return false;
    }
    let lower = tk.to_ascii_lowercase();
    if matches!(lower.as_str(), "*" | "global" | "all") {
        return true;
    }
    if let Some(v) = lower.strip_prefix("keyword:") {
        return matches_keyword(input, v);
    }
    if let Some(v) = lower.strip_prefix("wildcard:") {
        return matches_wildcard(input, host, v);
    }
    if let Some(v) = lower.strip_prefix("domain:") {
        return matches_domain_suffix(host, v);
    }
    if let Some(v) = lower.strip_prefix("cidr:") {
        return matches_cidr(ip, v);
    }
    if let Some(v) = lower.strip_prefix("ip:") {
        return ip
            .map(|candidate| candidate.to_string().eq_ignore_ascii_case(v))
            .unwrap_or(false);
    }
    if lower.contains('/') && matches_cidr(ip, &lower) {
        return true;
    }
    if lower.contains('*') || lower.contains('?') {
        return matches_wildcard(input, host, &lower);
    }
    if lower.starts_with('.') || lower.starts_with("*.") {
        return matches_domain_suffix(host, &lower);
    }
    if lower.parse::<IpAddr>().is_ok() {
        return ip
            .map(|candidate| candidate.to_string().eq_ignore_ascii_case(lower.as_str()))
            .unwrap_or(false);
    }
    matches_keyword(input, &lower) || matches_keyword(host, &lower)
}

fn matches_domain_suffix(host: &str, token: &str) -> bool {
    let host_l = host.to_ascii_lowercase();
    let mut pattern = token.trim().to_ascii_lowercase();
    if pattern.starts_with("*.") {
        pattern = pattern.trim_start_matches("*.").to_string();
    }
    if pattern.starts_with('.') {
        pattern = pattern.trim_start_matches('.').to_string();
    }
    if pattern.is_empty() {
        return false;
    }
    host_l == pattern || host_l.ends_with(format!(".{pattern}").as_str())
}

fn matches_wildcard(input: &str, host: &str, token: &str) -> bool {
    let host_l = host.to_ascii_lowercase();
    let input_l = input.to_ascii_lowercase();
    let pattern = token.trim().to_ascii_lowercase();
    wildcard_match(&host_l, &pattern) || wildcard_match(&input_l, &pattern)
}

fn matches_keyword(input: &str, token: &str) -> bool {
    input
        .to_ascii_lowercase()
        .contains(token.trim().to_ascii_lowercase().as_str())
}

fn matches_cidr(ip: Option<IpAddr>, token: &str) -> bool {
    let net = match token.trim().parse::<IpNet>() {
        Ok(v) => v,
        Err(_) => return false,
    };
    ip.map(|v| net.contains(&v)).unwrap_or(false)
}

fn extract_host(input: &str) -> String {
    if let Ok(url) = Url::parse(input) {
        if let Some(host) = url.host_str() {
            return host.to_string();
        }
    }
    if let Some((host, _)) = input.rsplit_once(':') {
        return host.trim_matches(|c| c == '[' || c == ']').to_string();
    }
    input
        .split('/')
        .next()
        .unwrap_or(input)
        .trim_matches(|c| c == '[' || c == ']')
        .to_string()
}

fn wildcard_match(text: &str, pattern: &str) -> bool {
    let text_chars: Vec<char> = text.chars().collect();
    let pattern_chars: Vec<char> = pattern.chars().collect();
    let mut ti = 0usize;
    let mut pi = 0usize;
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < text_chars.len() {
        if pi < pattern_chars.len()
            && (pattern_chars[pi] == '?' || pattern_chars[pi] == text_chars[ti])
        {
            ti += 1;
            pi += 1;
            continue;
        }
        if pi < pattern_chars.len() && pattern_chars[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
            continue;
        }
        if let Some(star) = star_idx {
            pi = star + 1;
            match_idx += 1;
            ti = match_idx;
            continue;
        }
        return false;
    }
    while pi < pattern_chars.len() && pattern_chars[pi] == '*' {
        pi += 1;
    }
    pi == pattern_chars.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::{now_iso, Rule};

    fn mk_rule(match_type: RuleMatchType, pattern: &str, action: RuleAction) -> Rule {
        Rule {
            id: "r1".to_string(),
            priority: 1,
            match_type,
            pattern: pattern.to_string(),
            action,
            enabled: true,
            created_at: now_iso(),
            updated_at: now_iso(),
        }
    }

    #[test]
    fn test_domain_suffix_rule() {
        let engine = RuleEngine;
        let rules = vec![mk_rule(
            RuleMatchType::DomainSuffix,
            ".example.com",
            RuleAction::PROXY,
        )];
        let result = engine.test_rules(&rules, "https://api.example.com/a", RuleAction::DIRECT);
        assert_eq!(result.action, RuleAction::PROXY);
    }

    #[test]
    fn test_cidr_rule() {
        let engine = RuleEngine;
        let rules = vec![mk_rule(
            RuleMatchType::Cidr,
            "10.0.0.0/8",
            RuleAction::BLOCK,
        )];
        let result = engine.test_rules(&rules, "10.1.2.3", RuleAction::DIRECT);
        assert_eq!(result.action, RuleAction::BLOCK);
    }

    #[test]
    fn test_wildcard_rule() {
        let engine = RuleEngine;
        let rules = vec![mk_rule(
            RuleMatchType::Wildcard,
            "*.example.com",
            RuleAction::PROXY,
        )];
        let result = engine.test_rules(&rules, "https://api.example.com/a", RuleAction::DIRECT);
        assert_eq!(result.action, RuleAction::PROXY);
    }

    #[test]
    fn test_global_rule() {
        let engine = RuleEngine;
        let rules = vec![mk_rule(RuleMatchType::Global, "*", RuleAction::BLOCK)];
        let result = engine.test_rules(&rules, "https://any-domain.test", RuleAction::DIRECT);
        assert_eq!(result.action, RuleAction::BLOCK);
    }

    #[test]
    fn test_global_rule_as_fallback_after_specific_rule() {
        let engine = RuleEngine;
        let mut global = mk_rule(RuleMatchType::Global, "*", RuleAction::PROXY);
        global.id = "global".to_string();
        global.priority = 1;

        let mut direct = mk_rule(RuleMatchType::Wildcard, "*.example.com", RuleAction::DIRECT);
        direct.id = "direct".to_string();
        direct.priority = 2;

        let result = engine.test_rules(
            &[global, direct],
            "https://api.example.com/a",
            RuleAction::DIRECT,
        );
        assert_eq!(result.action, RuleAction::DIRECT);
        assert_eq!(
            result.matched_rule.as_ref().map(|r| r.id.as_str()),
            Some("direct")
        );
    }

    #[test]
    fn test_global_rule_with_exceptions_clause() {
        let engine = RuleEngine;
        let rules = vec![mk_rule(
            RuleMatchType::Global,
            "*;except=*.example.com,10.0.0.0/8",
            RuleAction::PROXY,
        )];

        let excluded_domain =
            engine.test_rules(&rules, "https://api.example.com/path", RuleAction::DIRECT);
        assert_eq!(excluded_domain.action, RuleAction::DIRECT);

        let excluded_ip = engine.test_rules(&rules, "10.10.1.2", RuleAction::DIRECT);
        assert_eq!(excluded_ip.action, RuleAction::DIRECT);

        let normal = engine.test_rules(&rules, "https://news.ycombinator.com", RuleAction::DIRECT);
        assert_eq!(normal.action, RuleAction::PROXY);
    }

    #[test]
    fn test_wildcard_rule_with_inline_exception() {
        let engine = RuleEngine;
        let rules = vec![mk_rule(
            RuleMatchType::Wildcard,
            "*.example.com,!api.example.com",
            RuleAction::PROXY,
        )];
        let excluded = engine.test_rules(&rules, "https://api.example.com", RuleAction::DIRECT);
        assert_eq!(excluded.action, RuleAction::DIRECT);

        let matched = engine.test_rules(&rules, "https://img.example.com", RuleAction::DIRECT);
        assert_eq!(matched.action, RuleAction::PROXY);
    }

    #[test]
    fn test_parse_rule_pattern_supports_pipe_separator() {
        let parsed = parse_rule_pattern("*.example.com|*.example.org,!api.example.com");
        assert_eq!(parsed.include, vec!["*.example.com", "*.example.org"]);
        assert_eq!(parsed.exclude, vec!["api.example.com"]);
    }

    #[test]
    fn test_except_clause_is_not_detected_inside_token_body() {
        let parsed = parse_rule_pattern("keyword:myexcept=value");
        assert_eq!(parsed.include, vec!["keyword:myexcept=value"]);
        assert!(parsed.exclude.is_empty());
        assert!(!parsed.has_except_clause);
    }

    #[test]
    fn test_validate_rule_rejects_exception_only_non_global_rule() {
        let engine = RuleEngine;
        let error = engine
            .validate_rule(&RuleMatchType::Wildcard, "!api.example.com")
            .expect_err("must reject exception-only wildcard");
        assert!(error.contains("positive pattern"));
    }

    #[test]
    fn test_validate_rule_rejects_empty_except_clause() {
        let engine = RuleEngine;
        let error = engine
            .validate_rule(&RuleMatchType::Global, "*;except=")
            .expect_err("must reject empty except");
        assert!(error.contains("except clause"));
    }

    #[test]
    fn test_validate_rule_rejects_invalid_cidr_token() {
        let engine = RuleEngine;
        let error = engine
            .validate_rule(&RuleMatchType::Cidr, "10.0.0.0")
            .expect_err("must reject invalid cidr token");
        assert!(error.contains("invalid cidr token"));
    }

    #[test]
    fn test_validate_rule_accepts_global_exception_only_clause() {
        let engine = RuleEngine;
        engine
            .validate_rule(&RuleMatchType::Global, "except=*.example.com,10.0.0.0/8")
            .expect("global except-only clause should be valid");
    }
}
