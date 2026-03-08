import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { Source } from "../lib/types";

interface Props {
  refreshKey: number;
  onMutate: () => void;
}

type BusyAction =
  | "global-discover"
  | "add-source"
  | "parse-source"
  | "connect-source"
  | "update-source"
  | "delete-source"
  | null;

function statusClass(status?: string | null) {
  const s = (status ?? "").toLowerCase();
  if (s.startsWith("ok")) return "status-up";
  if (s.includes("not_modified")) return "status-new";
  if (s.includes("timeout")) return "status-cooldown";
  if (s.includes("failed") || s.includes("error")) return "status-error";
  if (s.includes("discover")) return "status-checking";
  return "status-stopped";
}

export function SourcesPage({ refreshKey, onMutate }: Props) {
  const [sources, setSources] = useState<Source[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busySourceId, setBusySourceId] = useState<string | null>(null);
  const [busyAction, setBusyAction] = useState<BusyAction>(null);

  const [topicUrl, setTopicUrl] = useState("https://github.com/topics/freeproxylist");
  const [pageLimit, setPageLimit] = useState(10);

  const [addUrl, setAddUrl] = useState("https://github.com/");
  const [addName, setAddName] = useState("");

  const [editingSourceId, setEditingSourceId] = useState<string | null>(null);
  const [editName, setEditName] = useState("");
  const [editUrl, setEditUrl] = useState("");
  const [editEnabled, setEditEnabled] = useState(true);

  async function load() {
    setError(null);
    try {
      const result = await api.sources.list();
      setSources(result.items);
    } catch (e) {
      setError((e as Error).message);
    }
  }

  async function discoverAndRefresh() {
    try {
      setBusyAction("global-discover");
      setBusySourceId(null);
      await api.sources.discover(topicUrl, pageLimit);
      await api.sources.refresh(null);
      onMutate();
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusyAction(null);
    }
  }

  async function addSource() {
    if (addUrl.trim().length === 0) {
      setError("Source URL is required.");
      return;
    }
    try {
      setBusyAction("add-source");
      setBusySourceId(null);
      await api.sources.add(addUrl.trim(), addName.trim() || undefined);
      setAddName("");
      onMutate();
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusyAction(null);
    }
  }

  async function parseSourceToNodes(sourceId: string) {
    try {
      setBusyAction("parse-source");
      setBusySourceId(sourceId);
      await api.sources.refresh(sourceId);
      onMutate();
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusyAction(null);
      setBusySourceId(null);
    }
  }

  async function connectSource(sourceId: string) {
    try {
      setBusyAction("connect-source");
      setBusySourceId(sourceId);
      await api.sources.connect(sourceId, true, true);
      onMutate();
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusyAction(null);
      setBusySourceId(null);
    }
  }

  function startEdit(source: Source) {
    setEditingSourceId(source.id);
    setEditName(source.name ?? "");
    setEditUrl(source.url ?? "");
    setEditEnabled(Boolean(source.enabled));
  }

  function cancelEdit() {
    setEditingSourceId(null);
    setEditName("");
    setEditUrl("");
    setEditEnabled(true);
  }

  async function saveEdit(sourceId: string) {
    if (editUrl.trim().length === 0) {
      setError("Source URL is required.");
      return;
    }
    try {
      setBusyAction("update-source");
      setBusySourceId(sourceId);
      await api.sources.update({
        id: sourceId,
        name: editName.trim(),
        url: editUrl.trim(),
        enabled: editEnabled
      });
      cancelEdit();
      onMutate();
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusyAction(null);
      setBusySourceId(null);
    }
  }

  async function deleteSource(source: Source) {
    if (typeof window !== "undefined") {
      const ok = window.confirm(`Delete source "${source.name}"?`);
      if (!ok) return;
    }
    try {
      setBusyAction("delete-source");
      setBusySourceId(source.id);
      await api.sources.remove(source.id);
      if (editingSourceId === source.id) {
        cancelEdit();
      }
      onMutate();
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusyAction(null);
      setBusySourceId(null);
    }
  }

  useEffect(() => {
    void load();
  }, [refreshKey]);

  return (
    <section className="page">
      <h2>Source Management</h2>

      <div className="panel">
        <h3>Discover by Topic</h3>
        <div className="row wrap">
          <input value={topicUrl} onChange={(e) => setTopicUrl(e.target.value)} />
          <input
            type="number"
            min={1}
            max={30}
            value={pageLimit}
            onChange={(e) => setPageLimit(Math.max(1, Math.min(30, Number(e.target.value) || 1)))}
          />
          <button className="primary" onClick={() => void discoverAndRefresh()} disabled={busyAction !== null}>
            {busyAction === "global-discover" ? "Running..." : "Discover and Refresh"}
          </button>
        </div>
      </div>

      <div className="panel">
        <h3>Add Source</h3>
        <div className="row wrap">
          <input value={addUrl} onChange={(e) => setAddUrl(e.target.value)} placeholder="GitHub repo/raw URL" />
          <input value={addName} onChange={(e) => setAddName(e.target.value)} placeholder="Optional display name" />
          <button className="primary" onClick={() => void addSource()} disabled={busyAction !== null}>
            {busyAction === "add-source" ? "Adding..." : "Add"}
          </button>
        </div>
      </div>

      {error && <p className="error">Source operation failed: {error}</p>}
      {sources.length === 0 && <p className="empty-tip">No sources yet. Discover or add one first.</p>}

      <table>
        <thead>
          <tr>
            <th>Name</th>
            <th>Type</th>
            <th>URL</th>
            <th>Enabled</th>
            <th>Nodes</th>
            <th>UP</th>
            <th>Status</th>
            <th>Last Fetch</th>
            <th>Actions</th>
          </tr>
        </thead>
        <tbody>
          {sources.map((source) => {
            const sourceBusy = busySourceId === source.id;
            const isEditing = editingSourceId === source.id;
            return (
              <tr key={source.id}>
                <td>
                  {isEditing ? (
                    <input value={editName} onChange={(e) => setEditName(e.target.value)} />
                  ) : (
                    source.name
                  )}
                </td>
                <td>{source.type}</td>
                <td className="mono">
                  {isEditing ? (
                    <input value={editUrl} onChange={(e) => setEditUrl(e.target.value)} />
                  ) : (
                    source.url
                  )}
                </td>
                <td>
                  {isEditing ? (
                    <input type="checkbox" checked={editEnabled} onChange={(e) => setEditEnabled(e.target.checked)} />
                  ) : (
                    String(source.enabled)
                  )}
                </td>
                <td>{source.node_count ?? 0}</td>
                <td>{source.up_count ?? 0}</td>
                <td>
                  <span className={`badge ${statusClass(source.last_status)}`}>{source.last_status ?? "-"}</span>
                </td>
                <td>{source.last_fetch_at ?? "-"}</td>
                <td className="row wrap">
                  <button disabled={busyAction !== null} onClick={() => void parseSourceToNodes(source.id)}>
                    {sourceBusy && busyAction === "parse-source" ? "Parsing..." : "Parse"}
                  </button>
                  <button className="primary" disabled={busyAction !== null} onClick={() => void connectSource(source.id)}>
                    {sourceBusy && busyAction === "connect-source" ? "Connecting..." : "Connect"}
                  </button>
                  {isEditing ? (
                    <>
                      <button disabled={busyAction !== null} onClick={() => void saveEdit(source.id)}>
                        {sourceBusy && busyAction === "update-source" ? "Saving..." : "Save"}
                      </button>
                      <button disabled={busyAction !== null} onClick={cancelEdit}>
                        Cancel
                      </button>
                    </>
                  ) : (
                    <button disabled={busyAction !== null} onClick={() => startEdit(source)}>
                      Edit
                    </button>
                  )}
                  <button disabled={busyAction !== null} onClick={() => void deleteSource(source)}>
                    {sourceBusy && busyAction === "delete-source" ? "Deleting..." : "Delete"}
                  </button>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </section>
  );
}
