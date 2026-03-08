import { useEffect, useMemo, useState } from "react";
import { api } from "../lib/api";
import type { NodePingResult, NodeStatus, ProxyNode } from "../lib/types";

interface Props {
  refreshKey: number;
}

type SortKey = "score" | "loss" | "current_ping" | "avg_ping" | "tcp" | "status" | "protocol" | "address";
type SortOrder = "asc" | "desc";

const statusLabel: Record<NodeStatus, string> = {
  NEW: "New",
  CHECKING: "Checking",
  UP: "Up",
  DOWN: "Down",
  COOLDOWN: "Cooldown",
  AUTH_COOLDOWN: "Auth cooldown",
  BANNED: "Banned"
};

const statusRank: Record<NodeStatus, number> = {
  UP: 1,
  NEW: 2,
  CHECKING: 3,
  COOLDOWN: 4,
  AUTH_COOLDOWN: 5,
  DOWN: 6,
  BANNED: 7
};

function isNodeStatus(value: unknown): value is NodeStatus {
  return (
    value === "NEW" ||
    value === "CHECKING" ||
    value === "UP" ||
    value === "DOWN" ||
    value === "COOLDOWN" ||
    value === "AUTH_COOLDOWN" ||
    value === "BANNED"
  );
}

function asRecord(input: unknown): Record<string, unknown> {
  return input && typeof input === "object" ? (input as Record<string, unknown>) : {};
}

function toNumber(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function toStringOrNull(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

function lastHealth(node: ProxyNode): Record<string, unknown> {
  return asRecord(asRecord(node.capabilities).last_health);
}

function lastPingFromNode(node: ProxyNode): NodePingResult | undefined {
  const ping = asRecord(asRecord(node.capabilities).last_ping_test);
  if (Object.keys(ping).length === 0) return undefined;
  return {
    node_id: node.id,
    ok: Boolean(ping.ok),
    sent: toNumber(ping.sent),
    received: toNumber(ping.received),
    loss_percent: toNumber(ping.loss_percent),
    current_latency_ms: toNumber(ping.current_latency_ms),
    avg_latency_ms: toNumber(ping.avg_latency_ms),
    min_latency_ms: toNumber(ping.min_latency_ms),
    max_latency_ms: toNumber(ping.max_latency_ms),
    tcp_latency_ms: toNumber(ping.tcp_latency_ms),
    score: toNumber(ping.score),
    status: toStringOrNull(ping.status) ?? undefined,
    error_code: toStringOrNull(ping.error_code)
  };
}

function formatNumber(value: number | null | undefined, digits = 0): string {
  if (value === null || value === undefined || Number.isNaN(value)) return "-";
  return digits > 0 ? value.toFixed(digits) : Math.round(value).toString();
}

function latencyClass(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) return "";
  if (value < 100) return "latency-good";
  if (value < 200) return "latency-warn";
  return "latency-bad";
}

function formatLatencyMs(value: number | null | undefined): string {
  if (value === null || value === undefined || Number.isNaN(value)) return "-";
  return `${Math.round(value)} ms`;
}

function compareNullableNumber(a: number | undefined, b: number | undefined): number {
  if (a === undefined && b === undefined) return 0;
  if (a === undefined) return 1;
  if (b === undefined) return -1;
  return a - b;
}

export function NodesPage({ refreshKey }: Props) {
  const [nodes, setNodes] = useState<ProxyNode[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [busyNodeId, setBusyNodeId] = useState<string | null>(null);
  const [batchPingBusy, setBatchPingBusy] = useState(false);
  const [changeIpBusy, setChangeIpBusy] = useState(false);
  const [pingBusyMap, setPingBusyMap] = useState<Record<string, boolean>>({});
  const [pingResultMap, setPingResultMap] = useState<Record<string, NodePingResult>>({});
  const [sortKey, setSortKey] = useState<SortKey>("score");
  const [sortOrder, setSortOrder] = useState<SortOrder>("desc");
  const [hint, setHint] = useState<string | null>(null);

  async function load() {
    setLoading(true);
    setError(null);
    try {
      const result = await api.nodes.list(undefined, { by: "score", order: "desc" }, { page: 1, page_size: 300 });
      setNodes(result.items);
      setPingResultMap((prev) => {
        const next = { ...prev };
        for (const node of result.items) {
          const persisted = lastPingFromNode(node);
          if (persisted) next[node.id] = persisted;
        }
        return next;
      });
      if (selectedId && !result.items.some((item) => item.id === selectedId)) {
        setSelectedId(null);
      }
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setLoading(false);
    }
  }

  async function manualSwitch(nodeId: string) {
    setBusyNodeId(nodeId);
    setError(null);
    setHint(null);
    try {
      await api.nodes.switch(nodeId);
      setHint(`Switched to node ${nodeId.slice(0, 8)}...`);
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusyNodeId(null);
    }
  }

  async function changeIp() {
    setChangeIpBusy(true);
    setError(null);
    setHint(null);
    try {
      const result = await api.nodes.changeIp();
      setHint(`IP changed to node ${result.nodeId.slice(0, 8)}...`);
      await load();
    } catch (e) {
      const msg = (e as Error).message;
      if (msg.includes("E_NO_AVAILABLE_NODE")) {
        setError("No available high-quality node. Please refresh sources and test nodes.");
      } else {
        setError(msg);
      }
    } finally {
      setChangeIpBusy(false);
    }
  }

  async function lockNode() {
    if (!selectedId) {
      setError("Please select a node first.");
      return;
    }
    setBusyNodeId("__lock__");
    setError(null);
    setHint(null);
    try {
      await api.nodes.lock(selectedId);
      setHint(`Locked node ${selectedId.slice(0, 8)}...`);
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusyNodeId(null);
    }
  }

  async function unlockNode() {
    setBusyNodeId("__unlock__");
    setError(null);
    setHint(null);
    try {
      await api.nodes.lock(null);
      setHint("Node lock cleared.");
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusyNodeId(null);
    }
  }

  async function pingNode(nodeId: string) {
    setError(null);
    setHint(null);
    setPingBusyMap((prev) => ({ ...prev, [nodeId]: true }));
    try {
      const result = await api.nodes.ping(nodeId, 2);
      setPingResultMap((prev) => ({ ...prev, [nodeId]: result }));
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setPingBusyMap((prev) => ({ ...prev, [nodeId]: false }));
    }
  }

  async function pingAllNodes() {
    if (nodes.length === 0) return;
    setBatchPingBusy(true);
    setError(null);
    setHint(null);
    try {
      const result = await api.nodes.pingBatch(
        nodes.map((node) => node.id),
        1
      );
      setPingResultMap((prev) => {
        const next = { ...prev };
        for (const item of result.items) {
          if (item.node_id) next[item.node_id] = item;
        }
        return next;
      });
      setHint(`Batch ping completed: success ${result.success}, failed ${result.failed}`);
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBatchPingBusy(false);
    }
  }

  function toggleSort(key: SortKey) {
    if (sortKey === key) {
      setSortOrder((prev) => (prev === "asc" ? "desc" : "asc"));
      return;
    }
    setSortKey(key);
    setSortOrder(key === "score" ? "desc" : "asc");
  }

  function sortIndicator(key: SortKey): string {
    if (sortKey !== key) return "";
    return sortOrder === "asc" ? " ^" : " v";
  }

  useEffect(() => {
    void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [refreshKey]);

  const hasNode = nodes.length > 0;
  const globalBusy = loading || busyNodeId !== null || batchPingBusy || changeIpBusy;

  const rows = useMemo(
    () =>
      nodes.map((node) => {
        const health = lastHealth(node);
        const latestPing = pingResultMap[node.id] ?? lastPingFromNode(node);
        const loss = toNumber(latestPing?.loss_percent);
        const currentPing = toNumber(latestPing?.current_latency_ms);
        const avgPing = toNumber(latestPing?.avg_latency_ms);
        const tcp = toNumber(latestPing?.tcp_latency_ms) ?? toNumber(health.tcp_latency_ms);
        const effectiveStatus = isNodeStatus(latestPing?.status) ? latestPing.status : node.status;
        const effectiveScore = toNumber(latestPing?.score) ?? node.score;
        const errText =
          latestPing?.error_code && latestPing.error_code.length > 0
            ? latestPing.error_code
            : toStringOrNull(health.error_code) ?? "-";
        const rowSelected = selectedId === node.id;
        return {
          node,
          rowSelected,
          loss,
          currentPing,
          avgPing,
          tcp,
          errText,
          effectiveStatus,
          effectiveScore,
          address: `${node.ip}:${node.port}`
        };
      }),
    [nodes, pingResultMap, selectedId]
  );

  const sortedRows = useMemo(() => {
    const items = [...rows];
    items.sort((a, b) => {
      let cmp = 0;
      switch (sortKey) {
        case "score":
          cmp = a.effectiveScore - b.effectiveScore;
          break;
        case "loss":
          cmp = compareNullableNumber(a.loss, b.loss);
          break;
        case "current_ping":
          cmp = compareNullableNumber(a.currentPing, b.currentPing);
          break;
        case "avg_ping":
          cmp = compareNullableNumber(a.avgPing, b.avgPing);
          break;
        case "tcp":
          cmp = compareNullableNumber(a.tcp, b.tcp);
          break;
        case "status":
          cmp = statusRank[a.effectiveStatus] - statusRank[b.effectiveStatus];
          break;
        case "protocol":
          cmp = a.node.protocol.localeCompare(b.node.protocol);
          break;
        case "address":
          cmp = a.address.localeCompare(b.address);
          break;
      }
      if (cmp === 0) {
        cmp = b.effectiveScore - a.effectiveScore;
      }
      return sortOrder === "asc" ? cmp : -cmp;
    });
    return items;
  }, [rows, sortKey, sortOrder]);

  return (
    <section className="page">
      <h2>Node Management</h2>
      <div className="row wrap">
        <button className="primary" onClick={() => void load()} disabled={globalBusy}>
          {loading ? "Refreshing..." : "Refresh Nodes"}
        </button>
        <button onClick={() => void pingAllNodes()} disabled={!hasNode || globalBusy}>
          {batchPingBusy ? "Batch Ping..." : "One-click Ping"}
        </button>
        <button className="primary" onClick={() => void changeIp()} disabled={!hasNode || globalBusy}>
          {changeIpBusy ? "Changing IP..." : "One-click Change IP"}
        </button>
        <button onClick={() => void lockNode()} disabled={globalBusy || !selectedId}>
          {busyNodeId === "__lock__" ? "Locking..." : "Lock Selected"}
        </button>
        <button onClick={() => void unlockNode()} disabled={globalBusy}>
          {busyNodeId === "__unlock__" ? "Unlocking..." : "Unlock"}
        </button>
        {selectedId && <span className="subtle">Selected: {selectedId.slice(0, 8)}...</span>}
      </div>

      {hint && <p className="subtle">{hint}</p>}
      {error && <p className="error">Node operation failed: {error}</p>}
      {!hasNode && !loading && <p className="empty-tip">No nodes yet. Refresh sources first.</p>}

      <table>
        <thead>
          <tr>
            <th>Select</th>
            <th className="sortable" onClick={() => toggleSort("address")}>
              Address{sortIndicator("address")}
            </th>
            <th className="sortable" onClick={() => toggleSort("protocol")}>
              Protocol{sortIndicator("protocol")}
            </th>
            <th className="sortable" onClick={() => toggleSort("status")}>
              Status{sortIndicator("status")}
            </th>
            <th className="sortable" onClick={() => toggleSort("loss")}>
              Loss{sortIndicator("loss")}
            </th>
            <th className="sortable" onClick={() => toggleSort("current_ping")}>
              Current Latency{sortIndicator("current_ping")}
            </th>
            <th className="sortable" onClick={() => toggleSort("avg_ping")}>
              Avg Latency{sortIndicator("avg_ping")}
            </th>
            <th className="sortable" onClick={() => toggleSort("tcp")}>
              TCP{sortIndicator("tcp")}
            </th>
            <th>Error</th>
            <th className="sortable" onClick={() => toggleSort("score")}>
              Score{sortIndicator("score")}
            </th>
            <th>Action</th>
          </tr>
        </thead>
        <tbody>
          {sortedRows.map(
            ({ node, rowSelected, address, loss, currentPing, avgPing, tcp, errText, effectiveStatus, effectiveScore }) => (
              <tr
                key={node.id}
                className={`clickable-row${rowSelected ? " selected-row" : ""}`}
                onClick={() => setSelectedId(node.id)}
              >
                <td>
                  <input type="radio" name="selected-node" checked={rowSelected} readOnly />
                </td>
                <td className="mono">{address}</td>
                <td>{node.protocol}</td>
                <td>
                  <span className={`badge status-${effectiveStatus.toLowerCase()}`}>{statusLabel[effectiveStatus]}</span>
                </td>
                <td>{loss === undefined ? "-" : `${formatNumber(loss, 1)}%`}</td>
                <td>
                  <span className={`latency ${latencyClass(currentPing)}`}>{formatLatencyMs(currentPing)}</span>
                </td>
                <td>
                  <span className={`latency ${latencyClass(avgPing)}`}>{formatLatencyMs(avgPing)}</span>
                </td>
                <td>
                  <span className={`latency ${latencyClass(tcp)}`}>{formatLatencyMs(tcp)}</span>
                </td>
                <td className="mono">{errText}</td>
                <td>{effectiveScore.toFixed(1)}</td>
                <td className="row">
                  <button
                    onClick={(event) => {
                      event.stopPropagation();
                      void manualSwitch(node.id);
                    }}
                    disabled={globalBusy}
                  >
                    {busyNodeId === node.id ? "Switching..." : "Switch"}
                  </button>
                  <button
                    onClick={(event) => {
                      event.stopPropagation();
                      void pingNode(node.id);
                    }}
                    disabled={globalBusy || pingBusyMap[node.id]}
                  >
                    {pingBusyMap[node.id] ? "Pinging..." : "Ping"}
                  </button>
                </td>
              </tr>
            )
          )}
        </tbody>
      </table>
    </section>
  );
}
