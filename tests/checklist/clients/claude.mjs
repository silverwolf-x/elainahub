// Claude Code：stream-json 接口。
import { cleanEnv, lines, start } from "../process.mjs";

export default {
  command: "claude",
  cannot: {},
  async open({ hub, command, home, work, model, childModel, needs, auto }) {
    // 只给用得到的工具。命令行只在测“工具运行时按停”时给，也只用来等待。
    const tools = ["Read", ...(needs.includes("shell") ? ["Bash"] : []), ...(needs.includes("search") ? ["WebSearch"] : []), ...(childModel ? ["Agent"] : [])];
    const env = cleanEnv(home, {
      CLAUDE_CONFIG_DIR: home, ANTHROPIC_BASE_URL: hub.base, ANTHROPIC_AUTH_TOKEN: hub.key,
      ANTHROPIC_SMALL_FAST_MODEL: model, ANTHROPIC_DEFAULT_HAIKU_MODEL: model, ANTHROPIC_DEFAULT_SONNET_MODEL: model, ANTHROPIC_DEFAULT_OPUS_MODEL: model,
      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1", CLAUDE_CODE_DISABLE_CLAUDE_MDS: "1", CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1", CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS: "1",
      CLAUDE_CODE_DISABLE_BACKGROUND_TASKS: "1", DISABLE_AUTOUPDATER: "1", MAX_THINKING_TOKENS: "4000",
      ...(auto && { CLAUDE_CODE_AUTO_COMPACT_WINDOW: "100000", CLAUDE_AUTOCOMPACT_PCT_OVERRIDE: "2" }),
    });
    const child = start(command[0], [...command.slice(1), "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages",
      "--thinking-display", "summarized", "--model", model, "--tools", tools.join(","), "--allowedTools", "Read", "Bash(sleep:*)", "WebSearch", "Agent", "--strict-mcp-config", "--setting-sources", "",
      ...(childModel ? ["--agents", JSON.stringify({ worker: { description: "读文件的子代理", prompt: "按任务做，简短回复。", model: childModel } })] : [])], { cwd: work, env });
    let on, done, final, compactError;
    const kind = (name) => ({ WebSearch: "search", Agent: "agent" })[name] ?? "tool";
    const text = (content) => typeof content === "string" ? content : (content ?? []).map((c) => c.text ?? "[" + c.type + "]").join("");
    const send = lines(child, (e) => {
      if (e.parent_tool_use_id || !on) return; // 子代理自己的消息不算主代理说的话。
      const delta = e.type === "stream_event" && e.event.delta;
      if (delta?.type === "text_delta") on.text(delta.text);
      if (delta?.type === "thinking_delta") on.thought(delta.thinking);
      if (e.type === "assistant") for (const c of e.message.content) {
        if (c.type === "tool_use") on.tool(c.id, kind(c.name), c.name);
        if (c.type === "text") final += c.text;
      }
      if (e.type === "user" && Array.isArray(e.message.content)) for (const c of e.message.content) if (c.type === "tool_result") on.toolEnd(c.tool_use_id, text(c.content), c.is_error);
      if (e.type === "system" && e.subtype === "compact_boundary") on.compacted({ auto: e.compact_metadata?.trigger === "auto" });
      if (e.type === "system" && e.compact_error) compactError = String(e.compact_error);
      if (e.type === "result" && e.permission_denials?.length) on.declined(JSON.stringify(e.permission_denials[0]));
      if (e.type === "result") done({ final, error: e.is_error ? String(e.result ?? e.errors ?? e.subtype).slice(0, 300) : undefined });
    });
    const control = (request) => send({ type: "control_request", request_id: String(Math.random()), request });
    const prompt = (events, message, images) => new Promise((resolve) => {
      on = events; done = resolve; final = "";
      send({ type: "user", message: { role: "user", content: [...images.map((i) => ({ type: "image", source: { type: "base64", media_type: "image/png", data: i.data.toString("base64") } })), { type: "text", text: message }] } });
    });
    return {
      child, prompt, searchTool: "WebSearch", sleepCommand: "sleep 20",
      cancel: () => control({ subtype: "interrupt" }),
      setModel: async (next) => control({ subtype: "set_model", model: next }),
      async compact() {
        let boundary = false;
        compactError = undefined;
        const end = await prompt({ text() {}, thought() {}, tool() {}, toolEnd() {}, declined() {}, compacted() { boundary = true; } }, "/compact", []);
        return { error: compactError ?? end.error, broken: boundary || compactError || end.error ? undefined : "客户端没报告压缩完成" };
      },
      delegate: (tasks) => "用 Agent 工具在同一次回复里启动 " + tasks.length + " 个子代理，subagent_type 都是 worker：\n" + tasks.map((t, i) => i + 1 + ". " + t).join("\n"),
    };
  },
};
