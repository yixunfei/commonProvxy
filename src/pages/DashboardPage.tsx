import { useEffect, useMemo, useState } from "react";
import { api } from "../lib/api";
import type { RuntimeState, RuntimeStatus } from "../lib/types";

interface Props {
  refreshKey: number;
}

const stateLabel: Record<RuntimeState, string> = {
  STOPPED: "已停止",
  STARTING: "启动中",
  RUNNING: "运行中",
  SWITCHING: "切换中",
  DEGRADED: "降级模式",
  ERROR: "异常"
};

export function DashboardPage({ refreshKey }: Props) {
  const [status, setStatus] = useState<RuntimeStatus | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [actionBusy, setActionBusy] = useState(false);

  async function load() {
    setLoading(true);
    setError(null);
    try {
      setStatus(await api.runtime.status());
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setLoading(false);
    }
  }

  async function startRuntime() {
    setActionBusy(true);
    setError(null);
    try {
      setStatus(await api.runtime.start());
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setActionBusy(false);
    }
  }

  async function stopRuntime() {
    setActionBusy(true);
    setError(null);
    try {
      setStatus(await api.runtime.stop());
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setActionBusy(false);
    }
  }

  useEffect(() => {
    void load();
  }, [refreshKey]);

  const currentNodeText = useMemo(() => {
    if (!status?.currentNode) return "未选择";
    return `${status.currentNode.protocol}://${status.currentNode.ip}:${status.currentNode.port}`;
  }, [status]);

  return (
    <section className="page">
      <h2>运行总览</h2>
      <div className="row">
        <button className="primary" onClick={() => void startRuntime()} disabled={actionBusy}>
          启动
        </button>
        <button onClick={() => void stopRuntime()} disabled={actionBusy}>
          停止
        </button>
        <button onClick={() => void load()} disabled={loading}>
          {loading ? "刷新中..." : "刷新状态"}
        </button>
      </div>
      {error && <p className="error">状态读取失败：{error}</p>}
      {status && (
        <div className="card-grid">
          <article className="card">
            <h3>运行状态</h3>
            <p>
              <span className={`badge status-${status.state.toLowerCase()}`}>{stateLabel[status.state]}</span>
            </p>
          </article>
          <article className="card">
            <h3>当前节点</h3>
            <p className="mono">{currentNodeText}</p>
          </article>
          <article className="card">
            <h3>运行时长</h3>
            <p>{Math.round(status.uptime)} 秒</p>
          </article>
          <article className="card">
            <h3>锁定节点</h3>
            <p className="mono">{status.lockedNodeId ?? "未锁定"}</p>
          </article>
        </div>
      )}
    </section>
  );
}
