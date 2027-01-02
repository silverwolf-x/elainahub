// 一次客户端会话。按停时机、超时、收记录只在这里写一遍，适配器只管各自的协议。
import { mkdtempSync } from "node:fs";
import { join } from "node:path";
import { Broken, Failed, NotTested, Untriggered } from "./gateway.mjs";
import { sleep, stop } from "./process.mjs";

// 从看到这类内容到按停的间隔。工具、搜索和子代理要等它真的跑起来。
const DELAY = { text: 0, thought: 0, tool: 2500, search: 1500, agent: 5000 };
const NAMES = { text: "输出文字", thought: "思考", tool: "工具运行", search: "联网搜索", agent: "子代理运行" };
const GRACE = 15_000; // 按停后最多等这么久。
const ACCOUNT = /credit balance|insufficient|余额|quota/i;

export async function openChat(run, options) {
  const { hub, client, timeout, log } = run;
  // 每个会话一个新的客户端配置目录，互不影响。
  const home = mkdtempSync(join(run.dir, "home-"));
  const opening = client.open({ hub, format: run.format, command: run.command, home, work: run.work, models: run.models, model: run.from.model, needs: [], ...options });
  const session = await Promise.race([opening.catch((error) => { throw new Broken("启动客户端", error.message); }), sleep(60_000).then(() => { throw new Broken("启动客户端", "60 秒内没准备好"); })]);
  const chat = { turns: [], packed: [] }; // packed 是压缩期间客户端发出的请求。
  await run.chat?.close();
  run.chat = chat;

  // 等客户端做完一件事。超时先按停，还不结束就停掉进程。
  const finish = async (work) => {
    let timer, hard, expired = false;
    const late = new Promise((done) => {
      timer = setTimeout(() => { expired = true; session.cancel(); hard = setTimeout(() => { stop(session.child); done({ error: "超时后按停也没结束" }); }, GRACE); }, timeout);
    });
    const tripped = new Promise((done) => (hub.onTrip = () => { stop(session.child); done({}); }));
    // 压缩时适配器会主动换进程，换走的那个退出不算客户端退出。
    const child = session.child, gone = child.gone.then((why) => session.child === child ? { crashed: why + " " + child.tail().slice(-300) } : new Promise(() => {}));
    const end = await Promise.race([work.catch((error) => ({ error: error.message })), late, tripped, gone]);
    clearTimeout(timer);
    clearTimeout(hard);
    if (hub.broken) throw new Broken("运行中", hub.broken);
    if (hub.tripped) throw new NotTested(hub.tripped);
    return { ...end, expired };
  };
  const collect = async () => {
    const records = await hub.records();
    run.records.push(...records);
    return records;
  };

  // stopOn 是按停的时机。没按到就是没测到，不往下判。
  chat.ask = async (text, { images = [], stopOn } = {}) => {
    const turn = { text: "", thought: 0, thoughts: "", tools: [], compacted: null, stopped: false };
    const from = hub.sent.length;
    let timer, grace, overdue = false;
    const press = (kind) => {
      if (kind !== stopOn || turn.stopped) return;
      const halt = () => {
        turn.stopped = true;
        turn.stoppedAt = Date.now();
        session.cancel();
        grace = setTimeout(() => { overdue = true; stop(session.child); }, GRACE);
      };
      if (kind === "search" && session.hosted) halt();
      else timer ??= setTimeout(halt, DELAY[kind]);
    };
    const on = {
      text(delta) { turn.text += delta; if (turn.text.length > 40) press("text"); },
      thought(delta) { turn.thought += delta.length; turn.thoughts += delta; if (delta) press("thought"); },
      tool(id, kind, name) { if (!turn.tools.some((t) => t.id === id)) { turn.tools.push({ id, kind, name, output: "" }); press(kind); } },
      toolEnd(id, output, error) {
        const tool = turn.tools.find((t) => t.id === id);
        if (tool) Object.assign(tool, { done: true, output, error });
        // 还有同类工具在跑就照常按停，都跑完了才撤掉，等下一个。
        if (tool?.kind === stopOn && !turn.stopped && !turn.tools.some((t) => t.kind === stopOn && !t.done)) { clearTimeout(timer); timer = undefined; }
      },
      compacted(result) { turn.compacted = result; },
      declined(command) { turn.declined = command; },
    };
    const end = await finish(session.prompt(on, text, images));
    clearTimeout(timer);
    clearTimeout(grace);
    turn.final = end.final;
    turn.error = turn.stopped ? undefined : end.error;
    turn.records = await collect();
    turn.sent = hub.sent.slice(from);
    if (turn.compacted) chat.packed.push(...turn.sent);
    chat.turns.push(turn);
    log("  " + JSON.stringify({ 问: text.slice(0, 40), 答: turn.text.slice(-60), 思考: turn.thought, 工具: turn.tools.map((t) => t.kind === "search" ? t.name + "：" + t.output.slice(0, 300) : t.name), 按停: turn.stopped, 错误: end.error, 请求: turn.records.map((r) => r.protocol + ">" + r.upstream_protocol + " " + r.status + " " + r.result) }));
    if (overdue) {
      // 按停前发出的请求一直开着才是没停下；请求早就结束，只是客户端没报告，不能怪网关。
      const open = turn.records.filter((r) => r.time_ms + r.duration_ms - turn.stoppedAt > GRACE - 1000);
      // DSH 打断子代理后会自己再开一轮，那一轮慢不是旧请求没停。
      if (open.length && open.every((r) => r.time_ms >= turn.stoppedAt)) throw new NotTested("按停后客户端自己又发了请求 " + open[0].id + "，" + GRACE / 1000 + " 秒内没跑完");
      if (open.length) throw new Failed("按停后 " + GRACE / 1000 + " 秒，网关里的请求还没结束");
      throw new Broken("按停", GRACE / 1000 + " 秒内客户端没报告结束");
    }
    if (end.crashed) throw new Broken("运行中", "客户端自己退出，" + end.crashed);
    if (end.expired) throw new NotTested("超过 --timeout 的 " + timeout / 1000 + " 秒，被脚本截断，已收到 " + turn.text.length + " 字");
    if (stopOn && !turn.stopped) throw new NotTested("没在" + NAMES[stopOn] + "时按到停" + (turn.error ? "：" + turn.error : stopOn === "thought" ? "，客户端没收到思考" : ""));
    if (!turn.records.length) throw new Broken("读请求记录", "这一轮在网关里没有记录，状态码 " + (hub.sent.at(-1)?.status ?? "无") + "：" + (end.error ?? "客户端没报错"));
    if (turn.declined) throw new Untriggered("模型用了这一项不许用的工具，被放行规则拒绝：" + turn.declined.slice(0, 200));
    const last = turn.records.at(-1);
    if (turn.error && last && !last.compact && (last.status === 429 || last.status >= 500 || [401, 402, 403].includes(last.status) || ACCOUNT.test(JSON.stringify(last.error) + turn.error)))
      throw new NotTested("上游拒绝，状态码 " + last.status + "：" + turn.error.slice(0, 200));
    return turn;
  };
  // 压缩前刚正常聊过，所以压缩的报错算没过，不当成上游限流。
  chat.compact = async () => {
    const from = hub.sent.length, due = Date.now() + timeout, end = await finish(session.compact());
    const records = await collect();
    chat.packed.push(...hub.sent.slice(from));
    log("  " + JSON.stringify({ 压缩: end.error ?? end.unmet ?? end.broken ?? end.crashed ?? (end.expired ? "超时" : "完成"), 请求: records.map((r) => r.status + " " + r.result + (r.compact ? " compact" : "")) }));
    if (end.crashed) throw new Broken("压缩", "客户端自己退出，" + end.crashed);
    if (end.unmet) throw new NotTested("客户端没有压缩：" + end.unmet);
    // 到点时请求还开着，是上游慢；没发请求，或请求早就结束了还卡着，才是客户端的问题。
    const slow = end.expired && records.find((r) => r.result === "canceled" && r.time_ms + r.duration_ms > due - 1000);
    if (slow) throw new NotTested("压缩请求 " + slow.id + " 发出后，到 --timeout 的 " + timeout / 1000 + " 秒还没回完");
    if (end.broken || end.expired) throw new Broken("压缩", end.broken ?? "超过 --timeout 的 " + timeout / 1000 + " 秒，没看到完成");
    if (!records.length) throw new NotTested("客户端没有发出压缩请求：" + (end.error ?? "没有报错"));
    return { error: end.error, records };
  };
  chat.setModel = async (model) => {
    const { error, crashed, expired } = await finish(session.setModel(model).then(() => ({})));
    if (error || crashed || expired) throw new Broken("切模型", error ?? crashed ?? "超时");
  };
  chat.searchTool = session.searchTool;
  chat.delegate = session.delegate;
  chat.sleepCommand = session.sleepCommand;
  chat.close = async () => { session.child.stdin?.end(); stop(session.child); await Promise.race([session.child.gone, sleep(3000)]); };
  return chat;
}
