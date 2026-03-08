import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { ConfigModel } from "../lib/types";

interface Props {
  refreshKey: number;
  onMutate: () => void;
}

function toNumber(value: string, fallback = 0): number {
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : fallback;
}

export function SettingsPage({ refreshKey, onMutate }: Props) {
  const [config, setConfig] = useState<ConfigModel | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [importText, setImportText] = useState("");
  const [exportText, setExportText] = useState("");

  async function load() {
    setError(null);
    try {
      const result = await api.config.get();
      setConfig(result.config);
    } catch (e) {
      setError((e as Error).message);
    }
  }

  async function save() {
    if (!config) return;
    setBusy(true);
    setError(null);
    try {
      await api.config.update(config as unknown as Record<string, unknown>);
      onMutate();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  async function exportConfig() {
    setBusy(true);
    setError(null);
    try {
      const result = await api.config.export("yaml");
      setExportText(result.content);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  async function importConfig() {
    setBusy(true);
    setError(null);
    try {
      await api.config.import(importText);
      onMutate();
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    void load();
  }, [refreshKey]);

  return (
    <section className="page">
      <h2>Settings</h2>
      {error && (
        <div className="error-block">
          <p className="error">Settings operation failed</p>
          <pre>{error}</pre>
        </div>
      )}

      {config && (
        <div className="panel">
          <h3>Core</h3>
          <div className="row wrap">
            <label>
              HTTP Listen
              <input
                value={config.proxy.http_listen}
                onChange={(e) =>
                  setConfig({ ...config, proxy: { ...config.proxy, http_listen: e.target.value } })
                }
              />
            </label>
            <label>
              SOCKS5 Listen
              <input
                value={config.proxy.socks5_listen}
                onChange={(e) =>
                  setConfig({ ...config, proxy: { ...config.proxy, socks5_listen: e.target.value } })
                }
              />
            </label>
            <label>
              Ping Enabled
              <input
                type="checkbox"
                checked={config.health_check.ping_enabled}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    health_check: { ...config.health_check, ping_enabled: e.target.checked }
                  })
                }
              />
            </label>
            <label>
              Ping Timeout (ms)
              <input
                type="number"
                min={100}
                value={config.health_check.ping_timeout_ms}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    health_check: {
                      ...config.health_check,
                      ping_timeout_ms: toNumber(e.target.value, config.health_check.ping_timeout_ms)
                    }
                  })
                }
              />
            </label>
            <label>
              Health Timeout (ms)
              <input
                type="number"
                min={100}
                value={config.health_check.timeout_ms}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    health_check: {
                      ...config.health_check,
                      timeout_ms: toNumber(e.target.value, config.health_check.timeout_ms)
                    }
                  })
                }
              />
            </label>
            <label>
              Source Request Timeout (ms)
              <input
                type="number"
                min={1000}
                value={config.source.request_timeout_ms}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    source: {
                      ...config.source,
                      request_timeout_ms: toNumber(e.target.value, config.source.request_timeout_ms)
                    }
                  })
                }
              />
            </label>
            <label>
              Source Task Timeout (sec)
              <input
                type="number"
                min={1}
                value={config.source.task_timeout_sec}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    source: {
                      ...config.source,
                      task_timeout_sec: toNumber(e.target.value, config.source.task_timeout_sec)
                    }
                  })
                }
              />
            </label>
            <label>
              Topic Max Pages
              <input
                type="number"
                min={1}
                max={30}
                value={config.source.topic_max_pages}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    source: {
                      ...config.source,
                      topic_max_pages: toNumber(e.target.value, config.source.topic_max_pages)
                    }
                  })
                }
              />
            </label>
            <label>
              GitHub Token
              <input
                type="password"
                value={config.source.github_token}
                onChange={(e) =>
                  setConfig({ ...config, source: { ...config.source, github_token: e.target.value } })
                }
              />
            </label>
          </div>
        </div>
      )}

      {config && (
        <div className="panel">
          <h3>Auto Switch</h3>
          <div className="row wrap">
            <label>
              Enabled
              <input
                type="checkbox"
                checked={config.switch.auto_switch_enabled}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    switch: { ...config.switch, auto_switch_enabled: e.target.checked }
                  })
                }
              />
            </label>
            <label>
              Latency Threshold (ms)
              <input
                type="number"
                min={50}
                value={config.switch.auto_switch_latency_ms}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    switch: {
                      ...config.switch,
                      auto_switch_latency_ms: toNumber(e.target.value, config.switch.auto_switch_latency_ms)
                    }
                  })
                }
              />
            </label>
            <label>
              Loss Threshold (%)
              <input
                type="number"
                min={0}
                max={100}
                step={0.1}
                value={config.switch.auto_switch_loss_percent}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    switch: {
                      ...config.switch,
                      auto_switch_loss_percent: toNumber(e.target.value, config.switch.auto_switch_loss_percent)
                    }
                  })
                }
              />
            </label>
            <label>
              Check Interval (sec)
              <input
                type="number"
                min={1}
                value={config.switch.auto_switch_check_interval_sec}
                onChange={(e) =>
                  setConfig({
                    ...config,
                    switch: {
                      ...config.switch,
                      auto_switch_check_interval_sec: toNumber(
                        e.target.value,
                        config.switch.auto_switch_check_interval_sec
                      )
                    }
                  })
                }
              />
            </label>
            <button className="primary" onClick={() => void save()} disabled={busy}>
              {busy ? "Saving..." : "Save Config"}
            </button>
          </div>
          <p className="subtle">
            If runtime is already running, restart runtime after changing auto-switch settings to apply
            immediately.
          </p>
        </div>
      )}

      <div className="panel">
        <h3>Export</h3>
        <button onClick={() => void exportConfig()} disabled={busy}>
          {busy ? "Processing..." : "Export YAML"}
        </button>
        <textarea rows={8} value={exportText} readOnly />
      </div>

      <div className="panel">
        <h3>Import</h3>
        <textarea rows={8} value={importText} onChange={(e) => setImportText(e.target.value)} />
        <button onClick={() => void importConfig()} disabled={busy}>
          {busy ? "Processing..." : "Import and Apply"}
        </button>
      </div>

      <div className="panel">
        <h3>Legal Notice</h3>
        <p className="subtle">
          Please read <code>docs/DISCLAIMER.md</code> and <code>docs/LEGAL_USAGE_POLICY.md</code>.
        </p>
      </div>
    </section>
  );
}
