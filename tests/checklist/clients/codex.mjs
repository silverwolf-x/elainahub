// Codex：app-server 接口。
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { cleanEnv, lines, start } from "../process.mjs";

// 只放行读文件、echo 和等待，其余命令一律拒绝。
const SAFE = /^['"]?(Start-Sleep -Seconds \d+|sleep \d+|echo \w+|(Get-Content|cat|type)( -Raw| -LiteralPath| -Path| -Encoding \w+)* ['"]?(\.[\\/])?[\w-]+\.txt['"]?( -Raw| -Encoding \w+)*)['"]?$/i;

export default {
  command: "codex",
  cannot: {},
  async open({ hub, command, home, work, model, childModel, needs, auto }) {
    writeFileSync(join(home, "config.toml"), [
      'model_provider = "checklist"', "project_doc_max_bytes = 0", 'model_reasoning_effort = "medium"', 'model_reasoning_summary = "detailed"', "model_supports_reasoning_summaries = true",
      "[model_providers.checklist]", 'name = "checklist"', 'base_url = "' + hub.base + '/v1"', 'wire_api = "responses"', 'env_key = "CHECKLIST_GATEWAY"', "[analytics]", "enabled = false", ""].join("\n"));
    const child = start(command[0], [...command.slice(1), "app-server"], { cwd: work, env: cleanEnv(home, { CODEX_HOME: home, CHECKLIST_GATEWAY: hub.key }) });
    const waiting = new Map();
    let on, done, final, errors, thread, turn, next = 0, switched;
    const rpc = (method, params) => new Promise((resolve, reject) => {
      const id = ++next, timer = setTimeout(() => reject(new Error("Codex " + method + " 30 秒没回应：" + child.tail())), 30_000);
      waiting.set(id, (m) => { clearTimeout(timer); m.error ? reject(new Error("Codex " + method + "：" + JSON.stringify(m.error))) : resolve(m.result); });
      send({ id, method, params });
    });
    const kind = { commandExecution: "tool", imageView: "tool", webSearch: "search", collabAgentToolCall: "agent" };
    const send = lines(child, (m) => {
      if (m.id !== undefined && m.method) {
        const command = String(m.params?.command ?? "").replace(/^.*?-Command\s+/, "");
        const allow = m.method === "item/commandExecution/requestApproval" && SAFE.test(command);
        if (!allow) on?.declined(command || m.method);
        return send({ id: m.id, result: { decision: allow ? "accept" : "decline" } });
      }
      if (m.id !== undefined) { waiting.get(m.id)?.(m); return waiting.delete(m.id); }
      const p = m.params ?? {};
      if (!on || (p.threadId && p.threadId !== thread)) return;
      if (m.method === "item/agentMessage/delta") on.text(p.delta);
      else if (/reasoning.*delta/i.test(m.method)) on.thought(p.delta ?? "");
      else if (m.method === "item/started" && kind[p.item.type]) on.tool(p.item.id, kind[p.item.type], p.item.tool ?? p.item.type);
      else if (m.method === "item/completed") {
        if (p.item.type === "agentMessage") final += p.item.text;
        if (p.item.type === "contextCompaction") on.compacted({ auto: true });
        if (kind[p.item.type]) { on.tool(p.item.id, kind[p.item.type], p.item.tool ?? p.item.type); on.toolEnd(p.item.id, p.item.aggregatedOutput ?? "", p.item.status === "failed"); }
      } else if (m.method === "error") errors.push(JSON.stringify(p).slice(0, 300));
      else if (m.method === "turn/completed") done({ final, error: p.turn.status === "completed" ? undefined : p.turn.status + " " + (errors.at(-1) ?? JSON.stringify(p.turn.error)) });
    });
    const begin = (events, call) => new Promise((resolve, reject) => { on = events; done = resolve; final = ""; errors = []; turn = undefined; call().catch(reject); });
    await rpc("initialize", { clientInfo: { name: "checklist", version: "1" } });
    send({ method: "initialized" });
    thread = (await rpc("thread/start", { model, modelProvider: "checklist", cwd: work, approvalPolicy: "untrusted", sandbox: "read-only",
      config: { ...(needs.includes("search") && { web_search: "live" }), ...(auto && { model_auto_compact_token_limit: 5000 }) } })).thread.id;
    return {
      child, sleepCommand: process.platform === "win32" ? "Start-Sleep -Seconds 20" : "sleep 20",
      prompt: (events, text, images) => begin(events, async () => {
        turn = (await rpc("turn/start", { threadId: thread, ...(switched && { model: switched }), input: [{ type: "text", text }, ...images.map((i) => ({ type: "localImage", path: i.path }))] })).turn.id;
      }),
      // 按停失败会写进标准错误的末尾，这一轮随后按超时处理。
      cancel: () => void (turn && rpc("turn/interrupt", { threadId: thread, turnId: turn }).catch((error) => errors.push(error.message))),
      setModel: async (model) => { switched = model; },
      async compact() {
        let compacted = false;
        const end = await begin({ text() {}, thought() {}, tool() {}, toolEnd() {}, declined() {}, compacted() { compacted = true; } }, () => rpc("thread/compact/start", { threadId: thread }));
        return { error: end.error ?? (compacted ? undefined : "客户端没报告压缩完成") };
      },
      delegate: (tasks) => "用 spawn_agent 工具同时启动 " + tasks.length + " 个子代理" + (childModel === model ? "" : "，model 参数填 " + childModel + "，不带历史") + "，等它们都完成：\n" + tasks.map((t, i) => i + 1 + ". " + t).join("\n"),
    };
  },
};
