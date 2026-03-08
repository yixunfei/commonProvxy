import { invoke } from "@tauri-apps/api/core";
import type {
  ApiResponse,
  ConfigModel,
  NodeChangeIpResult,
  NodePingBatchResult,
  NodePingResult,
  Paged,
  ProxyNode,
  Rule,
  RuleTestResult,
  RuntimeEvent,
  RuntimeStatus,
  Source
} from "./types";

const CLIENT_ERROR_LOG_KEY = "commonproxy_client_errors";
const MAX_CLIENT_ERROR_LOGS = 200;

function readRawClientErrorLogs(): RuntimeEvent[] {
  if (typeof window === "undefined") return [];
  try {
    const raw = window.localStorage.getItem(CLIENT_ERROR_LOG_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed as RuntimeEvent[];
  } catch {
    return [];
  }
}

function saveRawClientErrorLogs(items: RuntimeEvent[]) {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(CLIENT_ERROR_LOG_KEY, JSON.stringify(items.slice(0, MAX_CLIENT_ERROR_LOGS)));
  } catch {
    // ignore local storage failure
  }
}

export function readClientErrorLogs(): RuntimeEvent[] {
  return readRawClientErrorLogs();
}

export function clearClientErrorLogs(): number {
  const existing = readRawClientErrorLogs();
  saveRawClientErrorLogs([]);
  return existing.length;
}

function appendClientErrorLog(command: string, code: string, message: string, details: unknown, args?: Record<string, unknown>) {
  const logItem: RuntimeEvent = {
    id: `${Date.now()}-${Math.random().toString(36).slice(2, 10)}`,
    event_type: "client.api_error",
    level: "ERROR",
    created_at: new Date().toISOString(),
    payload: {
      command,
      code,
      message,
      details: details ?? null,
      args: args ?? null
    }
  };
  const existing = readRawClientErrorLogs();
  saveRawClientErrorLogs([logItem, ...existing]);
}

function stringifyDetails(details: unknown): string {
  if (details === undefined || details === null) return "";
  if (typeof details === "string") return details;
  try {
    return JSON.stringify(details, null, 2);
  } catch {
    return String(details);
  }
}

function buildErrorMessage(code: string, message: string, details?: unknown): string {
  const detailText = stringifyDetails(details);
  if (!detailText) return `${code}: ${message}`;
  return `${code}: ${message}\nDetails:\n${detailText}`;
}

export class ApiCallError extends Error {
  code: string;
  details?: unknown;
  command: string;

  constructor(command: string, code: string, message: string, details?: unknown) {
    super(buildErrorMessage(code, message, details));
    this.name = "ApiCallError";
    this.command = command;
    this.code = code;
    this.details = details;
  }
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    const response = await invoke<ApiResponse<T>>(cmd, args);
    if (!response.ok) {
      appendClientErrorLog(
        cmd,
        response.error?.code ?? "E_UNKNOWN",
        response.error?.message ?? "Unknown error",
        response.error?.details,
        args
      );
      throw new ApiCallError(
        cmd,
        response.error?.code ?? "E_UNKNOWN",
        response.error?.message ?? "Unknown error",
        response.error?.details
      );
    }
    if (response.data === undefined) {
      throw new ApiCallError(cmd, "E_EMPTY_RESPONSE", "API returned no data", { cmd });
    }
    return response.data as T;
  } catch (error) {
    if (error instanceof ApiCallError) {
      throw error;
    }
    const message = error instanceof Error ? error.message : String(error);
    appendClientErrorLog(cmd, "E_INVOKE_FAILED", message, { runtime: "tauri_invoke" }, args);
    throw new ApiCallError(cmd, "E_INVOKE_FAILED", message, {
      cmd,
      args,
      runtime: "tauri_invoke"
    });
  }
}

export const api = {
  runtime: {
    start: () => call<RuntimeStatus>("runtime_start"),
    stop: () => call<RuntimeStatus>("runtime_stop"),
    status: () => call<RuntimeStatus>("runtime_status")
  },
  nodes: {
    list: (filter?: Record<string, unknown>, sort?: Record<string, unknown>, page?: Record<string, unknown>) =>
      call<Paged<ProxyNode>>("nodes_list", { filter, sort, page }),
    switch: (nodeId: string) => call<{ ok: boolean }>("nodes_switch", { nodeId }),
    changeIp: () => call<NodeChangeIpResult>("nodes_change_ip"),
    lock: (nodeId: string | null) => call<{ ok: boolean }>("nodes_lock", { nodeId }),
    updateCredential: (nodeId: string, credential: { username: string; password: string }) =>
      call<{ ok: boolean }>("nodes_update_credential", { nodeId, credential }),
    testAuth: (nodeId: string) =>
      call<{ ok: boolean; errorCode?: string | null }>("nodes_test_auth", { nodeId }),
    ping: (nodeId: string, count = 2) =>
      call<NodePingResult>("nodes_ping", { nodeId, count }),
    pingBatch: (nodeIds: string[], count = 1) =>
      call<NodePingBatchResult>("nodes_ping_batch", { nodeIds, count })
  },
  sources: {
    list: () => call<{ items: Source[] }>("sources_list"),
    discover: (topicUrl?: string, pageLimit?: number) =>
      call<{ taskId: string }>("sources_discover", { topicUrl, pageLimit }),
    refresh: (sourceId?: string | null) => call<{ taskId: string }>("sources_refresh", { sourceId }),
    add: (url: string, name?: string) =>
      call<{ id: string }>("sources_add", { input: { url, name } }),
    update: (input: { id: string; url?: string; name?: string; enabled?: boolean }) =>
      call<{ ok: boolean }>("sources_update", { input }),
    remove: (sourceId: string) => call<{ ok: boolean }>("sources_delete", { sourceId }),
    connect: (sourceId: string, refreshFirst = true, lockNode = true) =>
      call<{ ok: boolean; nodeId: string; state: string; lockedNodeId?: string | null }>("sources_connect", {
        sourceId,
        refreshFirst,
        lockNode
      })
  },
  rules: {
    list: () => call<{ items: Rule[] }>("rules_list"),
    save: (rule: Partial<Rule>) => call<{ id: string }>("rules_save", { rule }),
    reorder: (ids: string[]) => call<{ ok: boolean }>("rules_reorder", { ids }),
    test: (input: string) => call<RuleTestResult>("rules_test", { input })
  },
  events: {
    list: (type?: string, level?: string, page?: Record<string, unknown>) =>
      call<Paged<RuntimeEvent>>("events_list", { type, level, page }),
    clear: () => call<{ ok: boolean; removed: number }>("events_clear")
  },
  config: {
    get: () => call<{ config: ConfigModel }>("config_get"),
    update: (patch: Record<string, unknown>) => call<{ ok: boolean }>("config_update", { patch }),
    export: (format: "yaml" | "json") => call<{ content: string }>("config_export", { format }),
    import: (content: string) => call<{ ok: boolean; errors?: Record<string, string> }>("config_import", { content })
  }
};
