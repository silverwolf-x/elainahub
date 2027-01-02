// 装进 DSH 进程的小插件。SDK 接口不逐字转出，也不能按停和换模型，这里补上，调用的是桌面版用的同一组内部接口。
export const name = "checklist";
export const inject = ["agents", "llm"];

export function apply(ctx, { command }) {
  const say = (method, params) => process.stdout.write(JSON.stringify({ method: "checklist/" + method, params }) + "\n");
  ctx.on("agent/assistant-stream", ({ agent, frame }) => {
    if (frame.type === "chunk" && /^(text|reasoning)-delta$/.test(frame.chunk.type)) say("delta", { sessionId: agent.id, type: frame.chunk.type, text: frame.chunk.text });
  });
  // 命令行只放行用来等待的那一条，别的命令一律不执行。
  ctx.on("tools/pre-execute", async (exec, next) => {
    const asked = exec.arguments?.command;
    if (asked === undefined || asked.trim() === command) return next();
    say("declined", { command: String(asked) });
    return { kind: "deny", reason: "only this command is allowed: " + command };
  });
  const act = {
    // 桌面版停主代理时不停子代理，子代理有自己的停止按钮，两个都按。
    cancel({ sessionId }) {
      for (const agent of ctx.agents.list()) if (agent.id !== sessionId) ctx.get("subagents")?.interruptByUser(agent.id);
      ctx.agents.get(sessionId)?.cancel({ kind: "user" }, { keepInbox: true });
    },
    async model({ sessionId, ...selection }) {
      await ctx.llm.resolveCallConfig(selection);
      ctx.agents.get(sessionId).model.select(selection);
      say("model", {});
    },
  };
  let rest = "";
  process.stdin.on("data", (chunk) => {
    const parts = (rest + chunk).split("\n");
    rest = parts.pop();
    for (const part of parts) {
      const [, action] = part.match(/^\{"method":"checklist\/(\w+)"/) ?? [];
      if (action) Promise.resolve().then(() => act[action](JSON.parse(part).params)).catch((error) => say("failed", { action, message: error.message }));
    }
  });
}
