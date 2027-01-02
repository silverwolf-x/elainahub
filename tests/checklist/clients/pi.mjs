// 命令行版 Pi：rpc 接口，四种格式共用。子代理用官方自带的 subagent 扩展。
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { cleanEnv, lines, start } from "../process.mjs";

const API = { messages: ["anthropic-messages", ""], responses: ["openai-responses", "/v1"], chat: ["openai-completions", "/v1"], gemini: ["google-generative-ai", "/v1beta"] };
const WINDOW = 200_000;

export default {
  command: "pi",
  cannot: { search: "命令行版 Pi 没有联网搜索工具" },
  async open({ hub, format, command, home, work, models, model, childModel, needs, auto }) {
    const [api, suffix] = API[format];
    const entry = (id) => ({ id, reasoning: true, input: ["text", "image"], contextWindow: WINDOW, maxTokens: 8192, ...(format === "messages" && id.startsWith("claude") && { compat: { forceAdaptiveThinking: true } }) });
    writeFileSync(join(home, "models.json"), JSON.stringify({ providers: { checklist: { baseUrl: hub.base + suffix, api, apiKey: hub.key, models: models.map(entry) } } }));
    // 保留得很少，短对话也能压缩；自动压缩时把触发线压到 1000 个 token。
    writeFileSync(join(home, "settings.json"), JSON.stringify({ compaction: { enabled: Boolean(auto), keepRecentTokens: 50, reserveTokens: auto ? WINDOW - 1000 : 2000 } }));
    const extension = [];
    if (childModel) {
      const path = join(dirname(command.at(-1)), "../../examples/extensions/subagent/index.ts");
      if (!existsSync(path)) throw new Error("没找到 Pi 自带的 subagent 扩展");
      extension.push("-e", path);
      mkdirSync(join(home, "agents"), { recursive: true });
      writeFileSync(join(home, "agents", "worker.md"), "---\nname: worker\ndescription: reads files\ntools: read\nmodel: checklist/" + childModel + "\n---\nDo the task and answer briefly.\n");
    }
    const child = start(command[0], [...command.slice(1), "--mode", "rpc", "--agent-dir", home, "--provider", "checklist", "--model", model, "--thinking", "medium", ...extension,
      "--tools", "read" + (needs.includes("shell") ? ",bash" : "") + (childModel ? ",subagent" : ""), "--no-extensions", "--no-skills", "--no-context-files", "--no-session"], { cwd: work, env: cleanEnv(home, { PI_OFFLINE: "1", PI_CODING_AGENT_DIR: home }) });
    let on, done, final, error;
    const replies = new Map();
    const send = lines(child, (e) => {
      if (e.type === "response") { replies.get(e.command)?.(e); replies.delete(e.command); if (e.command === "prompt" && !e.success) done({ error: e.error }); return; }
      if (!on) return;
      const delta = e.assistantMessageEvent;
      if (delta?.type === "text_delta") on.text(delta.delta);
      if (delta?.type === "thinking_delta") on.thought(delta.delta);
      if (e.type === "tool_execution_start") on.tool(e.toolCallId, e.toolName === "subagent" ? "agent" : "tool", e.toolName);
      if (e.type === "tool_execution_end") on.toolEnd(e.toolCallId, (e.result?.content ?? []).map((c) => c.text ?? "[" + c.type + "]").join(""), e.isError);
      if (e.type === "message_end" && e.message.role === "assistant") { final += e.message.content.filter((c) => c.type === "text").map((c) => c.text).join(""); error = e.message.errorMessage; }
      if (e.type === "compaction_end") on.compacted({ auto: e.reason !== "manual", error: e.result ? undefined : e.errorMessage ?? "没有压缩结果" });
      if (e.type === "agent_settled") done({ final, error });
    });
    const call = (message) => new Promise((resolve) => { replies.set(message.type, resolve); send(message); });
    return {
      child, sleepCommand: "sleep 20",
      prompt: (events, message, images) => new Promise((resolve) => {
        on = events; done = resolve; final = ""; error = undefined;
        send({ type: "prompt", message, ...(images.length && { images: images.map((i) => ({ type: "image", mimeType: "image/png", data: i.data.toString("base64") })) }) });
      }),
      cancel: () => send({ type: "abort" }),
      async setModel(modelId) {
        const reply = await call({ type: "set_model", provider: "checklist", modelId });
        if (!reply.success) throw new Error("Pi 切模型失败：" + reply.error);
      },
      async compact() {
        const reply = await call({ type: "compact" });
        if (/nothing to compact/i.test(reply.error)) return { unmet: reply.error };
        return { error: reply.success ? undefined : String(reply.error).slice(0, 300) };
      },
      delegate: (tasks) => "调用一次 subagent 工具" + (tasks.length > 1 ? "，用并行模式，tasks 为：" : "：") + "\n" + tasks.map((t) => JSON.stringify({ agent: "worker", task: t })).join("\n"),
    };
  },
};
