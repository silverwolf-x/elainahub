// DeepSeek Harness（DSH）：SDK 接口，四种格式都走设置里的“自定义提供商”。
import { randomUUID } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { cleanEnv, lines, start } from "../process.mjs";

const API = { messages: ["anthropic-messages", ""], responses: ["openai-responses", "/v1"], chat: ["openai-completions", "/v1"], gemini: ["google-generative-ai", "/v1beta"] };
const WINDOW = 200_000, WINDOWS = process.platform === "win32", KEY = "CHECKLIST_GATEWAY";
const SLEEP = WINDOWS ? "Start-Sleep -Seconds 20" : "sleep 20";

// 整棵插件树都写在这里，没写的一概不加载：电脑操作、浏览器、终端面板、插件管理、遥测、日志上传、远程配置、定时任务、记忆都不在里面。
function plugins({ hub, format, home, models, model, childModel, needs, auto }) {
  const [api, suffix] = API[format], shell = WINDOWS ? "pwsh" : "bash";
  const entry = (id) => ({ id, contextWindow: WINDOW, maxTokens: 8192, input: ["text", "image"], reasoningEfforts: { low: "low", medium: "medium", high: "high" }, ...(format === "messages" && id.startsWith("claude") && { compat: { forceAdaptiveThinking: true } }) });
  return {
    "sdk-app": {}, "sdk-jsonrpc-server": {}, llm: {}, "llm-retry": {}, "session-store": {}, "session-projection": {}, "session-persistence-jsonl": { root: join(home, "sessions") }, "session-data-persisted": {},
    "system-prompt": { personaPrefix: "You are a coding agent powered by the {{model}} model." }, tools: {}, "tool-registry-native": {}, agent: {}, "agent-loop": {}, "token-meter": {},
    "fs-local": {}, "attachment-local": {}, "working-directory": {}, "working-directory-context": {}, "tool-fs": { write: false, edit: false },
    "llm-pi-ai": { providers: { checklist: { api, baseURL: hub.base + suffix, apiKeyEnv: KEY, reasoning: "medium", models: [...new Set([...models, childModel ?? model])].map(entry) } } },
    commands: {}, "command-compact": {}, "compaction-basic": auto ? { thresholdRatio: 20_000 / WINDOW } : { auto: false },
    ...(needs.includes("shell") && { "subprocess-local": {}, "shell-env": {}, [shell + "-local"]: {}, ["tool-" + shell]: { enableRunInBackground: false } }),
    ...(needs.includes("search") && { web: { searchProvider: "deepseek-official" }, "deepseek-auth": {}, "web-search-deepseek": { apiKeyEnv: KEY, baseURL: hub.base + "/v1", model }, "tool-web": { fetch: false, searchTimeoutMs: 60_000 } }),
    ...(childModel && { subagent: {}, "subagent-spawn-in-process": { providerName: "spawn" }, "tool-subagent": { provider: "spawn", agentOptions: { provider: "checklist", model: childModel } } }),
  };
}

export default {
  command: "dsh",
  async open(options) {
    // 会话号会当成缓存键发给上游，写死的话几次运行会在上游串到一起。
    const { hub, command, home, work, model } = options, profile = join(home, "profiles", "checklist"), SESSION = randomUUID();
    mkdirSync(profile, { recursive: true });
    writeFileSync(join(profile, "package.json"), JSON.stringify({ name: "checklist", private: true, dsh: { profile: { bundles: [] } } }));
    const tree = Object.entries(plugins(options)).map(([id, config]) => ({ id, name: "@deepseek-ai/dsh-" + id, config }));
    tree.push({ id: "timer", name: "@deepseek-ai/cordis-plugin-timer" }, { id: "checklist", name: fileURLToPath(new URL("dsh-plugin.mjs", import.meta.url)), config: { command: SLEEP } });
    writeFileSync(join(profile, "cordis.patch.yml"), JSON.stringify([{ insert: tree }], null, 1)); // JSON 也是合法的 YAML。
    const child = start(command[0], [...command.slice(1), "--profile", "checklist"], { cwd: work, env: cleanEnv(home, { DSH_HOME: home, DSH_TELEMETRY_DISABLED: "1", [KEY]: hub.key }) });
    const waiting = new Map(), agents = [];
    let on, final, error, packError, switched, next = 0;
    const text = (content) => content.map((c) => c.text ?? "[" + c.type + "]").join("");
    const seen = {
      "tool/call"(e) { if (e.name === "subagent") agents.push(e.callId); on.tool(e.callId, { subagent: "agent", web_search: "search" }[e.name] ?? "tool", e.name); },
      // 派子代理的工具一启动就返回，等子代理跑完才算这个工具结束。
      "tool/result"({ message: m }) { if (!agents.includes(m.toolCallId) || m.isError) on.toolEnd(m.toolCallId, text(m.content), m.isError); },
      "assistant/message"({ message }) { final += message.content.filter((c) => c.type === "text").map((c) => c.text).join(""); },
      "turn/end"({ reason }) { error = reason.kind === "completed" ? undefined : (reason.error?.message ?? reason.kind); },
      "compaction/end"(e) { packError = e.error; if (!e.sourceCommandId) on.compacted({ auto: true, error: e.error }); },
    };
    const send = lines(child, ({ id, method, params: p, ...reply }) => {
      if (id !== undefined) { waiting.get(id)?.(reply); return waiting.delete(id); }
      if (method === "checklist/model") return switched.resolve();
      if (method === "checklist/failed") return p.action === "model" ? switched.reject(new Error(p.message)) : (error = p.message);
      if (!on) return;
      if (method === "checklist/declined") on.declined(p.command);
      if (method === "subagent.finished") on.toolEnd(agents.shift(), text(p.lastAssistantMessage ?? []), p.status !== "ok");
      if (p.sessionId !== SESSION) return; // 子代理自己的消息不算主代理说的话。
      if (method === "checklist/delta") p.type === "text-delta" ? on.text(p.text) : on.thought(p.text);
      if (method === "session.event") seen[p.event.type]?.(p.event.data);
    });
    const rpc = (method, params) => new Promise((resolve, reject) => {
      waiting.set(++next, (m) => m.error ? reject(new Error("DSH " + method + "：" + m.error.message)) : resolve(m.result));
      send({ jsonrpc: "2.0", id: next, method, params });
    });
    const query = (...contentBlocks) => rpc("session/query", { sessionId: SESSION, contentBlocks });
    await Promise.race([rpc("initialize", { cwd: work, provider: "checklist", model, reasoningEffort: "medium" }), child.gone.then((why) => { throw new Error(why + " " + child.tail().slice(-500)); })]);
    return {
      child, searchTool: "web_search", sleepCommand: SLEEP,
      async prompt(events, message, images) {
        on = events; final = ""; error = undefined; agents.length = 0;
        await query(...images.map((i) => ({ type: "image", mimeType: "image/png", data: i.data.toString("base64") })), { type: "text", text: message });
        await rpc("session/wait", { sessionId: SESSION });
        return { final, error };
      },
      cancel: () => send({ method: "checklist/cancel", params: { sessionId: SESSION } }),
      setModel: (id) => new Promise((resolve, reject) => { switched = { resolve, reject }; send({ method: "checklist/model", params: { sessionId: SESSION, provider: "checklist", model: id, reasoningEffort: "medium" } }); }),
      async compact() {
        packError = undefined;
        const { execution: { result } } = await query({ type: "text", text: "/compact" });
        if (/^No compactable history/.test(result.text)) return { unmet: result.text };
        return { error: result.kind === "error" ? packError ?? result.text : undefined };
      },
      delegate: (tasks) => "在同一次回复里调用 " + tasks.length + " 次 subagent 工具，每次派一个子代理，等它们都交回结果：\n" + tasks.map((t, i) => i + 1 + ". " + t).join("\n"),
    };
  },
};
