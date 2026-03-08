# CommonProxy V1 需求文档（可开发）

- 文档版本：v1.1
- 日期：2026-03-06
- 状态：可进入技术设计与开发
- 目标平台：Windows / macOS / Linux（桌面端）

## 1. 产品概述

CommonProxy 是一个跨平台公共代理客户端。它聚合公开免费代理源（以 GitHub `freeproxylist` 相关仓库为主），对代理进行标准化、检测和评分，并基于策略自动切换。用户可以通过规则引擎控制流量走向（直连、代理、阻断）。

### 1.1 目标
1. 将“找可用免费代理、手工测试、频繁切换”流程自动化。
2. 提供可解释的节点健康状态与切换决策。
3. 提供规则分流能力，满足测试与临时网络需求。

### 1.2 非目标（V1 不做）
1. 不承诺稳定绕过任何网络限制。
2. 不做移动端（iOS/Android）。
3. 不做账号系统/云端托管。
4. 不做支付与商业代理售卖。

## 2. 用户与场景

### 2.1 目标用户
1. 开发者：测试不同出口网络行为。
2. 技术用户：临时使用代理并希望自动切换。
3. 网络学习者：研究代理协议与路由规则。

### 2.2 核心场景
1. 一键拉取公开代理并自动筛选可用节点。
2. 当前节点失败后自动切到可用候选节点。
3. 通过规则实现特定域名走代理，其它流量直连。
4. 可视化查看节点池、延迟、成功率和切换日志。

## 3. 术语定义

1. 代理源（Source）：提供代理列表的公开仓库/文件链接。
2. 节点（Proxy Node）：单个可连接代理，含 IP、端口、协议等。
3. 健康检查（Health Check）：对节点进行连通性和质量检测。
4. 策略（Strategy）：节点选择和切换规则。
5. 规则（Rule）：流量匹配与动作定义（DIRECT/PROXY/BLOCK）。
6. 认证代理（Auth Proxy）：连接上游时需要用户名/密码等认证信息的代理节点。

## 4. 范围与版本

### 4.1 V1 范围（必须）
1. 代理源采集（GitHub `freeproxylist` topic 下项目级发现 + 仓库内代理列表抓取）。
2. 代理数据标准化和去重。
3. 节点健康检查与评分。
4. 本地 HTTP/SOCKS5 代理入口与上游认证处理。
5. 按协议/认证状态自适应自动切换。
6. 规则引擎（域名、关键字、CIDR、默认动作）。
7. UI 基础面板（节点、状态、日志、规则）。
8. 配置持久化（本地 SQLite + 配置文件导入导出）。

### 4.2 V1.1 候选（可选）
1. 进程级分流。
2. 来源信誉模型（仓库质量评分）。
3. 远程规则订阅。

## 5. 系统总体设计（需求级）

### 5.1 逻辑模块
1. Source Collector：发现和拉取代理源数据。
2. Parser/Normalizer：解析多格式并标准化结构。
3. Health Checker：并发检测节点可用性与质量。
4. Scoring Engine：计算节点得分并更新排序。
5. Proxy Runtime：本地代理入口与转发。
6. Switch Controller：故障检测与自动切换。
7. Rule Engine：流量匹配与动作决策。
8. Config/Storage：配置、节点、日志持久化。
9. Desktop UI：状态展示与操作入口。
10. Protocol Adapter/Auth Handler：按代理类型与认证方式做连接适配。

### 5.2 进程模型（建议）
1. 单进程多模块（MVP），后续可拆分内核进程与 UI 进程。
2. UI 与 Core 通过本地 IPC（Tauri command 或本地 RPC）通信。

## 6. 功能需求明细

## 6.1 代理源采集

### FR-001 源发现
1. 系统内置默认源列表（配置可更新）。
2. 支持从 GitHub `https://github.com/topics/freeproxylist` 分页拉取仓库列表（默认前 10 页，可配置）。
3. 对每个仓库执行候选文件发现：`README`、`*.txt`、`*.csv`、`*.json`、`*.yaml`、`*.yml`、`proxies/` 等常见目录。
4. 支持用户手动添加源（raw 文件 URL / 仓库地址）。

验收标准：
1. 可新增、禁用、删除源。
2. 可显示每个源最近抓取时间、成功/失败状态。
3. 至少能自动发现并处理 topic 页中 80% 以上含代理列表结构的公开仓库（按抽样集评估）。

### FR-002 源拉取与限流
1. 支持定时拉取（默认每 30 分钟）。
2. 支持手动立即刷新。
3. 支持增量抓取（基于 `ETag`/`Last-Modified` 或 commit SHA 缓存）。
4. 处理 GitHub API 限流与网络超时重试（指数退避）。
5. 源抓取任务隔离并发（默认并发 8，可配置），避免单仓库阻塞全局。

验收标准：
1. 源失败不会阻塞其他源拉取。
2. 日志可追踪失败原因（限流、超时、格式错误等）。
3. 全量发现 + 拉取任务可中断并恢复，重复执行不会产生重复节点数据。

## 6.2 解析与标准化

### FR-003 多格式解析
支持：
1. 纯文本：`ip:port`、`protocol://ip:port`
2. URI 认证格式：`http://user:pass@ip:port`、`socks5://user:pass@ip:port`
3. CSV：可配置列映射。
4. JSON/YAML：支持常见字段名映射。
5. 兼容字段别名：`host/server/address`、`type/scheme/protocol`、`user/username`、`pass/password/auth`。

验收标准：
1. 对 `HTTP/HTTPS/SOCKS4/SOCKS5` 节点均可正确解析协议类型。
2. 对带认证节点能正确识别认证类型与认证参数是否完整。

### FR-004 标准模型与清洗
标准字段：
1. `id`（哈希）
2. `ip`
3. `port`
4. `protocol`（HTTP/HTTPS/SOCKS4/SOCKS5）
5. `auth_type`（`none`/`basic`/`socks_userpass`/`unknown`）
6. `username`（可空）
7. `password_ref`（可空，凭据密文引用）
8. `source_id`
9. `first_seen_at`
10. `last_seen_at`
11. `status`

清洗规则：
1. 去重键：`protocol + ip + port + auth_type + username`
2. 无效 IP/端口剔除。
3. 保留来源信息，支持同节点多来源关联。
4. 对明文凭据仅在内存态短暂存在，持久化前必须加密。

验收标准：
1. 同一节点多次出现只保留一条主记录。
2. 清洗错误可在日志查看具体行与源。

## 6.3 健康检查与评分

### FR-005 健康检查
1. 检测维度：TCP 建连、协议握手、可选 HTTP 请求成功率、响应延迟。
2. 并发检测（可配置并发数，默认 100）。
3. 检测结果记录：成功/失败、耗时、错误类型、时间戳。
4. 认证节点必须执行认证握手探测（HTTP Basic、SOCKS5 Username/Password）。

验收标准：
1. 健康检查可区分 `network_fail`、`handshake_fail`、`auth_fail`。
2. 节点详情可展示最近一次认证失败原因。

### FR-006 节点评分
建议评分公式（可配置）：
`score = 0.5 * success_rate_10m + 0.3 * latency_score + 0.2 * freshness_score`

其中：
1. `success_rate_10m`：最近 10 分钟成功率（0-100）。
2. `latency_score`：延迟映射到 0-100（低延迟高分）。
3. `freshness_score`：最近成功时间越近分越高。

验收标准：
1. 节点列表可按分数实时排序。
2. 用户可调整评分权重并立即生效。

## 6.4 代理运行时与自动切换

### FR-007 本地代理入口
1. 提供本地 HTTP 代理端口（默认 `127.0.0.1:7890`）。
2. 提供本地 SOCKS5 代理端口（默认 `127.0.0.1:7891`）。
3. 支持启动/停止服务与端口冲突提示。
4. 运行时可根据上游节点协议自动适配转发链路（HTTP CONNECT / SOCKS4 / SOCKS5）。
5. 对上游认证节点自动注入认证信息（仅内存使用），认证失败时触发熔断计数。

### FR-008 自动切换
触发条件：
1. 当前节点连续失败 N 次（默认 3）。
2. 平均延迟超过阈值（默认 2500ms，持续 30s）。
3. 节点健康状态变为 `DOWN`。
4. 认证失败超过阈值（默认 2 次）或返回 `407/401`、SOCKS 认证失败码。

切换逻辑：
1. 从候选池按“协议兼容性 + 认证可用性 + 节点评分”排序选取。
2. 切换冷却时间默认 20 秒，防止抖动。
3. 优先同协议切换（例如 HTTP->HTTP），同协议耗尽后按策略跨协议回退（HTTP<->SOCKS5）。
4. 认证失败节点进入短冷却（默认 5 分钟）避免反复尝试。
5. 若无可用节点，进入 `DEGRADED` 状态并重试。

验收标准：
1. 触发切换后 5 秒内完成候选节点接管（目标值）。
2. 切换事件记录完整（触发原因、旧节点、新节点、耗时）。
3. 在存在可用同协议节点时，不应无故跨协议切换。

## 6.5 规则引擎

### FR-009 规则定义
支持匹配类型：
1. 域名后缀（如 `.example.com`）
2. 关键字（URL 包含）
3. IP/CIDR（如 `10.0.0.0/8`）
4. Geo（V1 可选，默认不启用）

动作：
1. `DIRECT`
2. `PROXY`
3. `BLOCK`

优先级：
1. 从上到下匹配，首条命中即终止。
2. 未命中走默认策略（默认 `DIRECT`）。

验收标准：
1. 规则支持增删改查与拖拽排序。
2. 提供命中测试工具（输入 URL/IP，返回命中规则）。

## 6.6 UI/交互

### FR-010 页面结构
1. Dashboard：运行状态、当前节点、开关按钮。
2. Nodes：节点列表、过滤、排序、手动切换（含协议类型与认证类型标签）。
3. Rules：规则编辑与测试。
4. Sources：源管理、刷新状态。
5. Logs：运行日志、切换日志、错误日志。
6. Settings：端口、检测频率、切换策略、存储路径。

### FR-011 关键交互
1. 一键启动/停止代理。
2. 一键“刷新源并重测节点”。
3. 节点手动锁定（锁定后自动切换不替换，除非节点不可用）。
4. 可配置“同协议优先”与“认证失败熔断阈值”。

验收标准：
1. 首次启动 5 分钟内可完成“可用代理上线”闭环。
2. 常见错误有可理解提示与修复建议。

## 6.7 配置与导入导出

### FR-012 配置管理
1. 默认配置文件：`config.yaml`。
2. 支持导入/导出规则与源配置（JSON/YAML）。
3. 支持恢复默认配置。
4. 认证凭据单独存储（系统密钥链或本地加密存储），不以明文导出。

验收标准：
1. 导入后立即生效并触发校验。
2. 非法配置给出字段级错误信息。

## 6.8 安全提示与风险控制

### FR-013 风险提示
1. 首次启动展示安全告警：免费代理可能存在中间人风险。
2. 默认敏感域名白名单走 `DIRECT`（如银行、支付、邮箱，用户可编辑）。

### FR-014 隐私与日志
1. 默认不记录完整 URL query（可选开启调试）。
2. 日志按级别输出并支持本地清理策略（按大小/天数）。

验收标准：
1. 隐私设置可在 UI 明确配置。
2. 调试日志关闭时不落敏感请求参数。

## 7. 状态机定义

## 7.1 运行状态机（Proxy Runtime）
状态：
1. `STOPPED`
2. `STARTING`
3. `RUNNING`
4. `SWITCHING`
5. `DEGRADED`
6. `ERROR`

转移条件：
1. `STOPPED -> STARTING`：用户启动。
2. `STARTING -> RUNNING`：端口与首节点就绪。
3. `RUNNING -> SWITCHING`：触发自动切换。
4. `SWITCHING -> RUNNING`：切换成功。
5. `SWITCHING -> DEGRADED`：无候选节点。
6. `DEGRADED -> RUNNING`：重试成功。
7. 任意状态 -> `ERROR`：致命异常。
8. 任意运行态 -> `STOPPED`：用户停止。

## 7.2 节点状态机（Proxy Node）
状态：
1. `NEW`
2. `CHECKING`
3. `UP`
4. `DOWN`
5. `COOLDOWN`
6. `AUTH_COOLDOWN`（认证失败冷却）
7. `BANNED`（可选，手工禁用）

## 8. 数据模型（SQLite）

## 8.1 表结构

1. `sources`
字段：
- `id` TEXT PK
- `name` TEXT
- `type` TEXT (`github_topic_repo`/`github_repo`/`raw_url`/`manual`)
- `url` TEXT
- `repo_full_name` TEXT NULL
- `file_path` TEXT NULL
- `enabled` INTEGER
- `last_fetch_at` DATETIME
- `last_status` TEXT
- `created_at` DATETIME
- `updated_at` DATETIME

2. `proxy_nodes`
字段：
- `id` TEXT PK
- `ip` TEXT
- `port` INTEGER
- `protocol` TEXT
- `auth_type` TEXT
- `username` TEXT NULL
- `password_ref` TEXT NULL
- `anonymity` TEXT NULL
- `country` TEXT NULL
- `capabilities` TEXT NULL
- `status` TEXT
- `score` REAL
- `last_success_at` DATETIME NULL
- `last_failure_at` DATETIME NULL
- `first_seen_at` DATETIME
- `last_seen_at` DATETIME
- `created_at` DATETIME
- `updated_at` DATETIME

索引：
- unique(`protocol`,`ip`,`port`,`auth_type`,`username`)
- index(`status`,`score`)

3. `node_sources`（多对多）
字段：
- `node_id` TEXT
- `source_id` TEXT
- `first_seen_at` DATETIME
- `last_seen_at` DATETIME

4. `health_checks`
字段：
- `id` TEXT PK
- `node_id` TEXT
- `check_type` TEXT (`tcp`/`http`/`https`/`socks`/`auth_handshake`)
- `success` INTEGER
- `latency_ms` INTEGER NULL
- `error_code` TEXT NULL
- `checked_at` DATETIME

索引：
- index(`node_id`,`checked_at`)

5. `rules`
字段：
- `id` TEXT PK
- `priority` INTEGER
- `match_type` TEXT (`domain_suffix`/`keyword`/`cidr`)
- `pattern` TEXT
- `action` TEXT (`DIRECT`/`PROXY`/`BLOCK`)
- `enabled` INTEGER
- `created_at` DATETIME
- `updated_at` DATETIME

6. `runtime_events`
字段：
- `id` TEXT PK
- `event_type` TEXT (`switch`/`error`/`state_change`/`source_fetch`/`auth_failed`)
- `level` TEXT (`INFO`/`WARN`/`ERROR`)
- `payload` TEXT(JSON)
- `created_at` DATETIME

7. `node_credentials`
字段：
- `id` TEXT PK
- `node_id` TEXT
- `cipher_text` TEXT
- `cipher_algo` TEXT
- `created_at` DATETIME
- `updated_at` DATETIME

## 8.2 配置模型（config.yaml）

```yaml
app:
  language: zh-CN
  auto_start: false

proxy:
  http_listen: 127.0.0.1:7890
  socks5_listen: 127.0.0.1:7891
  default_action: DIRECT
  prefer_same_protocol: true
  protocol_fallback_order: [http, socks5]

auth:
  enable_upstream_auth: true
  auth_failure_threshold: 2
  auth_cooldown_sec: 300

health_check:
  interval_sec: 120
  timeout_ms: 4000
  concurrency: 100
  enable_auth_handshake_check: true

switch:
  failure_threshold: 3
  latency_threshold_ms: 2500
  cooldown_sec: 20
  strategy: highest_score
  adaptive_by_protocol: true
  adaptive_by_auth: true

source:
  refresh_interval_min: 30
  github_token: ""
  topic_discovery_enabled: true
  topic_url: https://github.com/topics/freeproxylist
  topic_max_pages: 10
  repo_scan_paths: ["README.md", "proxies/", "list/", "data/"]
```

## 9. 接口契约（Core <-> UI）

说明：V1 采用本地 RPC/Command 接口，协议可选 JSON-RPC。以下为需求级契约。

## 9.1 命令接口
1. `runtime.start() -> {state}`
2. `runtime.stop() -> {state}`
3. `runtime.status() -> {state,currentNode,uptime}`
4. `nodes.list(filter,sort,page) -> {items,total}`
5. `nodes.switch(nodeId) -> {ok}`
6. `nodes.lock(nodeId|null) -> {ok}`
7. `sources.list() -> {items}`
8. `sources.discover(topicUrl?, pageLimit?) -> {taskId}`
9. `sources.refresh(sourceId|null) -> {taskId}`
10. `nodes.updateCredential(nodeId, credential) -> {ok}`
11. `nodes.testAuth(nodeId) -> {ok,errorCode}`
12. `rules.list() -> {items}`
13. `rules.save(rule) -> {id}`
14. `rules.reorder(ids[]) -> {ok}`
15. `rules.test(input) -> {matchedRule,action}`
16. `events.list(type,level,page) -> {items,total}`
17. `config.get() -> {config}`
18. `config.update(patch) -> {ok}`
19. `config.export(format) -> {content}`
20. `config.import(content) -> {ok,errors}`

## 9.2 事件推送
1. `runtime.state_changed`
2. `runtime.node_switched`
3. `health.node_updated`
4. `source.fetch_finished`
5. `source.discovery_finished`
6. `node.auth_failed`
7. `error.occurred`

## 10. 错误码与可观测性

## 10.1 错误码（最小集）
1. `E_PORT_IN_USE`
2. `E_SOURCE_FETCH_TIMEOUT`
3. `E_SOURCE_RATE_LIMITED`
4. `E_PARSE_FAILED`
5. `E_NO_AVAILABLE_NODE`
6. `E_AUTH_FAILED`
7. `E_UNSUPPORTED_PROXY_TYPE`
8. `E_RULE_INVALID`
9. `E_CONFIG_INVALID`
10. `E_RUNTIME_FATAL`

## 10.2 指标（Metrics）
1. 可用节点数（UP count）
2. 当前节点延迟（P50/P95）
3. 切换次数（每小时）
4. 切换成功率
5. 源拉取成功率
6. 规则命中率
7. 认证握手成功率
8. 各代理协议可用节点占比（HTTP/SOCKS4/SOCKS5）

## 11. 非功能需求（NFR）

1. 冷启动时间：<= 3 秒（无大规模重测场景）。
2. 自动切换恢复：目标 <= 5 秒。
3. 内存占用：常驻目标 <= 300MB（10k 节点上限可调）。
4. 崩溃恢复：异常退出后可自动恢复上次运行配置。
5. 日志滚动：按大小与天数双阈值清理。
6. 跨平台一致性：核心功能行为一致，平台差异有明确说明。

## 12. 安全与合规需求

1. 首次运行必须显示风险声明并要求确认。
2. 禁止默认代理敏感域名（可配置白名单）。
3. 不采集个人身份信息；遥测默认关闭（若后续引入）。
4. 对接第三方源时遵守目标站点条款和访问频率限制。

## 13. 版本计划与里程碑

1. M1（第 1 周）：需求冻结、数据模型、接口定义。
2. M2（第 2-3 周）：源采集 + 解析清洗 + 健康检查 + 评分。
3. M3（第 4 周）：本地代理入口 + 自动切换。
4. M4（第 5 周）：规则引擎 + UI 完整闭环。
5. M5（第 6 周）：稳定性测试、打包发布候选版。

## 14. 验收测试（UAT）清单

1. 新增 3 个源并手动刷新，至少 1 个源成功入库。
2. 节点列表可看到状态、分数、最近检测结果。
3. 从 `https://github.com/topics/freeproxylist` 自动发现仓库并成功解析多格式代理文件。
4. 导入包含 `http://user:pass@ip:port` 与 `socks5://user:pass@ip:port` 的样本，认证字段识别正确。
5. 人工制造当前节点失败后，系统自动切换成功，且优先同协议节点。
6. 添加规则 `*.example.com -> PROXY`，请求命中正确。
7. 导入非法配置文件，UI 能展示字段级错误。
8. 关闭并重启应用，配置和规则可恢复。
9. 日志中可追踪一次完整切换链路（含认证失败原因）。

## 15. 测试矩阵（最小）

1. 单元测试：解析器（含 URI 认证格式）、评分函数、规则匹配器、状态机。
2. 集成测试：topic 发现->源拉取->入库链路、认证握手链路、自动切换链路。
3. E2E 测试：启动代理、规则生效、UI 关键路径。
4. 稳定性测试：24 小时运行，验证崩溃率与切换成功率。
5. 平台测试：Windows/macOS/Linux 三平台安装与核心流程。

## 16. 风险与应对

1. 免费节点波动大：
应对：高频检测 + 候选池 + 冷却机制。
2. GitHub 限流：
应对：缓存、令牌支持、退避重试、降级策略。
3. 规则误配置影响连通性：
应对：规则测试工具 + 一键恢复默认规则。
4. 认证信息泄露风险：
应对：凭据加密存储、导出脱敏、日志默认不打印认证字段。
5. 法律与合规风险：
应对：明确用途与风险声明，避免暗示违规用途。

## 17. 开发就绪定义（Definition of Ready）

满足以下条件即可进入实现：
1. 功能范围（第 4 章）冻结。
2. 数据模型（第 8 章）评审通过。
3. 接口契约（第 9 章）评审通过。
4. 测试与验收标准（第 14/15 章）被研发与测试确认。

## 18. 发布就绪定义（Definition of Done）

1. P0 功能全部完成并通过 UAT。
2. 三平台可安装运行，关键路径无阻断缺陷。
3. 已完成风险提示、隐私选项与日志策略。
4. 已提供用户文档（安装、配置、常见故障）。
