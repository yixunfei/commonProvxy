import { useEffect, useMemo, useState } from "react";
import { api, clearClientErrorLogs, readClientErrorLogs } from "../lib/api";
import type { RuntimeEvent } from "../lib/types";

interface Props {
  refreshKey: number;
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? (value as Record<string, unknown>) : {};
}

function readField(payload: Record<string, unknown>, keys: string[]): string {
  for (const key of keys) {
    const value = payload[key];
    if (typeof value === "string" && value.trim().length > 0) return value;
  }
  return "-";
}

function summarizePayload(payload: Record<string, unknown>): string {
  const message = readField(payload, ["error_message", "message", "reason", "detail"]);
  if (message !== "-") return message;
  const trigger = readField(payload, ["trigger", "event", "status"]);
  if (trigger !== "-") return trigger;
  return "查看详情";
}

function sortByTimeDesc(items: RuntimeEvent[]): RuntimeEvent[] {
  return [...items].sort((a, b) => new Date(b.created_at).getTime() - new Date(a.created_at).getTime());
}

export function LogsPage({ refreshKey }: Props) {
  const [events, setEvents] = useState<RuntimeEvent[]>([]);
  const [level, setLevel] = useState<string>("");
  const [keyword, setKeyword] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [summary, setSummary] = useState<string | null>(null);

  async function load() {
    setLoading(true);
    setError(null);
    try {
      const result = await api.events.list(undefined, level || undefined, { page: 1, page_size: 500 });
      const clientLogs = readClientErrorLogs();
      setEvents(sortByTimeDesc([...result.items, ...clientLogs]));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setLoading(false);
    }
  }

  async function clearLogs() {
    setLoading(true);
    setError(null);
    setSummary(null);
    try {
      const backend = await api.events.clear();
      const clientRemoved = clearClientErrorLogs();
      setSummary(`日志缓存已清理: 后端 ${backend.removed} 条, 本地 ${clientRemoved} 条`);
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setLoading(false);
    }
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [refreshKey, level]);

  const filteredEvents = useMemo(() => {
    const q = keyword.trim().toLowerCase();
    if (!q) return events;
    return events.filter((event) => {
      const payloadText = JSON.stringify(event.payload).toLowerCase();
      return (
        event.event_type.toLowerCase().includes(q) ||
        event.level.toLowerCase().includes(q) ||
        event.created_at.toLowerCase().includes(q) ||
        payloadText.includes(q)
      );
    });
  }, [events, keyword]);

  return (
    <section className="page">
      <h2>运行日志</h2>
      <div className="row wrap">
        <select value={level} onChange={(e) => setLevel(e.target.value)}>
          <option value="">全部级别</option>
          <option value="INFO">INFO</option>
          <option value="WARN">WARN</option>
          <option value="ERROR">ERROR</option>
        </select>
        <input
          placeholder="关键词查找: event_type / 错误码 / IP / 文本"
          value={keyword}
          onChange={(e) => setKeyword(e.target.value)}
        />
        <button onClick={() => void load()} disabled={loading}>
          {loading ? "刷新中..." : "刷新日志"}
        </button>
        <button onClick={() => void clearLogs()} disabled={loading}>
          清理日志缓存
        </button>
      </div>
      {summary && <p className="subtle">{summary}</p>}
      {error && (
        <div className="error-block">
          <p className="error">日志读取失败</p>
          <pre>{error}</pre>
        </div>
      )}

      <table>
        <thead>
          <tr>
            <th>时间</th>
            <th>级别</th>
            <th>事件类型</th>
            <th>错误码</th>
            <th>错误信息</th>
            <th>详情</th>
          </tr>
        </thead>
        <tbody>
          {filteredEvents.map((event) => {
            const payload = asRecord(event.payload);
            const errorCode = readField(payload, ["error_code", "errorCode", "code"]);
            const errorMessage = summarizePayload(payload);
            return (
              <tr key={event.id}>
                <td>{event.created_at}</td>
                <td>
                  <span
                    className={`badge ${
                      event.level === "ERROR"
                        ? "status-error"
                        : event.level === "WARN"
                          ? "status-cooldown"
                          : "status-up"
                    }`}
                  >
                    {event.level}
                  </span>
                </td>
                <td>{event.event_type}</td>
                <td className="mono">{errorCode}</td>
                <td>{errorMessage}</td>
                <td>
                  <details>
                    <summary>展开</summary>
                    <pre>{JSON.stringify(payload, null, 2)}</pre>
                  </details>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </section>
  );
}
