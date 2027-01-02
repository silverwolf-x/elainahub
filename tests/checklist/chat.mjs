// 一次客户端会话。按停时机、超时、收记录只在这里写一遍，适配器只管各自的协议。
import { mkdtempSync } from "node:fs";
import { join } from "node:path";
import { NotTested } from "./gateway.mjs";
import { sleep, stop } from "./process.mjs";

// 从看到这类内容到按停的间隔。工具、搜索和子代理要等它真的跑起来。
const DELAY = { text: 0, thought: 0, tool: 2500, search: 1500, agent: 5000 };
const NAMES = { text: "输出文字", thought: "思考", tool: "工具运行", search: "联网搜索", agent: "子代理运行" };
const ACCOUNT = /credit balance|insufficient|余额|quota/i;

export async function openChat(run, options) {
  const { hub, client, timeout, log } = run;
  // 每个会话一个新的客户端配置目录，互不影响。
  const home = mkdtempSync(join(run.dir, "home-"));
  const session = await client.open({ hub, format: run.format, command: run.command, home, work: run.work, models: run.models, model: run.from.model, needs: [], ...options });
  const chat = { turns: [] };
  await run.chat?.close();
  run.chat = chat;

  // 等客户端做完一件事。超时先按停，再等 15 秒，还不结束就停掉进程。
  const finish = async (work) => {
    let timer, hard;
    const late = new Promise((done) => {
      timer = setTimeout(() => { session.cancel(); hard = setTimeout(() => { stop(session.child); done({ error: "超时后按停也没结束" }); }, 15_000); }, timeout);
    });
    const tripped = new Promise((done) => (hub.onTrip = () => { stop(session.child); done({}); }));
    const started = Date.now();
    const end = await Promise.race([work, late, tripped, session.child.gone.then((why) => ({ error: "客户端退出，" + why + " " + session.child.tail().slice(-300) }))]);
    clearTimeout(timer);
    clearTimeout(hard);
    if (hub.tripped) throw new NotTested(hub.tripped);
    if (Date.now() - started >= timeout) end.error ??= "超过 " + timeout / 1000 + " 秒";
    return end;
  };
  const collect = async () => {
    const records = await hub.records();
    run.records.push(...records);
    return records;
  };

  // stopOn 是按停的时机。没按到就是没测到，不往下判。
  chat.ask = async (text, { images = [], stopOn } = {}) => {
    const turn = { text: "", thought: 0, tools: [], compacted: null, stopped: false };
    let timer;
    const press = (kind) => {
      if (kind === stopOn) timer ??= setTimeout(() => { turn.stopped = true; turn.stoppedAt = Date.now(); session.cancel(); }, DELAY[kind]);
    };
    const on = {
      text(delta) { turn.text += delta; if (turn.text.length > 40) press("text"); },
      thought(delta) { turn.thought += delta.length; if (delta) press("thought"); },
      tool(id, kind, name) { if (!turn.tools.some((t) => t.id === id)) { turn.tools.push({ id, kind, name, output: "" }); press(kind); } },
      toolEnd(id, output, error) {
        const tool = turn.tools.find((t) => t.id === id);
        if (tool) Object.assign(tool, { done: true, output, error });
        if (tool?.kind === stopOn) clearTimeout(timer);
      },
      compacted(result) { turn.compacted = result; },
      declined(command) { turn.declined = command; },
    };
    const end = await finish(session.prompt(on, text, images));
    clearTimeout(timer);
    turn.final = end.final;
    turn.error = turn.stopped ? undefined : end.error;
    turn.records = await collect();
    chat.turns.push(turn);
    log("  " + JSON.stringify({ 问: text.slice(0, 40), 答: turn.text.slice(-60), 思考: turn.thought, 工具: turn.tools.map((t) => t.kind === "search" ? t.name + "：" + t.output.slice(0, 300) : t.name), 按停: turn.stopped, 错误: turn.error, 请求: turn.records.map((r) => r.protocol + ">" + r.upstream_protocol + " " + r.status + " " + r.result) }));
    if (stopOn && !turn.stopped) throw new NotTested("没在" + NAMES[stopOn] + "时按到停" + (turn.error ? "：" + turn.error : stopOn === "thought" ? "，客户端没收到思考" : ""));
    if (turn.error && !turn.records.length) throw new Error("请求没有进网关，状态码 " + (hub.sent.at(-1)?.status ?? "无") + "：" + turn.error);
    if (turn.declined) throw new NotTested("测试脚本没放行客户端的命令：" + turn.declined.slice(0, 200));
    const last = turn.records.at(-1);
    if (turn.error && last && !last.compact && (last.status === 429 || last.status >= 500 || [401, 402, 403].includes(last.status) || ACCOUNT.test(JSON.stringify(last.error) + turn.error)))
      throw new NotTested("上游拒绝，状态码 " + last.status + "：" + turn.error.slice(0, 200));
    return turn;
  };
  // 压缩前刚正常聊过，所以压缩的报错算没过，不当成上游限流。
  chat.compact = async () => {
    const end = await finish(session.compact());
    const records = await collect();
    log("  " + JSON.stringify({ 压缩: end.error ?? "完成", 请求: records.map((r) => r.status + " " + r.result + (r.compact ? " compact" : "")) }));
    if (!records.length) throw new NotTested("客户端没有发出压缩请求：" + (end.error ?? "没有报错"));
    return { error: end.error };
  };
  chat.setModel = (model) => session.setModel(model);
  chat.delegate = session.delegate;
  chat.sleepCommand = session.sleepCommand;
  chat.close = async () => { session.child.stdin?.end(); stop(session.child); await Promise.race([session.child.gone, sleep(3000)]); };
  return chat;
}
