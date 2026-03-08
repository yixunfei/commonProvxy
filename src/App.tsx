import { useEffect, useMemo, useState } from "react";
import { api } from "./lib/api";
import type { RuntimeState } from "./lib/types";
import { DashboardPage } from "./pages/DashboardPage";
import { LogsPage } from "./pages/LogsPage";
import { NodesPage } from "./pages/NodesPage";
import { RulesPage } from "./pages/RulesPage";
import { SettingsPage } from "./pages/SettingsPage";
import { SourcesPage } from "./pages/SourcesPage";

const tabs = [
  { key: "Dashboard", label: "总览" },
  { key: "Nodes", label: "节点" },
  { key: "Rules", label: "规则" },
  { key: "Sources", label: "来源" },
  { key: "Logs", label: "日志" },
  { key: "Settings", label: "设置" }
] as const;
type Tab = (typeof tabs)[number]["key"];

const runtimeStateLabel: Record<RuntimeState, string> = {
  STOPPED: "已停止",
  STARTING: "启动中",
  RUNNING: "运行中",
  SWITCHING: "切换中",
  DEGRADED: "降级运行",
  ERROR: "异常"
};

const LEGAL_ACK_KEY = "commonproxy_legal_ack_v1";

const LEGAL_NOTICE_TEXT = `1. 本工具仅用于合法、合规、已获授权的网络测试与运维场景。
2. 严禁用于未授权访问、绕过监管、隐私窃取、攻击或任何违法用途。
3. 用户对配置的数据源、代理节点和实际用途承担全部法律责任。
4. 项目作者与贡献者不对因不当使用造成的损失、处罚或第三方索赔负责。
5. 如你所在地区对代理使用有额外限制，请先咨询当地法律意见后再使用。`;

function readLegalAck(): string | null {
  if (typeof window === "undefined") return null;
  try {
    return window.localStorage.getItem(LEGAL_ACK_KEY);
  } catch {
    return null;
  }
}

function writeLegalAck() {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(LEGAL_ACK_KEY, new Date().toISOString());
  } catch {
    // ignore localStorage failures
  }
}

export function App() {
  const [activeTab, setActiveTab] = useState<Tab>("Dashboard");
  const [lastRefresh, setLastRefresh] = useState(Date.now());
  const [autoRefresh, setAutoRefresh] = useState(true);
  const [runtimeState, setRuntimeState] = useState<RuntimeState>("STOPPED");
  const [runtimeError, setRuntimeError] = useState<string | null>(null);
  const [legalOpen, setLegalOpen] = useState(false);
  const [legalAckAt, setLegalAckAt] = useState<string | null>(null);

  useEffect(() => {
    const ack = readLegalAck();
    setLegalAckAt(ack);
    if (!ack) setLegalOpen(true);
  }, []);

  useEffect(() => {
    if (!autoRefresh) return;
    const id = setInterval(() => setLastRefresh(Date.now()), 5000);
    return () => clearInterval(id);
  }, [autoRefresh]);

  useEffect(() => {
    void (async () => {
      try {
        const status = await api.runtime.status();
        setRuntimeState(status.state);
        setRuntimeError(null);
      } catch (e) {
        setRuntimeError((e as Error).message);
      }
    })();
  }, [lastRefresh]);

  const refreshText = useMemo(() => new Date(lastRefresh).toLocaleTimeString(), [lastRefresh]);

  return (
    <div className="app-shell">
      <div className="legal-banner">
        <span>仅限合法授权场景使用，禁止任何违法用途。</span>
        <button onClick={() => setLegalOpen(true)}>查看免责声明</button>
      </div>
      <header className="topbar">
        <div>
          <h1>CommonProxy</h1>
          <p>跨平台代理聚合与自动切换控制台</p>
        </div>
        <div className="row wrap">
          <span className={`badge status-${runtimeState.toLowerCase()}`}>状态: {runtimeStateLabel[runtimeState]}</span>
          <span className="subtle">最近刷新: {refreshText}</span>
          <label className="row">
            <input type="checkbox" checked={autoRefresh} onChange={(e) => setAutoRefresh(e.target.checked)} />
            自动刷新
          </label>
          <button className="primary" onClick={() => setLastRefresh(Date.now())}>
            立即刷新
          </button>
        </div>
      </header>
      {runtimeError && (
        <div className="error-block">
          <p className="error">运行状态读取失败</p>
          <pre>{runtimeError}</pre>
        </div>
      )}
      <nav className="tabs">
        {tabs.map((tab) => (
          <button key={tab.key} className={tab.key === activeTab ? "tab active" : "tab"} onClick={() => setActiveTab(tab.key)}>
            {tab.label}
          </button>
        ))}
      </nav>
      <main className="content">
        {activeTab === "Dashboard" && <DashboardPage refreshKey={lastRefresh} />}
        {activeTab === "Nodes" && <NodesPage refreshKey={lastRefresh} />}
        {activeTab === "Rules" && <RulesPage refreshKey={lastRefresh} onMutate={() => setLastRefresh(Date.now())} />}
        {activeTab === "Sources" && <SourcesPage refreshKey={lastRefresh} onMutate={() => setLastRefresh(Date.now())} />}
        {activeTab === "Logs" && <LogsPage refreshKey={lastRefresh} />}
        {activeTab === "Settings" && <SettingsPage refreshKey={lastRefresh} onMutate={() => setLastRefresh(Date.now())} />}
      </main>

      {legalOpen && (
        <div className="modal-backdrop" role="dialog" aria-modal="true" aria-label="免责声明">
          <div className="modal-card">
            <h3>使用免责声明与合规提示</h3>
            <pre className="notice-text">{LEGAL_NOTICE_TEXT}</pre>
            <p className="subtle">
              文档位置: <code>docs/DISCLAIMER.md</code> 与 <code>docs/LEGAL_USAGE_POLICY.md</code>
            </p>
            {legalAckAt && <p className="subtle">你已于 {new Date(legalAckAt).toLocaleString()} 确认过该声明。</p>}
            <div className="row wrap">
              <button
                className="primary"
                onClick={() => {
                  writeLegalAck();
                  setLegalAckAt(readLegalAck());
                  setLegalOpen(false);
                }}
              >
                我已阅读并同意
              </button>
              <button onClick={() => setLegalOpen(false)} disabled={!legalAckAt}>
                关闭
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
