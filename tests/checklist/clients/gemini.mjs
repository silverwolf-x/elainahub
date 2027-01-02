// Gemini CLI：ACP 接口。手动压缩只有交互界面有，用它自带的伪终端跑，不开窗口。
import { mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import { cleanEnv, lines, own, sleep, start, stop } from "../process.mjs";
import { numbered, pictures, requests, SLEEP, turns } from "./common.mjs";

const DENY = ["run_shell_command", "write_file", "replace", "web_fetch", "google_web_search", "invoke_agent", "enter_plan_mode", "activate_skill"];

export default {
  command: "gemini",
  // 搜索请求的模型写死在客户端里，别的上游没有渠道提供，网关只会回 400。
  noSearch: (family) => family === "Gemini" ? undefined : "Gemini CLI 的联网搜索固定用 Gemini 模型，" + family + " 渠道提供不了",
  async open({ hub, command, home, work, model, childModel, needs, auto }) {
    const config = join(home, ".gemini"), policy = join(home, "policy.toml");
    mkdirSync(config, { recursive: true });
    const settings = (current) => writeFileSync(join(config, "settings.json"), JSON.stringify({
      security: { auth: { selectedType: "gemini-api-key" }, folderTrust: { enabled: false } },
      general: { enableAutoUpdate: false, enableAutoUpdateNotification: false }, privacy: { usageStatisticsEnabled: false }, context: { fileName: "NO_CONTEXT_FILE.md" }, ui: { theme: "Default" },
      // 压缩默认用 Gemini 模型，改成这一格的模型，否则网关没有渠道可用。
      modelConfigs: { customAliases: { "chat-compression-default": { modelConfig: { model: current } }, "summarizer-default": { modelConfig: { model: current } } } },
      ...(auto && { model: { compressionThreshold: 0.029 } }),
      ...(childModel && childModel !== model && { agents: { overrides: { generalist: { modelConfig: { model: childModel } } } } }),
    }));
    settings(model);
    // 整个禁用的工具模型看不到，也就不会去调用。这一项用得到的才留着。
    const unused = DENY.filter((name) => !({ run_shell_command: needs.includes("shell"), google_web_search: needs.includes("search"), invoke_agent: childModel })[name]);
    writeFileSync(policy, '[[rule]]\ntoolName = ' + JSON.stringify(unused) + '\ndecision = "deny"\npriority = 940\n\n[[rule]]\ntoolName = ["invoke_agent", "generalist"]\ndecision = "allow"\npriority = 900\n\n[[rule]]\nsubagent = "generalist"\ntoolName = ' + JSON.stringify(DENY) + '\ndecision = "deny"\npriority = 950\n');
    const env = cleanEnv(home, { GEMINI_CLI_HOME: home, GEMINI_API_KEY: hub.key, GOOGLE_GEMINI_BASE_URL: hub.base, NO_BROWSER: "1" });
    const flags = ["--skip-trust", "-e", "none", "--policy", policy];
    let current = model, session, send;
    const now = turns(), rpc = requests((m) => send(m), "Gemini CLI", { envelope: { jsonrpc: "2.0" } });
    const receive = (m) => {
      if (m.method === "session/request_permission") {
        const title = (m.params.toolCall.title ?? "").replace(/ \[.*$| \(.*$/, "");
        const allow = /^(echo \w+|sleep \d+|Start-Sleep -Seconds \d+)$/.test(title) || /agent|generalist|delegat/i.test(title);
        if (!allow) now.on?.declined(title);
        return send({ jsonrpc: "2.0", id: m.id, result: { outcome: { outcome: "selected", optionId: m.params.options.find((o) => o.kind === (allow ? "allow_once" : "reject_once")).optionId } } });
      }
      if (m.method === "session/update") {
        const u = m.params.update, { on } = now;
        if (!on) return;
        if (u.sessionUpdate === "agent_message_chunk") on.text(u.content.text ?? "");
        if (u.sessionUpdate === "agent_thought_chunk") on.thought(u.content.text ?? "");
        if (u.sessionUpdate === "tool_call" || u.sessionUpdate === "tool_call_update") {
          const name = u.toolCallId.replace(/[-_]\d.*$/, "");
          on.tool(u.toolCallId, /^invoke_agent|^generalist/.test(name) ? "agent" : /^google_web_search/.test(name) ? "search" : "tool", name);
          if (u.status === "completed" || u.status === "failed") on.toolEnd(u.toolCallId, (u.content ?? []).map((c) => c.content?.text ?? "").join(""), u.status === "failed");
        }
        return;
      }
      if (m.method && m.id !== undefined) return send({ jsonrpc: "2.0", id: m.id, error: { code: -32601, message: "unsupported" } });
      rpc.answer(m.id, m);
    };
    const connect = async (api) => {
      api.child = start(command[0], [...command.slice(1), "--acp", "-m", current, ...flags], { cwd: work, env });
      send = lines(api.child, receive);
      const ready = (async () => {
        await rpc.call("initialize", { protocolVersion: 1, clientCapabilities: { fs: { readTextFile: false, writeTextFile: false } } });
        await rpc.call("authenticate", { methodId: "gemini-api-key" });
        now.on = undefined; // 载入旧会话会重放历史，不算新内容。
        if (session) await rpc.call("session/load", { sessionId: session, cwd: work, mcpServers: [] });
        else session = (await rpc.call("session/new", { cwd: work, mcpServers: [] })).sessionId;
      })();
      await Promise.race([ready, api.child.gone.then((why) => { throw new Error("Gemini CLI 没起来，" + why + "：" + api.child.tail()); })]);
    };
    const api = {
      searchTool: "google_web_search",
      sleepCommand: SLEEP,
      prompt: (events, text, images) => now.begin(events, async () => {
        const calls = hub.sent.length;
        try {
          const result = await rpc.call("session/prompt", { sessionId: session, prompt: [{ type: "text", text }, ...pictures(images)] });
          if (auto && hub.sent.slice(calls).some((c) => c.snapshot && c.status === 200)) events.compacted({ auto: true });
          now.done({ error: ["end_turn", "cancelled"].includes(result.stopReason) ? undefined : result.stopReason });
        } catch (error) { now.done({ error: error.message }); }
      }),
      cancel: () => send({ jsonrpc: "2.0", method: "session/cancel", params: { sessionId: session } }),
      async setModel(next) { await rpc.call("session/set_model", { sessionId: session, modelId: next }); current = next; settings(next); },
      // 关掉 ACP，在伪终端里接着同一个会话跑 /compress，再用 ACP 载入回来。
      async compact() {
        const acp = api.child, between = { gone: new Promise(() => {}), tail: () => "" };
        api.child = between;
        stop(acp);
        await acp.gone;
        const terminal = own(createRequire(command.at(-1))("@lydell/node-pty").spawn(command[0], [...command.slice(1), "-r", session, "-m", current, ...flags], { cols: 200, rows: 50, cwd: work, env }), "Gemini CLI 交互界面");
        let screen = "", fresh = "", carry = "", closed = false, result = { broken: "60 秒内没看到压缩完成" };
        terminal.gone = new Promise((done) => terminal.onExit(({ exitCode }) => { closed = true; done("退出码 " + exitCode); }));
        terminal.tail = () => screen;
        api.child = terminal;
        terminal.onData((d) => {
          const clean = d.replace(/\x1b\][^\x07]*\x07|\x1b\[[0-9;?<>]*[ -/]*[@-~]|\x1b[=>()][A-Z0-9]?/g, "");
          screen += clean;
          fresh += clean;
        });
        // 轮询只看上次之后的新内容，带上前 40 个字，免得关键词被切成两半。
        const unread = () => { const text = carry + fresh; carry = text.slice(-40); fresh = ""; return text; };
        const skip = () => { fresh = carry = ""; };
        const calls = hub.sent.length, snapshots = () => hub.sent.slice(calls).filter((c) => c.snapshot && c.status);
        const chats = join(config, "tmp"), read = new Map();
        // 大小和修改时间没变过的会话文件不重读。
        const compressed = () => readdirSync(chats, { recursive: true }).some((f) => {
          if (!/chats[\\/].*\.jsonl?$/.test(f)) return false;
          const path = join(chats, f), { size, mtimeMs } = statSync(path), stamp = size + " " + mtimeMs;
          if (read.get(path) === stamp) return false;
          read.set(path, stamp);
          return readFileSync(path, "utf8").includes("state_snapshot");
        });
        try {
          // 斜杠命令载入前输入的 /compress 会被当成聊天发出去，看到它的说明弹出来才回车。
          let ready = false, offered = false;
          for (let n = 0; n < 30 && !closed && !offered; n++) {
            await sleep(1000);
            ready ||= /Type your message/i.test(unread());
            if (!ready) continue;
            skip(); // 只认输入之后弹出来的说明。
            // 清空和输入要分两次写，合在一起画面没变，说明不会重新弹出来。
            terminal.write("\x15");
            await sleep(500);
            terminal.write("/compress");
            await sleep(1000);
            offered = /compress(es)? the context/i.test(unread());
          }
          if (!offered) return { broken: "交互界面没认出 /compress，停在 " + JSON.stringify(screen.slice(-200)) };
          const from = screen.length;
          let complained = false;
          skip();
          terminal.write("\r");
          // 以压缩请求成功、会话文件里换成了摘要为准，不靠界面提示。
          for (let n = 0; n < 120 && !closed && !hub.tripped; n++) {
            await sleep(500);
            const added = unread(), unmet = added.match(/compression was not beneficial|compression did not reduce size|nothing to compress/i)?.[0];
            complained ||= /failed to compress|error compressing|compression failed|API Error/i.test(added);
            if (unmet) { result = { unmet }; break; }
            if (snapshots().some((c) => c.status === 200) && compressed()) { result = {}; break; }
            if (complained && snapshots().at(-1)?.status >= 400) {
              const failed = screen.slice(from).match(/[^\r\n]*(failed to compress|error compressing|compression failed|API Error)[^\r\n]*/i)[0];
              result = { error: failed.trim().slice(0, 200) };
              break;
            }
          }
          // 界面会一直自动重试，不一定报错。压缩请求发了又全被拒，就是压缩失败，不是框架没看到。
          const refused = snapshots();
          if (result.broken && refused.length && refused.every((c) => c.status >= 400)) result = { error: "60 秒内 " + refused.length + " 次压缩请求都被拒，状态码 " + refused.map((c) => c.status).join("、") };
          if (result.broken) result.broken += "，压缩请求状态码 " + (snapshots().map((c) => c.status).join("、") || "无") + "，界面停在 " + JSON.stringify(screen.slice(from).replace(/\s+/g, " ").slice(-200));
          if (closed) result = { broken: "交互界面退出，停在 " + JSON.stringify(screen.slice(-200)) };
          await sleep(1000);
          if (result.error || result.broken) return result;
        } finally { api.child = between; stop(terminal); }
        await connect(api);
        return result;
      },
      delegate: (tasks) => "在同一次回复里调用 " + tasks.length + " 次 invoke_agent，agent_name 都是 generalist，你自己不要做：\n" + numbered(tasks),
    };
    await connect(api);
    return api;
  },
};
