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
  const { hub, client, timeout, format, command, work, models } = run;
  const home = mkdtempSync(join(run.dir, "home-")); // 每个会话一个新的客户端配置目录，互不影响。
  const fail = (why) => { throw new Broken("启动客户端", why); };
  const opening = client.open({ hub, format, command, home, work, models, model: run.from.model, needs: [], ...options });
  const session = await Promise.race([opening.catch((error) => fail(error.message)), sleep(60_000).then(() => fail("60 秒内没准备好"))]);
  const { searchTool, delegate, sleepCommand } = session;
  const chat = { turns: [], packed: [], searchTool, delegate, sleepCommand }; // packed 是压缩期间客户端发出的请求。
  await run.chat?.close();
  run.chat = chat;

  // 等客户端做完一件事，收下这期间的请求，交给 check 先看，再判崩溃和超时。超时先按停，还不结束就停掉进程。
  const act = async (step, work, check) => {
    let timer, expired = false;
    const kill = () => stop(session.child), { child } = session, from = hub.sent.length, due = Date.now() + timeout;
    const late = new Promise((done) => {
      const giveUp = () => { kill(); done({ error: "超时后按停也没结束" }); };
      timer = setTimeout(() => { expired = true; timer = setTimeout(giveUp, GRACE); session.cancel(); }, timeout);
    });
    const tripped = new Promise((done) => (hub.onTrip = () => { kill(); done({}); }));
    // 压缩时适配器会主动换进程，换走的那个退出不算客户端退出。
    const gone = child.gone.then((why) => session.child === child ? { crashed: why + " " + child.tail().slice(-300) } : new Promise(() => {}));
    const end = await Promise.race([work().catch((error) => ({ error: error.message })), late, tripped, gone]);
    clearTimeout(timer);
    if (hub.broken) throw new Broken("运行中", hub.broken);
    if (hub.tripped) throw new NotTested(hub.tripped);
    const records = await hub.records(), limit = "超过 --timeout 的 " + timeout / 1000 + " 秒，";
    run.records.push(...records);
    const got = check?.({ ...end, expired }, records, hub.sent.slice(from)) ?? "";
    if (end.crashed) throw new Broken(step, "客户端自己退出，" + end.crashed);
    // 压缩到点时请求还开着，是上游慢；没发请求，或请求早就结束了还卡着，才是客户端的问题。
    const slow = expired && records.find((r) => r.result === "canceled" && r.time_ms + r.duration_ms > due - 1000);
    if (slow || (expired && step === "运行中")) throw new NotTested(limit + "被脚本截断" + (slow ? "，请求 " + slow.id + " 还没回完" : "") + got);
    if (end.broken || expired) throw new Broken(step, end.broken ?? limit + "没看到完成");
    return { error: end.error, records };
  };

  // stopOn 是按停的时机。没按到就是没测到，不往下判。
  chat.ask = async (text, { images = [], stopOn } = {}) => {
    const turn = { text: "", thought: 0, thoughts: "", tools: [], compacted: null, stopped: false };
    let timer, grace, overdue = false;
    const halt = () => {
      Object.assign(turn, { stopped: true, stoppedAt: Date.now() });
      session.cancel();
      grace = setTimeout(() => { overdue = true; stop(session.child); }, GRACE);
    };
    const press = (kind) => {
      if (kind !== stopOn || turn.stopped) return;
      if (kind === "search" && session.hosted) halt();
      else timer ??= setTimeout(halt, DELAY[kind]);
    };
    const on = {
      text(delta) { turn.text += delta; if (turn.text.length > 40) press("text"); },
      thought(delta) { turn.thought += delta.length; turn.thoughts += delta; if (delta) press("thought"); },
      tool(id, kind, name) {
        if (turn.tools.some((t) => t.id === id)) return;
        turn.tools.push({ id, kind, name, output: "" });
        press(kind);
      },
      toolEnd(id, output, error) {
        const tool = turn.tools.find((t) => t.id === id);
        if (tool) Object.assign(tool, { done: true, output, error });
        // 还有同类工具在跑就照常按停，都跑完了才撤掉，等下一个。
        if (tool?.kind !== stopOn || turn.stopped || turn.tools.some((t) => t.kind === stopOn && !t.done)) return;
        clearTimeout(timer);
        timer = undefined;
      },
      compacted(result) { turn.compacted = result; },
      declined(command) { turn.declined = command; },
    };
    const end = await act("运行中", () => session.prompt(on, text, images), (end, records, sent) => {
      clearTimeout(timer);
      clearTimeout(grace);
      Object.assign(turn, { final: end.final, error: turn.stopped ? undefined : end.error, records, sent });
      if (turn.compacted) chat.packed.push(...sent);
      chat.turns.push(turn);
      const 工具 = turn.tools.map((t) => t.kind === "search" ? t.name + "：" + t.output.slice(0, 300) : t.name);
      const 请求 = records.map((r) => r.protocol + ">" + r.upstream_protocol + " " + r.status + " " + r.result);
      const shown = { 问: text.slice(0, 40), 答: turn.text.slice(-60), 思考: turn.thought, 工具, 按停: turn.stopped, 错误: end.error, 请求 };
      console.log("  " + JSON.stringify(shown));
      if (!overdue) return "，已收到 " + turn.text.length + " 字";
      // 按停前发出的请求一直开着才是没停下；请求早就结束，只是客户端没报告，不能怪网关。
      const open = records.filter((r) => r.time_ms + r.duration_ms - turn.stoppedAt > GRACE - 1000), wait = GRACE / 1000 + " 秒";
      if (!open.length) throw new Broken("按停", wait + "内客户端没报告结束");
      // DSH 打断子代理后会自己再开一轮，那一轮慢不是旧请求没停。
      if (open.every((r) => r.time_ms >= turn.stoppedAt)) throw new NotTested("按停后客户端自己又发了请求 " + open[0].id + "，" + wait + "内没跑完");
      throw new Failed("按停后 " + wait + "，网关里的请求还没结束");
    });
    const { error, declined } = turn, last = turn.records.at(-1);
    if (stopOn && !turn.stopped)
      throw new NotTested("没在" + NAMES[stopOn] + "时按到停" + (error ? "：" + error : stopOn === "thought" ? "，客户端没收到思考" : ""));
    if (!last) throw new Broken("读请求记录", "这一轮在网关里没有记录，状态码 " + (hub.sent.at(-1)?.status ?? "无") + "：" + (end.error ?? "客户端没报错"));
    if (declined) throw new Untriggered("模型用了这一项不许用的工具，被放行规则拒绝：" + declined.slice(0, 200));
    const refused = [401, 402, 403, 429].includes(last.status) || last.status >= 500 || ACCOUNT.test(JSON.stringify(last.error) + error);
    if (error && !last.compact && refused) throw new NotTested("上游拒绝，状态码 " + last.status + "：" + error.slice(0, 200));
    return turn;
  };
  // 压缩前刚正常聊过，所以压缩的报错算没过，不当成上游限流。
  chat.compact = async () => {
    const done = await act("压缩", () => session.compact(), (end, records, sent) => {
      chat.packed.push(...sent);
      const 压缩 = end.error ?? end.unmet ?? end.broken ?? end.crashed ?? (end.expired ? "超时" : "完成");
      console.log("  " + JSON.stringify({ 压缩, 请求: records.map((r) => r.status + " " + r.result + (r.compact ? " compact" : "")) }));
      if (end.unmet) throw new NotTested("客户端没有压缩：" + end.unmet);
    });
    if (!done.records.length) throw new NotTested("客户端没有发出压缩请求：" + (done.error ?? "没有报错"));
    return done;
  };
  chat.setModel = async (model) => {
    const { error } = await act("切模型", () => session.setModel(model).then(() => ({})));
    if (error) throw new Broken("切模型", error);
  };
  chat.close = async () => { session.child.stdin?.end(); stop(session.child); await Promise.race([session.child.gone, sleep(3000)]); };
  return chat;
}
