use crate::core::error::AppError;
use crate::core::types::{
    now_iso, AuthType, HealthCheckRecord, NodeFilterInput, NodeSortInput, NodeStatus, PageInput,
    Paged, Protocol, ProxyNode, Rule, RuleAction, RuleMatchType, RuntimeEventPayload, Source,
    SourceType,
};
use rusqlite::{params, Connection, OptionalExtension, ToSql};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration as StdDuration;

#[derive(Clone)]
pub struct Storage {
    db_path: PathBuf,
}

impl Storage {
    pub fn new(db_path: PathBuf) -> Result<Self, AppError> {
        let this = Self { db_path };
        this.init_schema()?;
        Ok(this)
    }

    fn open_conn(&self) -> Result<Connection, AppError> {
        let conn = Connection::open(&self.db_path)
            .map_err(|e| AppError::RuntimeFatal(format!("open sqlite failed: {e}")))?;
        conn.busy_timeout(StdDuration::from_secs(5))
            .map_err(|e| AppError::RuntimeFatal(format!("set sqlite busy timeout failed: {e}")))?;
        Ok(conn)
    }

    pub fn init_schema(&self) -> Result<(), AppError> {
        let conn = self.open_conn()?;
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS sources (
              id TEXT PRIMARY KEY,
              name TEXT NOT NULL,
              type TEXT NOT NULL,
              url TEXT NOT NULL,
              repo_full_name TEXT NULL,
              file_path TEXT NULL,
              enabled INTEGER NOT NULL,
              last_fetch_at TEXT NULL,
              last_status TEXT NULL,
              created_at TEXT NOT NULL,
              updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS proxy_nodes (
              id TEXT PRIMARY KEY,
              ip TEXT NOT NULL,
              port INTEGER NOT NULL,
              protocol TEXT NOT NULL,
              auth_type TEXT NOT NULL,
              username TEXT NULL,
              password_ref TEXT NULL,
              anonymity TEXT NULL,
              country TEXT NULL,
              capabilities TEXT NULL,
              status TEXT NOT NULL,
              score REAL NOT NULL,
              last_success_at TEXT NULL,
              last_failure_at TEXT NULL,
              first_seen_at TEXT NOT NULL,
              last_seen_at TEXT NOT NULL,
              created_at TEXT NOT NULL,
              updated_at TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_nodes_unique ON proxy_nodes(protocol, ip, port, auth_type, username);
            CREATE INDEX IF NOT EXISTS idx_nodes_status_score ON proxy_nodes(status, score DESC);
            CREATE TABLE IF NOT EXISTS node_sources (
              node_id TEXT NOT NULL,
              source_id TEXT NOT NULL,
              first_seen_at TEXT NOT NULL,
              last_seen_at TEXT NOT NULL,
              PRIMARY KEY (node_id, source_id)
            );
            CREATE TABLE IF NOT EXISTS health_checks (
              id TEXT PRIMARY KEY,
              node_id TEXT NOT NULL,
              check_type TEXT NOT NULL,
              success INTEGER NOT NULL,
              latency_ms INTEGER NULL,
              error_code TEXT NULL,
              checked_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_health_node_time ON health_checks(node_id, checked_at DESC);
            CREATE TABLE IF NOT EXISTS rules (
              id TEXT PRIMARY KEY,
              priority INTEGER NOT NULL,
              match_type TEXT NOT NULL,
              pattern TEXT NOT NULL,
              action TEXT NOT NULL,
              enabled INTEGER NOT NULL,
              created_at TEXT NOT NULL,
              updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS runtime_events (
              id TEXT PRIMARY KEY,
              event_type TEXT NOT NULL,
              level TEXT NOT NULL,
              payload TEXT NOT NULL,
              created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_events_time ON runtime_events(created_at DESC);
            CREATE TABLE IF NOT EXISTS node_credentials (
              id TEXT PRIMARY KEY,
              node_id TEXT NOT NULL,
              cipher_text TEXT NOT NULL,
              cipher_algo TEXT NOT NULL,
              created_at TEXT NOT NULL,
              updated_at TEXT NOT NULL
            );
            "#,
        )
        .map_err(|e| AppError::RuntimeFatal(format!("init schema failed: {e}")))?;
        Ok(())
    }

    pub fn upsert_source(&self, source: &Source) -> Result<(), AppError> {
        let conn = self.open_conn()?;
        conn.execute(
            r#"
            INSERT INTO sources (id,name,type,url,repo_full_name,file_path,enabled,last_fetch_at,last_status,created_at,updated_at)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
            ON CONFLICT(id) DO UPDATE SET
              name=excluded.name,
              type=excluded.type,
              url=excluded.url,
              repo_full_name=excluded.repo_full_name,
              file_path=excluded.file_path,
              enabled=excluded.enabled,
              last_fetch_at=excluded.last_fetch_at,
              last_status=excluded.last_status,
              updated_at=excluded.updated_at
            "#,
            params![
                source.id,
                source.name,
                source_type_to_str(&source.source_type),
                source.url,
                source.repo_full_name,
                source.file_path,
                bool_to_int(source.enabled),
                source.last_fetch_at,
                source.last_status,
                source.created_at,
                source.updated_at
            ],
        )
        .map_err(|e| AppError::RuntimeFatal(format!("upsert source failed: {e}")))?;
        Ok(())
    }

    pub fn list_sources(&self) -> Result<Vec<Source>, AppError> {
        let conn = self.open_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id,name,type,url,repo_full_name,file_path,enabled,last_fetch_at,last_status,created_at,updated_at
                 FROM sources ORDER BY updated_at DESC",
            )
            .map_err(|e| AppError::RuntimeFatal(format!("prepare list sources failed: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Source {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    source_type: str_to_source_type(row.get::<_, String>(2)?.as_str()),
                    url: row.get(3)?,
                    repo_full_name: row.get(4)?,
                    file_path: row.get(5)?,
                    enabled: row.get::<_, i64>(6)? > 0,
                    last_fetch_at: row.get(7)?,
                    last_status: row.get(8)?,
                    created_at: row.get(9)?,
                    updated_at: row.get(10)?,
                    node_count: None,
                    up_count: None,
                })
            })
            .map_err(|e| AppError::RuntimeFatal(format!("query list sources failed: {e}")))?;
        let mut result = Vec::new();
        for row in rows {
            result.push(
                row.map_err(|e| AppError::RuntimeFatal(format!("read source row failed: {e}")))?,
            );
        }
        Ok(result)
    }

    pub fn update_source_status(&self, source_id: &str, status: &str) -> Result<(), AppError> {
        let conn = self.open_conn()?;
        conn.execute(
            "UPDATE sources SET last_status=?1,last_fetch_at=?2,updated_at=?3 WHERE id=?4",
            params![status, now_iso(), now_iso(), source_id],
        )
        .map_err(|e| AppError::RuntimeFatal(format!("update source status failed: {e}")))?;
        Ok(())
    }

    pub fn source_node_stats(&self) -> Result<HashMap<String, (i64, i64)>, AppError> {
        let conn = self.open_conn()?;
        let mut stmt = conn
            .prepare(
                r#"
                SELECT ns.source_id,
                       COUNT(1) as node_count,
                       SUM(CASE WHEN pn.status='UP' THEN 1 ELSE 0 END) as up_count
                FROM node_sources ns
                JOIN proxy_nodes pn ON pn.id = ns.node_id
                GROUP BY ns.source_id
                "#,
            )
            .map_err(|e| {
                AppError::RuntimeFatal(format!("prepare source node stats failed: {e}"))
            })?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| AppError::RuntimeFatal(format!("query source node stats failed: {e}")))?;
        let mut stats = HashMap::new();
        for row in rows {
            let (source_id, node_count, up_count) = row.map_err(|e| {
                AppError::RuntimeFatal(format!("read source node stats row failed: {e}"))
            })?;
            stats.insert(source_id, (node_count, up_count));
        }
        Ok(stats)
    }

    pub fn delete_source(&self, source_id: &str) -> Result<(), AppError> {
        let mut conn = self.open_conn()?;
        let tx = conn
            .transaction()
            .map_err(|e| AppError::RuntimeFatal(format!("begin tx failed: {e}")))?;
        tx.execute(
            "DELETE FROM node_sources WHERE source_id=?1",
            params![source_id],
        )
        .map_err(|e| AppError::RuntimeFatal(format!("delete node source links failed: {e}")))?;
        tx.execute("DELETE FROM sources WHERE id=?1", params![source_id])
            .map_err(|e| AppError::RuntimeFatal(format!("delete source failed: {e}")))?;
        tx.commit()
            .map_err(|e| AppError::RuntimeFatal(format!("commit tx failed: {e}")))?;
        Ok(())
    }

    pub fn delete_orphan_nodes(&self) -> Result<i64, AppError> {
        let conn = self.open_conn()?;
        let removed = conn
            .execute(
                r#"
                DELETE FROM proxy_nodes
                WHERE id NOT IN (SELECT DISTINCT node_id FROM node_sources)
                "#,
                [],
            )
            .map_err(|e| AppError::RuntimeFatal(format!("delete orphan nodes failed: {e}")))?
            as i64;
        conn.execute(
            r#"
            DELETE FROM health_checks
            WHERE node_id NOT IN (SELECT id FROM proxy_nodes)
            "#,
            [],
        )
        .map_err(|e| AppError::RuntimeFatal(format!("delete orphan health checks failed: {e}")))?;
        conn.execute(
            r#"
            DELETE FROM node_credentials
            WHERE node_id NOT IN (SELECT id FROM proxy_nodes)
            "#,
            [],
        )
        .map_err(|e| AppError::RuntimeFatal(format!("delete orphan credentials failed: {e}")))?;
        Ok(removed)
    }

    pub fn list_nodes_by_source(
        &self,
        source_id: &str,
        only_available: bool,
    ) -> Result<Vec<ProxyNode>, AppError> {
        let conn = self.open_conn()?;
        let sql = if only_available {
            r#"
            SELECT pn.id,pn.ip,pn.port,pn.protocol,pn.auth_type,pn.username,pn.password_ref,pn.anonymity,pn.country,pn.capabilities,pn.status,pn.score,pn.last_success_at,pn.last_failure_at,pn.first_seen_at,pn.last_seen_at,pn.created_at,pn.updated_at
            FROM proxy_nodes pn
            JOIN node_sources ns ON ns.node_id = pn.id
            WHERE ns.source_id=?1 AND pn.status IN ('UP','NEW')
            ORDER BY pn.score DESC, pn.updated_at DESC
            "#
        } else {
            r#"
            SELECT pn.id,pn.ip,pn.port,pn.protocol,pn.auth_type,pn.username,pn.password_ref,pn.anonymity,pn.country,pn.capabilities,pn.status,pn.score,pn.last_success_at,pn.last_failure_at,pn.first_seen_at,pn.last_seen_at,pn.created_at,pn.updated_at
            FROM proxy_nodes pn
            JOIN node_sources ns ON ns.node_id = pn.id
            WHERE ns.source_id=?1
            ORDER BY pn.score DESC, pn.updated_at DESC
            "#
        };
        let mut stmt = conn.prepare(sql).map_err(|e| {
            AppError::RuntimeFatal(format!("prepare list nodes by source failed: {e}"))
        })?;
        let rows = stmt.query_map([source_id], row_to_node).map_err(|e| {
            AppError::RuntimeFatal(format!("query list nodes by source failed: {e}"))
        })?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row.map_err(|e| {
                AppError::RuntimeFatal(format!("read list nodes by source row failed: {e}"))
            })?);
        }
        Ok(items)
    }

    pub fn upsert_node(&self, node: &ProxyNode) -> Result<(), AppError> {
        let conn = self.open_conn()?;
        conn.execute(
            r#"
            INSERT INTO proxy_nodes (id,ip,port,protocol,auth_type,username,password_ref,anonymity,country,capabilities,status,score,last_success_at,last_failure_at,first_seen_at,last_seen_at,created_at,updated_at)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)
            ON CONFLICT(id) DO UPDATE SET
              ip=excluded.ip,
              port=excluded.port,
              protocol=excluded.protocol,
              auth_type=excluded.auth_type,
              username=excluded.username,
              anonymity=excluded.anonymity,
              country=excluded.country,
              capabilities=excluded.capabilities,
              score=excluded.score,
              status=excluded.status,
              password_ref=COALESCE(excluded.password_ref, proxy_nodes.password_ref),
              last_success_at=excluded.last_success_at,
              last_failure_at=excluded.last_failure_at,
              last_seen_at=excluded.last_seen_at,
              updated_at=excluded.updated_at
            "#,
            params![
                node.id,
                node.ip,
                node.port,
                protocol_to_str(&node.protocol),
                auth_type_to_str(&node.auth_type),
                node.username,
                node.password_ref,
                node.anonymity,
                node.country,
                node.capabilities.as_ref().map(|v| v.to_string()),
                node_status_to_str(&node.status),
                node.score,
                node.last_success_at,
                node.last_failure_at,
                node.first_seen_at,
                node.last_seen_at,
                node.created_at,
                node.updated_at
            ],
        )
        .map_err(|e| AppError::RuntimeFatal(format!("upsert node failed: {e}")))?;
        Ok(())
    }

    pub fn link_node_source(&self, node_id: &str, source_id: &str) -> Result<(), AppError> {
        let conn = self.open_conn()?;
        let now = now_iso();
        conn.execute(
            r#"
            INSERT INTO node_sources(node_id,source_id,first_seen_at,last_seen_at)
            VALUES (?1,?2,?3,?4)
            ON CONFLICT(node_id,source_id) DO UPDATE SET last_seen_at=excluded.last_seen_at
            "#,
            params![node_id, source_id, now, now],
        )
        .map_err(|e| AppError::RuntimeFatal(format!("link node source failed: {e}")))?;
        Ok(())
    }

    pub fn list_nodes(
        &self,
        filter: Option<NodeFilterInput>,
        sort: Option<NodeSortInput>,
        page: Option<PageInput>,
    ) -> Result<Paged<ProxyNode>, AppError> {
        let conn = self.open_conn()?;
        let mut where_parts: Vec<String> = Vec::new();
        let mut params_vec: Vec<Box<dyn ToSql>> = Vec::new();
        if let Some(f) = filter {
            if let Some(protocol) = f.protocol {
                where_parts.push("protocol = ?".to_string());
                params_vec.push(Box::new(protocol_to_str(&protocol)));
            }
            if let Some(status) = f.status {
                where_parts.push("status = ?".to_string());
                params_vec.push(Box::new(node_status_to_str(&status)));
            }
        }
        let where_sql = if where_parts.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", where_parts.join(" AND "))
        };
        let sort_by = sort
            .as_ref()
            .and_then(|s| s.by.clone())
            .unwrap_or_else(|| "score".to_string());
        let order = sort
            .as_ref()
            .and_then(|s| s.order.clone())
            .unwrap_or_else(|| "desc".to_string());
        let order_sql = match (sort_by.as_str(), order.to_lowercase().as_str()) {
            ("score", "asc") => " ORDER BY score ASC",
            ("updated_at", "asc") => " ORDER BY updated_at ASC",
            ("updated_at", _) => " ORDER BY updated_at DESC",
            (_, "asc") => " ORDER BY score ASC",
            _ => " ORDER BY score DESC",
        };
        let page_no = page.as_ref().and_then(|p| p.page).unwrap_or(1).max(1);
        let page_size = page
            .as_ref()
            .and_then(|p| p.page_size)
            .unwrap_or(100)
            .clamp(1, 500);
        let offset = (page_no - 1) * page_size;
        let count_sql = format!("SELECT COUNT(*) FROM proxy_nodes{}", where_sql);
        let mut count_stmt = conn
            .prepare(&count_sql)
            .map_err(|e| AppError::RuntimeFatal(format!("prepare count nodes failed: {e}")))?;
        let count_params: Vec<&dyn ToSql> = params_vec
            .iter()
            .map(|p| p.as_ref() as &dyn ToSql)
            .collect();
        let total: i64 = count_stmt
            .query_row(&count_params[..], |row| row.get(0))
            .map_err(|e| AppError::RuntimeFatal(format!("count nodes failed: {e}")))?;
        let mut sql = format!(
            "SELECT id,ip,port,protocol,auth_type,username,password_ref,anonymity,country,capabilities,status,score,last_success_at,last_failure_at,first_seen_at,last_seen_at,created_at,updated_at FROM proxy_nodes{}{} LIMIT ? OFFSET ?",
            where_sql, order_sql
        );
        if sql.is_empty() {
            sql = String::new();
        }
        params_vec.push(Box::new(page_size));
        params_vec.push(Box::new(offset));
        let query_params: Vec<&dyn ToSql> = params_vec
            .iter()
            .map(|p| p.as_ref() as &dyn ToSql)
            .collect();
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| AppError::RuntimeFatal(format!("prepare list nodes failed: {e}")))?;
        let rows = stmt
            .query_map(&query_params[..], |row| row_to_node(row))
            .map_err(|e| AppError::RuntimeFatal(format!("query list nodes failed: {e}")))?;
        let mut items = Vec::new();
        for row in rows {
            items.push(
                row.map_err(|e| AppError::RuntimeFatal(format!("read node row failed: {e}")))?,
            );
        }
        Ok(Paged { items, total })
    }

    pub fn get_node(&self, node_id: &str) -> Result<Option<ProxyNode>, AppError> {
        let conn = self.open_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id,ip,port,protocol,auth_type,username,password_ref,anonymity,country,capabilities,status,score,last_success_at,last_failure_at,first_seen_at,last_seen_at,created_at,updated_at FROM proxy_nodes WHERE id=?1",
            )
            .map_err(|e| AppError::RuntimeFatal(format!("prepare get node failed: {e}")))?;
        let node = stmt
            .query_row([node_id], row_to_node)
            .optional()
            .map_err(|e| AppError::RuntimeFatal(format!("query get node failed: {e}")))?;
        Ok(node)
    }

    pub fn list_all_nodes(&self) -> Result<Vec<ProxyNode>, AppError> {
        self.list_nodes(
            None,
            None,
            Some(PageInput {
                page: Some(1),
                page_size: Some(5000),
            }),
        )
        .map(|p| p.items)
    }

    pub fn save_health_check(&self, record: &HealthCheckRecord) -> Result<(), AppError> {
        let conn = self.open_conn()?;
        conn.execute(
            "INSERT INTO health_checks(id,node_id,check_type,success,latency_ms,error_code,checked_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                record.id,
                record.node_id,
                record.check_type,
                bool_to_int(record.success),
                record.latency_ms,
                record.error_code,
                record.checked_at
            ],
        )
        .map_err(|e| AppError::RuntimeFatal(format!("save health check failed: {e}")))?;
        Ok(())
    }

    pub fn recent_health_stats(
        &self,
        node_id: &str,
    ) -> Result<(f64, Option<i64>, Option<i64>), AppError> {
        let conn = self.open_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT success,latency_ms,checked_at FROM health_checks WHERE node_id=?1 ORDER BY checked_at DESC LIMIT 100",
            )
            .map_err(|e| AppError::RuntimeFatal(format!("prepare health stats failed: {e}")))?;
        let rows = stmt
            .query_map([node_id], |row| {
                let success = row.get::<_, i64>(0)? > 0;
                let latency = row.get::<_, Option<i64>>(1)?;
                let checked_at = row.get::<_, String>(2)?;
                Ok((success, latency, checked_at))
            })
            .map_err(|e| AppError::RuntimeFatal(format!("query health stats failed: {e}")))?;
        let mut total = 0_f64;
        let mut success = 0_f64;
        let mut latency_sum = 0_i64;
        let mut latency_count = 0_i64;
        let mut freshest: Option<i64> = None;
        let now = chrono::Utc::now();
        for row in rows {
            let (ok, latency, checked_at) =
                row.map_err(|e| AppError::RuntimeFatal(format!("health row failed: {e}")))?;
            total += 1.0;
            if ok {
                success += 1.0;
            }
            if let Some(lat) = latency {
                latency_sum += lat;
                latency_count += 1;
            }
            if freshest.is_none() {
                if let Ok(ts) = chrono::DateTime::parse_from_rfc3339(&checked_at) {
                    freshest = Some((now - ts.with_timezone(&chrono::Utc)).num_seconds());
                }
            }
        }
        let success_rate = if total > 0.0 {
            (success / total) * 100.0
        } else {
            0.0
        };
        let avg_latency = if latency_count > 0 {
            Some(latency_sum / latency_count)
        } else {
            None
        };
        Ok((success_rate, avg_latency, freshest))
    }

    pub fn save_rule(&self, mut rule: Rule) -> Result<String, AppError> {
        let conn = self.open_conn()?;
        if rule.id.is_empty() {
            rule.id = uuid::Uuid::new_v4().to_string();
            let max_priority: i64 = conn
                .query_row("SELECT COALESCE(MAX(priority),0) FROM rules", [], |row| {
                    row.get(0)
                })
                .map_err(|e| AppError::RuntimeFatal(format!("get max priority failed: {e}")))?;
            rule.priority = max_priority + 1;
            let now = now_iso();
            rule.created_at = now.clone();
            rule.updated_at = now;
            conn.execute(
                "INSERT INTO rules(id,priority,match_type,pattern,action,enabled,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    rule.id,
                    rule.priority,
                    rule_match_to_str(&rule.match_type),
                    rule.pattern,
                    rule_action_to_str(&rule.action),
                    bool_to_int(rule.enabled),
                    rule.created_at,
                    rule.updated_at
                ],
            )
            .map_err(|e| AppError::RuntimeFatal(format!("insert rule failed: {e}")))?;
        } else {
            rule.updated_at = now_iso();
            conn.execute(
                "UPDATE rules SET match_type=?1,pattern=?2,action=?3,enabled=?4,updated_at=?5 WHERE id=?6",
                params![
                    rule_match_to_str(&rule.match_type),
                    rule.pattern,
                    rule_action_to_str(&rule.action),
                    bool_to_int(rule.enabled),
                    rule.updated_at,
                    rule.id
                ],
            )
            .map_err(|e| AppError::RuntimeFatal(format!("update rule failed: {e}")))?;
        }
        Ok(rule.id)
    }

    pub fn list_rules(&self) -> Result<Vec<Rule>, AppError> {
        let conn = self.open_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id,priority,match_type,pattern,action,enabled,created_at,updated_at FROM rules ORDER BY priority ASC",
            )
            .map_err(|e| AppError::RuntimeFatal(format!("prepare list rules failed: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Rule {
                    id: row.get(0)?,
                    priority: row.get(1)?,
                    match_type: str_to_rule_match(row.get::<_, String>(2)?.as_str()),
                    pattern: row.get(3)?,
                    action: str_to_rule_action(row.get::<_, String>(4)?.as_str()),
                    enabled: row.get::<_, i64>(5)? > 0,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                })
            })
            .map_err(|e| AppError::RuntimeFatal(format!("query list rules failed: {e}")))?;
        let mut items = Vec::new();
        for row in rows {
            items.push(
                row.map_err(|e| AppError::RuntimeFatal(format!("read rule row failed: {e}")))?,
            );
        }
        Ok(items)
    }

    pub fn reorder_rules(&self, ids: &[String]) -> Result<(), AppError> {
        let mut conn = self.open_conn()?;
        let tx = conn
            .transaction()
            .map_err(|e| AppError::RuntimeFatal(format!("begin tx failed: {e}")))?;
        for (i, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE rules SET priority=?1,updated_at=?2 WHERE id=?3",
                params![i as i64 + 1, now_iso(), id],
            )
            .map_err(|e| AppError::RuntimeFatal(format!("reorder rule failed: {e}")))?;
        }
        tx.commit()
            .map_err(|e| AppError::RuntimeFatal(format!("commit tx failed: {e}")))?;
        Ok(())
    }

    pub fn add_event(&self, event: &RuntimeEventPayload) -> Result<(), AppError> {
        let conn = self.open_conn()?;
        conn.execute(
            "INSERT INTO runtime_events(id,event_type,level,payload,created_at) VALUES (?1,?2,?3,?4,?5)",
            params![
                event.id,
                event.event_type,
                event.level,
                event.payload.to_string(),
                event.created_at
            ],
        )
        .map_err(|e| AppError::RuntimeFatal(format!("add event failed: {e}")))?;
        Ok(())
    }

    pub fn list_events(
        &self,
        event_type: Option<String>,
        level: Option<String>,
        page: Option<PageInput>,
    ) -> Result<Paged<RuntimeEventPayload>, AppError> {
        let conn = self.open_conn()?;
        let mut where_parts = Vec::new();
        let mut params_vec: Vec<Box<dyn ToSql>> = Vec::new();
        if let Some(event_type) = event_type {
            where_parts.push("event_type=?".to_string());
            params_vec.push(Box::new(event_type));
        }
        if let Some(level) = level {
            where_parts.push("level=?".to_string());
            params_vec.push(Box::new(level));
        }
        let where_sql = if where_parts.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", where_parts.join(" AND "))
        };
        let page_no = page.as_ref().and_then(|p| p.page).unwrap_or(1).max(1);
        let page_size = page
            .as_ref()
            .and_then(|p| p.page_size)
            .unwrap_or(100)
            .clamp(1, 500);
        let offset = (page_no - 1) * page_size;
        let count_sql = format!("SELECT COUNT(*) FROM runtime_events{}", where_sql);
        let count_params: Vec<&dyn ToSql> = params_vec
            .iter()
            .map(|p| p.as_ref() as &dyn ToSql)
            .collect();
        let total: i64 = conn
            .query_row(&count_sql, &count_params[..], |row| row.get(0))
            .map_err(|e| AppError::RuntimeFatal(format!("count events failed: {e}")))?;
        let sql = format!(
            "SELECT id,event_type,level,payload,created_at FROM runtime_events{} ORDER BY created_at DESC LIMIT ? OFFSET ?",
            where_sql
        );
        params_vec.push(Box::new(page_size));
        params_vec.push(Box::new(offset));
        let query_params: Vec<&dyn ToSql> = params_vec
            .iter()
            .map(|p| p.as_ref() as &dyn ToSql)
            .collect();
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| AppError::RuntimeFatal(format!("prepare list events failed: {e}")))?;
        let rows = stmt
            .query_map(&query_params[..], |row| {
                let payload_text: String = row.get(3)?;
                let payload: Value = serde_json::from_str(&payload_text).unwrap_or(Value::Null);
                Ok(RuntimeEventPayload {
                    id: row.get(0)?,
                    event_type: row.get(1)?,
                    level: row.get(2)?,
                    payload,
                    created_at: row.get(4)?,
                })
            })
            .map_err(|e| AppError::RuntimeFatal(format!("query list events failed: {e}")))?;
        let mut items = Vec::new();
        for row in rows {
            items.push(
                row.map_err(|e| AppError::RuntimeFatal(format!("read event row failed: {e}")))?,
            );
        }
        Ok(Paged { items, total })
    }

    pub fn clear_events(&self) -> Result<i64, AppError> {
        let conn = self.open_conn()?;
        let deleted = conn
            .execute("DELETE FROM runtime_events", [])
            .map_err(|e| AppError::RuntimeFatal(format!("clear events failed: {e}")))?;
        Ok(deleted as i64)
    }

    pub fn save_credential(
        &self,
        node_id: &str,
        cipher_text: &str,
        cipher_algo: &str,
    ) -> Result<String, AppError> {
        let conn = self.open_conn()?;
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_iso();
        conn.execute(
            "INSERT INTO node_credentials(id,node_id,cipher_text,cipher_algo,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,?6)",
            params![id, node_id, cipher_text, cipher_algo, now, now],
        )
        .map_err(|e| AppError::RuntimeFatal(format!("save credential failed: {e}")))?;
        Ok(id)
    }

    pub fn latest_credential_for_node(
        &self,
        node_id: &str,
    ) -> Result<Option<(String, String)>, AppError> {
        let conn = self.open_conn()?;
        let row = conn
            .query_row(
                "SELECT cipher_text,cipher_algo FROM node_credentials WHERE node_id=?1 ORDER BY updated_at DESC LIMIT 1",
                [node_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| AppError::RuntimeFatal(format!("get credential failed: {e}")))?;
        Ok(row)
    }
}

fn row_to_node(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProxyNode> {
    let cap_text: Option<String> = row.get(9)?;
    let capabilities = cap_text.and_then(|v| serde_json::from_str::<Value>(&v).ok());
    Ok(ProxyNode {
        id: row.get(0)?,
        ip: row.get(1)?,
        port: row.get(2)?,
        protocol: str_to_protocol(row.get::<_, String>(3)?.as_str()),
        auth_type: str_to_auth_type(row.get::<_, String>(4)?.as_str()),
        username: row.get(5)?,
        password_ref: row.get(6)?,
        anonymity: row.get(7)?,
        country: row.get(8)?,
        capabilities,
        status: str_to_node_status(row.get::<_, String>(10)?.as_str()),
        score: row.get(11)?,
        last_success_at: row.get(12)?,
        last_failure_at: row.get(13)?,
        first_seen_at: row.get(14)?,
        last_seen_at: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
    })
}

fn bool_to_int(v: bool) -> i64 {
    if v {
        1
    } else {
        0
    }
}

pub fn protocol_to_str(protocol: &Protocol) -> &'static str {
    match protocol {
        Protocol::HTTP => "HTTP",
        Protocol::HTTPS => "HTTPS",
        Protocol::SOCKS4 => "SOCKS4",
        Protocol::SOCKS5 => "SOCKS5",
    }
}

pub fn str_to_protocol(value: &str) -> Protocol {
    match value.to_ascii_uppercase().as_str() {
        "HTTPS" => Protocol::HTTPS,
        "SOCKS4" => Protocol::SOCKS4,
        "SOCKS5" => Protocol::SOCKS5,
        _ => Protocol::HTTP,
    }
}

pub fn auth_type_to_str(auth_type: &AuthType) -> &'static str {
    match auth_type {
        AuthType::None => "none",
        AuthType::Basic => "basic",
        AuthType::SocksUserPass => "socks_userpass",
        AuthType::Unknown => "unknown",
    }
}

pub fn str_to_auth_type(value: &str) -> AuthType {
    match value {
        "basic" => AuthType::Basic,
        "socks_userpass" => AuthType::SocksUserPass,
        "unknown" => AuthType::Unknown,
        _ => AuthType::None,
    }
}

pub fn node_status_to_str(status: &NodeStatus) -> &'static str {
    match status {
        NodeStatus::NEW => "NEW",
        NodeStatus::CHECKING => "CHECKING",
        NodeStatus::UP => "UP",
        NodeStatus::DOWN => "DOWN",
        NodeStatus::COOLDOWN => "COOLDOWN",
        NodeStatus::AUTH_COOLDOWN => "AUTH_COOLDOWN",
        NodeStatus::BANNED => "BANNED",
    }
}

pub fn str_to_node_status(value: &str) -> NodeStatus {
    match value {
        "CHECKING" => NodeStatus::CHECKING,
        "UP" => NodeStatus::UP,
        "DOWN" => NodeStatus::DOWN,
        "COOLDOWN" => NodeStatus::COOLDOWN,
        "AUTH_COOLDOWN" => NodeStatus::AUTH_COOLDOWN,
        "BANNED" => NodeStatus::BANNED,
        _ => NodeStatus::NEW,
    }
}

pub fn source_type_to_str(source_type: &SourceType) -> &'static str {
    match source_type {
        SourceType::GithubTopicRepo => "github_topic_repo",
        SourceType::GithubRepo => "github_repo",
        SourceType::RawUrl => "raw_url",
        SourceType::Manual => "manual",
    }
}

pub fn str_to_source_type(value: &str) -> SourceType {
    match value {
        "github_topic_repo" => SourceType::GithubTopicRepo,
        "raw_url" => SourceType::RawUrl,
        "manual" => SourceType::Manual,
        _ => SourceType::GithubRepo,
    }
}

pub fn rule_match_to_str(match_type: &RuleMatchType) -> &'static str {
    match match_type {
        RuleMatchType::DomainSuffix => "domain_suffix",
        RuleMatchType::Wildcard => "wildcard",
        RuleMatchType::Keyword => "keyword",
        RuleMatchType::Cidr => "cidr",
        RuleMatchType::Global => "global",
    }
}

pub fn str_to_rule_match(value: &str) -> RuleMatchType {
    match value {
        "wildcard" => RuleMatchType::Wildcard,
        "keyword" => RuleMatchType::Keyword,
        "cidr" => RuleMatchType::Cidr,
        "global" => RuleMatchType::Global,
        _ => RuleMatchType::DomainSuffix,
    }
}

pub fn rule_action_to_str(action: &RuleAction) -> &'static str {
    match action {
        RuleAction::DIRECT => "DIRECT",
        RuleAction::PROXY => "PROXY",
        RuleAction::BLOCK => "BLOCK",
    }
}

pub fn str_to_rule_action(value: &str) -> RuleAction {
    match value {
        "PROXY" => RuleAction::PROXY,
        "BLOCK" => RuleAction::BLOCK,
        _ => RuleAction::DIRECT,
    }
}
