// Codex：app-server 接口。
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { cleanEnv, lines, start } from "../process.mjs";

export default {
  command: "codex",
  // 网关不转换独立搜索，强制转换会直接回 400，所以 GPT 渠道的搜索项走直连。
  direct: "GPT",
  async open({ hub, command, home, work, model, childModel, needs, auto }) {
    const standalone = needs.includes("search") && model.startsWith("gpt-");
    writeFileSync(join(home, "config.toml"), [
      'model_provider = "checklist"', "project_doc_max_bytes = 0", 'model_reasoning_effort = "medium"', 'model_reasoning_summary = "detailed"', "model_supports_reasoning_summaries = true",
      "[model_providers.checklist]", 'name = "checklist"', 'base_url = "' + hub.base + '/v1"', 'wire_api = "responses"', 'env_key = "CHECKLIST_GATEWAY"',
      // Codex 对 GPT 模型不声明普通搜索工具，开了这项才有独立搜索，走 /alpha/search。别的模型不开，否则测不到搜索工具的转换。
      ...(standalone ? ["supports_standalone_web_search = true"] : []), "[analytics]", "enabled = false",
      // 不列举命令，交给 Codex 的只读沙箱挡写入和联网。Windows 上不写这一项，read-only 什么都不挡。
      "[windows]", 'sandbox = "unelevated"', ""].join("\n"));
    const child = start(command[0], [...command.slice(1), "app-server"], { cwd: work, env: cleanEnv(home, { CODEX_HOME: home, CHECKLIST_GATEWAY: hub.key }) });
    const waiting = new Map(), children = new Map();
    let on, done, final, errors, blocked, thread, turn, next = 0, switched;
    const rpc = (method, params) => new Promise((resolve, reject) => {
      const id = ++next, timer = setTimeout(() => reject(new Error("Codex " + method + " 30 秒没回应：" + child.tail())), 30_000);
      waiting.set(id, (m) => { clearTimeout(timer); m.error ? reject(new Error("Codex " + method + "：" + JSON.stringify(m.error))) : resolve(m.result); });
      send({ id, method, params });
    });
    const kind = { commandExecution: "tool", imageView: "tool", webSearch: "search", collabAgentToolCall: "agent" };
    const send = lines(child, (m) => {
      if (m.id !== undefined && m.method) {
        // 设了不询问，还来问就是意料之外的动作，拒绝，让这一轮重来。
        on?.declined(m.method);
        return send({ id: m.id, result: { decision: "decline" } });
      }
      if (m.id !== undefined) { waiting.get(m.id)?.(m); return waiting.delete(m.id); }
      const p = m.params ?? {};
      if (m.method === "turn/started") p.threadId === thread ? (turn = p.turn.id) : children.set(p.threadId, p.turn.id);
      if (m.method === "turn/completed") children.delete(p.threadId);
      if (!on || (p.threadId && p.threadId !== thread)) return;
      if (m.method === "item/agentMessage/delta") on.text(p.delta);
      else if (/reasoning.*delta/i.test(m.method)) on.thought(p.delta ?? "");
      else if (m.method === "item/started" && kind[p.item.type]) on.tool(p.item.id, kind[p.item.type], p.item.tool ?? p.item.type);
      else if (m.method === "item/completed") {
        if (p.item.type === "agentMessage") final += p.item.text;
        // 沙箱挡下的命令只表现为失败，没有专门的标记，按系统的拒绝访问文字认。后面有命令成功就不算。
        if (p.item.type === "commandExecution") blocked = p.item.exitCode === 0 ? undefined : /denied|PermissionDenied|拒绝访问|sandbox/i.test(p.item.aggregatedOutput ?? "") ? p.item.command : blocked;
        if (p.item.type === "contextCompaction") on.compacted({ auto: true });
        if (kind[p.item.type]) { on.tool(p.item.id, kind[p.item.type], p.item.tool ?? p.item.type); on.toolEnd(p.item.id, p.item.aggregatedOutput ?? "", p.item.status === "failed"); }
      } else if (m.method === "error") errors.push(JSON.stringify(p).slice(0, 300));
      else if (m.method === "turn/completed") { if (blocked) on.declined(blocked); done({ final, error: p.turn.status === "completed" ? undefined : p.turn.status + " " + (errors.at(-1) ?? JSON.stringify(p.turn.error)) }); }
    });
    const begin = (events, call) => new Promise((resolve, reject) => { on = events; done = resolve; final = ""; errors = []; blocked = undefined; turn = undefined; call().catch(reject); });
    await rpc("initialize", { clientInfo: { name: "checklist", version: "1" } });
    send({ method: "initialized" });
    thread = (await rpc("thread/start", { model, modelProvider: "checklist", cwd: work, approvalPolicy: "never", sandbox: "read-only",
      config: { ...(needs.includes("search") && { web_search: "live" }), ...(auto && { model_auto_compact_token_limit: 32_000 }) } })).thread.id;
    return {
      child, searchTool: standalone ? "exec 里的 tools.web__run" : "web_search", hosted: !standalone, // 上游自己搜时，看到就已经在搜了，晚一点按就搜完了。
      sleepCommand: process.platform === "win32" ? "Start-Sleep -Seconds 20" : "sleep 20",
      prompt: (events, text, images) => begin(events, async () => {
        turn = (await rpc("turn/start", { threadId: thread, ...(switched && { model: switched }), input: [{ type: "text", text }, ...images.map((i) => ({ type: "localImage", path: i.path }))] })).turn.id;
      }),
      // Codex 停主代理时不会停子代理，所以先停子代理。按停失败记进这一轮的错误，由 chat.mjs 的时限判没过。
      cancel() { for (const [threadId, turnId] of [...children, [thread, turn]]) if (turnId) rpc("turn/interrupt", { threadId, turnId }).catch((error) => errors.push(error.message)); },
      setModel: async (model) => { switched = model; },
      async compact() {
        let compacted = false;
        const end = await begin({ text() {}, thought() {}, tool() {}, toolEnd() {}, declined() {}, compacted() { compacted = true; } }, () => rpc("thread/compact/start", { threadId: thread }));
        return { error: end.error, broken: compacted || end.error ? undefined : "客户端没报告压缩完成" };
      },
      delegate: (tasks) => "用 spawn_agent 工具同时启动 " + tasks.length + " 个子代理" + (childModel === model ? "" : "，model 参数填 " + childModel + "，不带历史") + "，等它们都完成：\n" + tasks.map((t, i) => i + 1 + ". " + t).join("\n"),
    };
  },
};
