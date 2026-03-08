import { useEffect, useMemo, useState } from "react";
import { api } from "../lib/api";
import type { Rule, RuleAction, RuleMatchType } from "../lib/types";

interface Props {
  refreshKey: number;
  onMutate: () => void;
}

const EXCEPT_MARKER = "except=";

function findExceptClauseIndex(raw: string): number {
  const lower = raw.toLowerCase();
  let offset = 0;
  while (offset <= lower.length - EXCEPT_MARKER.length) {
    const index = lower.indexOf(EXCEPT_MARKER, offset);
    if (index < 0) return -1;
    const prev = index === 0 ? "" : lower[index - 1] ?? "";
    if (index === 0 || ",;| \n\r\t".includes(prev)) {
      return index;
    }
    offset = index + EXCEPT_MARKER.length;
  }
  return -1;
}

function parseTokenList(raw: string): string[] {
  return raw
    .split(/[,\n\r;|]/)
    .map((chunk) => chunk.trim().replace(/^["']+|["']+$/g, ""))
    .filter((token) => token.length > 0);
}

function normalizeExceptionToken(token: string): string {
  const trimmed = token.trim();
  if (!trimmed.startsWith("!")) return trimmed;
  return trimmed.slice(1).trim();
}

function isLikelyCidr(token: string): boolean {
  const [addr, prefix] = token.split("/");
  if (!addr || prefix === undefined || prefix.trim().length === 0) return false;
  const parsedPrefix = Number(prefix);
  return Number.isInteger(parsedPrefix) && parsedPrefix >= 0 && parsedPrefix <= 128;
}

function validateRulePattern(matchType: RuleMatchType, rawPattern: string): string | null {
  const pattern = rawPattern.trim();
  if (!pattern) {
    return matchType === "global" ? null : "Pattern is required.";
  }

  const exceptIndex = findExceptClauseIndex(pattern);
  const includeRaw =
    exceptIndex >= 0 ? pattern.slice(0, exceptIndex).trim().replace(/[;,| ]+$/, "") : pattern;
  const exceptRaw =
    exceptIndex >= 0
      ? pattern
          .slice(exceptIndex + EXCEPT_MARKER.length)
          .trim()
          .replace(/^[;,| ]+/, "")
      : "";

  const includeTokens: string[] = [];
  const excludeTokens: string[] = [];
  for (const token of parseTokenList(includeRaw)) {
    if (token.startsWith("!")) {
      const cleaned = normalizeExceptionToken(token);
      if (cleaned) excludeTokens.push(cleaned);
      continue;
    }
    includeTokens.push(token);
  }

  if (exceptIndex >= 0) {
    const exceptTokens = parseTokenList(exceptRaw)
      .map(normalizeExceptionToken)
      .filter((token) => token.length > 0);
    if (exceptTokens.length === 0) {
      return "except= requires at least one exception token.";
    }
    excludeTokens.push(...exceptTokens);
  }

  for (const token of [...includeTokens, ...excludeTokens]) {
    if (token.toLowerCase().startsWith(EXCEPT_MARKER)) {
      return "Only one except= clause is supported.";
    }
  }

  if (matchType !== "global" && includeTokens.length === 0) {
    return "Non-global rules require at least one positive pattern.";
  }

  if (matchType === "cidr") {
    for (const token of [...includeTokens, ...excludeTokens]) {
      if (!isLikelyCidr(token)) {
        return `CIDR rule token seems invalid: ${token}`;
      }
    }
  }

  return null;
}

export function RulesPage({ refreshKey, onMutate }: Props) {
  const [rules, setRules] = useState<Rule[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [pattern, setPattern] = useState("*.example.com,!api.example.com");
  const [matchType, setMatchType] = useState<RuleMatchType>("wildcard");
  const [action, setAction] = useState<RuleAction>("PROXY");
  const [testInput, setTestInput] = useState("https://api.example.com/path");
  const [testResult, setTestResult] = useState<string>("");
  const [busy, setBusy] = useState(false);
  const normalizedPattern = useMemo(() => {
    const trimmed = pattern.trim();
    if (trimmed.length > 0) return trimmed;
    return matchType === "global" ? "*" : "";
  }, [matchType, pattern]);
  const patternValidationError = useMemo(
    () => validateRulePattern(matchType, normalizedPattern),
    [matchType, normalizedPattern]
  );

  async function load() {
    setError(null);
    try {
      const result = await api.rules.list();
      setRules(result.items);
    } catch (e) {
      setError((e as Error).message);
    }
  }

  async function addRule() {
    if (patternValidationError) {
      setError(patternValidationError);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await api.rules.save({
        match_type: matchType,
        pattern: normalizedPattern,
        action,
        enabled: true
      });
      onMutate();
      await load();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  async function testRule() {
    setBusy(true);
    setError(null);
    try {
      const result = await api.rules.test(testInput);
      setTestResult(`action=${result.action}; matched=${result.matchedRule?.id ?? "none"}`);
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
      <h2>Rule Management</h2>
      <div className="panel">
        <h3>Add Rule</h3>
        <div className="row wrap">
          <select value={matchType} onChange={(e) => setMatchType(e.target.value as RuleMatchType)}>
            <option value="domain_suffix">Domain Suffix</option>
            <option value="wildcard">Wildcard</option>
            <option value="keyword">Keyword</option>
            <option value="cidr">CIDR</option>
            <option value="global">Global</option>
          </select>
          <input
            value={pattern}
            onChange={(e) => setPattern(e.target.value)}
            placeholder={
              matchType === "global"
                ? "*;except=*.example.com,10.0.0.0/8"
                : "match patterns, use !xxx for exception"
            }
          />
          <select value={action} onChange={(e) => setAction(e.target.value as RuleAction)}>
            <option value="DIRECT">DIRECT</option>
            <option value="PROXY">PROXY</option>
            <option value="BLOCK">BLOCK</option>
          </select>
          <button
            className="primary"
            onClick={() => void addRule()}
            disabled={busy || Boolean(patternValidationError)}
          >
            {busy ? "Saving..." : "Save Rule"}
          </button>
        </div>
        {patternValidationError && <p className="error">{patternValidationError}</p>}
        <p className="subtle">
          Wildcard: <code>*.example.com,!api.example.com</code>. Global fallback:{" "}
          <code>*;except=*.example.com,10.0.0.0/8</code>.
        </p>
      </div>
      <div className="panel">
        <h3>Rule Test</h3>
        <div className="row wrap">
          <input value={testInput} onChange={(e) => setTestInput(e.target.value)} />
          <button onClick={() => void testRule()} disabled={busy}>
            {busy ? "Testing..." : "Test Match"}
          </button>
          <span>{testResult}</span>
        </div>
      </div>
      {error && <p className="error">Rule operation failed: {error}</p>}
      <table>
        <thead>
          <tr>
            <th>Priority</th>
            <th>Type</th>
            <th>Pattern</th>
            <th>Action</th>
            <th>Enabled</th>
          </tr>
        </thead>
        <tbody>
          {rules.map((rule) => (
            <tr key={rule.id}>
              <td>{rule.priority}</td>
              <td>{rule.match_type}</td>
              <td>{rule.pattern}</td>
              <td>{rule.action}</td>
              <td>{String(rule.enabled)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </section>
  );
}
