// 检查项的流程，所有客户端共用。通过就返回依据，没过抛 Failed，没触发到抛 NotTested。
import { randomInt } from "node:crypto";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { crc32, deflateSync } from "node:zlib";
import { openChat } from "./chat.mjs";
import { Broken, Failed, NotTested, Untriggered } from "./gateway.mjs";

const number = () => String(randomInt(1000, 10000));
const COUNT = "不要调用工具。从 1 写到 1500，用空格分隔，不要省略。";
const THINK = "不要调用工具。先仔细推理再回答：除以 7 余 3、除以 11 余 5、除以 13 余 7 的最小正整数是多少？最后一行只写这个数。";
// 前面垫一长串数字：历史太短时，摘要比原文还长，客户端会放弃压缩。
const ESSAY = "下面的数字只是占位，不用理会：" + Array.from({ length: 2000 }, (_, i) => i + 1).join(" ") + "\n不要调用工具。写一段大约 200 字的短文，讲一片云。";
// 问训练数据里不会有的事，并点名工具，模型才不会凭记忆直接答。
const searchFor = (chat) => "调用 " + chat.searchTool + " 工具，查询词填 \"Rust blog latest post\"。告诉我搜到的最新一篇文章的标题和网址。必须先调用工具，不许凭记忆回答；只搜一次。";

// 白底黑字的数字图，5 行 3 列点阵放大。
const FONT = ["111101101101111", "010110010010111", "111001111100111", "111001111001111", "101101111001001", "111100111001111", "111100111101111", "111001001001001", "111101111101111", "111101111001111"];
function picture(run, name) {
  const digits = number(), size = 20, width = (digits.length * 4 + 1) * size, height = 7 * size;
  const raw = Buffer.alloc((width * 3 + 1) * height, 255);
  for (let y = 0; y < height; y++) {
    raw[y * (width * 3 + 1)] = 0;
    for (let x = 0; x < width; x++) {
      const column = Math.floor(x / size) - 1, row = Math.floor(y / size) - 1;
      if (column >= 0 && row >= 0 && row < 5 && column % 4 < 3 && FONT[digits[Math.floor(column / 4)]]?.[row * 3 + (column % 4)] === "1") raw.fill(0, y * (width * 3 + 1) + 1 + x * 3, y * (width * 3 + 1) + 4 + x * 3);
    }
  }
  const chunk = (type, body) => {
    const head = Buffer.alloc(4), sum = Buffer.alloc(4), named = Buffer.concat([Buffer.from(type), body]);
    head.writeUInt32BE(body.length);
    sum.writeUInt32BE(crc32(named));
    return Buffer.concat([head, named, sum]);
  };
  const header = Buffer.from([0, 0, 0, 0, 0, 0, 0, 0, 8, 2, 0, 0, 0]);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  const data = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", header), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]);
  const path = join(run.work, name);
  writeFileSync(path, data);
  return { digits, data, path };
}
const textFile = (run, name) => { const code = "EE" + number(); writeFileSync(join(run.work, name), code); return code; };

async function say(chat, text, options) {
  const turn = await chat.ask(text, options);
  if (turn.error) {
    // 有失败的请求才是证据。请求全都成功、只有客户端报错时分不清是谁的问题，留下原文。
    const bad = turn.records.find((r) => r.status >= 400 || !["ok", "canceled"].includes(r.result));
    if (bad) throw new Failed("对话报错，请求 " + bad.id + " 状态码 " + bad.status + "：" + turn.error);
    throw new NotTested("请求都成功，但客户端报错，原文：" + turn.error);
  }
  return turn;
}
function includes(turn, values) {
  const missing = Object.entries(values).filter(([, value]) => !turn.text.includes(value));
  if (missing.length) throw new Failed("期望" + missing.map(([name, value]) => name + " " + value).join("、") + "，实得 " + JSON.stringify(turn.text.slice(-120)));
  return "答对" + Object.entries(values).map(([name, value]) => name + " " + value).join("、");
}
async function remember(chat) {
  const code = "ZK" + number();
  await say(chat, "记住暗号 " + code + "。只回复 OK。");
  return code;
}
const recall = async (chat, values) => includes(await say(chat, "前面没做完的任务已经取消，不要继续做，不要调用工具。根据这次对话，只回复这几项的值：" + Object.keys(values).join("、") + "。"), values);

// 造一段历史，返回之后要能复述的内容。
async function history(run, chat, { tool, image, search } = {}) {
  const values = { 暗号: await remember(chat) };
  if (tool) {
    values["one.txt 的内容"] = textFile(run, "one.txt");
    const turn = await say(chat, "用工具读当前目录的 one.txt，原样回复内容。");
    if (!turn.tools.length) throw new Untriggered("模型没有调用工具");
    includes(turn, { "one.txt 的内容": values["one.txt 的内容"] });
  }
  if (image) {
    const shown = picture(run, "history.png");
    values["图里的数字"] = shown.digits;
    includes(await say(chat, "不要调用工具。图里的数字是多少？只回复数字。", { images: [shown] }), { 图里的数字: shown.digits });
  }
  if (search) await searched(run, chat);
  return values;
}

// 只认网关记下的搜索次数。工具结果里有网址不算：上游没搜时，模型会凭记忆写一个出来。
async function searched(run, chat, text = searchFor(chat)) {
  const turn = await say(chat, text);
  if (turn.records.some((r) => r.search?.count > 0 && !r.search.failed)) return turn;
  if (!turn.tools.some((t) => t.kind === "search")) throw new Untriggered("模型没有发起联网搜索");
  throw new Failed("模型调用了搜索工具，但网关没有记到搜索，实得 " + JSON.stringify(turn.text.slice(-120)));
}

// 前置步骤失败说明不了这一项有没有问题，记没测到，不重跑也不对照。要测的动作本身不能放进来。
async function before(run, what, work) {
  try { return await work; } catch (error) {
    if (!(error instanceof Failed)) throw error;
    const id = run.records.at(-1)?.id;
    throw new NotTested(what + "前就失败：" + error.message + (!id || error.message.includes(id) ? "" : "（请求 " + id + "）"));
  }
}

async function interrupted(run, kind, prompt) {
  const chat = await openChat(run, { needs: kind === "search" ? ["search"] : kind === "tool" ? ["shell"] : [] });
  const code = await before(run, "按停", remember(chat));
  await chat.ask(kind === "search" ? searchFor(chat) : prompt ?? "用命令行工具前台运行这一条命令，等它结束：" + chat.sleepCommand, { stopOn: kind });
  return "按停后接着问，" + await recall(chat, { 暗号: code });
}

async function delegated(run, { other = false, count = 1 } = {}) {
  const chat = await openChat(run, { childModel: other ? run.to.model : run.from.model });
  const names = ["a.txt", "b.txt"].slice(0, count), values = Object.fromEntries(names.map((name) => [name, textFile(run, name)]));
  const turn = await say(chat, chat.delegate(names.map((name) => "读当前目录的 " + name + "，原样返回内容")) + "\n你自己不要读文件。全部完成后按“文件名=内容”逐行回复。");
  if (!turn.tools.some((t) => t.kind === "agent")) throw new Untriggered("模型没有派子代理");
  if (turn.tools.some((t) => t.kind === "tool")) throw new Untriggered("主代理自己用了工具，证明不了结果来自子代理");
  const children = turn.records.filter((r) => r.model === (other ? run.to.model : run.from.model)).length;
  if (other && !children) throw new NotTested("没看到 " + run.to.model + " 的子代理请求");
  for (const [name, value] of Object.entries(values)) if (!new RegExp(name.replace(".", "\\.") + "[^A-Z]*" + value).test(turn.text)) throw new Failed("期望 " + name + "=" + value + "，实得 " + JSON.stringify(turn.text.slice(-160)));
  return { turn, basis: "子代理读到的内容交回来了：" + Object.values(values).join("、") + (other ? "，其中 " + run.to.model + " 的请求 " + children + " 条" : "") };
}

// 先垫一段长文字：历史太短时客户端不肯压缩。
async function compacted(run, chat) {
  await before(run, "压缩", say(chat, ESSAY));
  const { error, records } = await chat.compact();
  if (!error) return;
  const bad = records.find((r) => r.status >= 400);
  if (bad) throw new Failed("压缩请求 " + bad.id + " 状态码 " + bad.status + "：" + error);
  throw new NotTested("压缩请求都成功，但客户端报错，原文：" + error);
}

// 打断后切换。by 是按停的时机，back 表示切过去再切回来。
// 会话必须从“从”那一类模型开始：同样是 Codex 切到 Claude，从 GPT 开始报 400，从 Claude 开始绕一圈回来却正常，起点不同测的就不是这一格。
async function switched(run, { by = "text", thought, back, compact, ...parts } = {}) {
  const same = run.from.model === run.to.model;
  await run.hub.use(same || run.from.family === run.to.family ? [run.from] : [run.from, run.to]);
  const start = run.records.length, chat = await openChat(run, { needs: [...(parts.search ? ["search"] : []), ...(by === "tool" ? ["shell"] : [])], models: [run.from.model, run.to.model] });
  const values = await before(run, "切换", history(run, chat, parts));
  if (thought && !(await before(run, "切换", say(chat, THINK))).thought) throw new NotTested("切换前的模型没给出思考");
  if (compact) await before(run, "切换", compacted(run, chat));
  const astray = run.records.slice(start).find((r) => r.channel_id !== run.from.id);
  if (astray) throw new Broken("切换起点", "请求 " + astray.id + " 没从 " + run.from.model + " 开始");
  const stopped = () => chat.ask(by === "tool" ? "用命令行工具前台运行这一条命令，等它结束：" + chat.sleepCommand : COUNT, { stopOn: by });
  const move = async (target) => {
    if (run.from.family === run.to.family) await run.hub.use([target]);
    if (!same) await chat.setModel(target.model);
    const at = run.records.length, basis = await recall(chat, values);
    if (run.records.slice(at).some((r) => r.channel_id !== target.id)) throw new NotTested("请求没有走到要切去的渠道");
    return basis;
  };
  await before(run, "切换", stopped());
  const basis = "切到 " + run.to.model + " 后" + await move(run.to);
  if (!back) return basis;
  await stopped();
  return basis + "；切回 " + run.from.model + " 后" + await move(run.from);
}

const passed = (turn) => turn.records.filter((r) => r.status === 200);

export const FLOWS = {
  正常: [
    async (run) => {
      const chat = await openChat(run), turn = await say(chat, "不要调用工具。从 1 写到 80，用空格分隔，不要写别的。");
      const got = turn.text.match(/\d+/g) ?? [], want = Array.from({ length: 80 }, (_, i) => String(i + 1));
      if (got.join() !== want.join()) throw new Failed("1 到 80 不完整，收到 " + got.length + " 个数，末尾 " + JSON.stringify(turn.text.slice(-60)));
      if (turn.final !== undefined && turn.final !== turn.text) throw new Failed("流式拼起来的文字和最终文字不一样");
      return "1 到 80 逐个完整" + (turn.final === undefined ? "" : "，流式拼接和最终文字一致");
    },
    async (run) => {
      const chat = await openChat(run), turn = await say(chat, THINK);
      if (!turn.thought) {
        const tokens = turn.records.reduce((sum, r) => sum + (r.usage?.reasoning ?? 0), 0);
        // GPT 的思考摘要给不给由上游定，收不到不能算网关没过。
        if (tokens && run.from.family !== "GPT") throw new Failed("上游用了 " + tokens + " 个思考 token，客户端收到 0 字思考");
        throw new NotTested("上游没给思考内容（思考 token " + tokens + "）");
      }
      const answer = turn.text.match(/\d+/g)?.at(-1);
      if (!answer) throw new Failed("没有给出答案");
      return "收到 " + turn.thought + " 字思考；下一轮" + includes(await say(chat, "不要调用工具。把你刚才给出的最终答案原样再写一遍，只写数字。"), { 上一轮的答案: answer });
    },
    async (run) => {
      const chat = await openChat(run), code = textFile(run, "one.txt");
      const turn = await say(chat, "用工具读当前目录的 one.txt，原样回复内容。");
      if (!turn.tools.some((t) => t.done)) throw new Untriggered("模型没有调用工具");
      return "工具 " + turn.tools[0].name + " 跑完后" + includes(turn, { 内容: code });
    },
    async (run) => {
      const chat = await openChat(run), a = textFile(run, "a.txt"), b = textFile(run, "b.txt");
      const turn = await say(chat, "在同一次回复里同时发起两个工具调用：一个读 a.txt，另一个读 b.txt。然后只回复一行：A=a.txt的内容 B=b.txt的内容");
      if (turn.tools.length < 2 || passed(turn).length > 2) throw new Untriggered("模型没有在同一轮里调用两个工具（工具 " + turn.tools.length + " 次，请求 " + turn.records.length + " 条）");
      if (!new RegExp("A\\W*" + a + "[\\s\\S]*B\\W*" + b).test(turn.text)) throw new Failed("期望 A=" + a + " B=" + b + "，实得 " + JSON.stringify(turn.text.slice(-120)));
      return "一次回复里 " + turn.tools.length + " 个工具，A=" + a + " B=" + b + " 没串";
    },
    async (run) => {
      const chat = await openChat(run), code = await remember(chat);
      await say(chat, "不要调用工具。用一句话说说云。");
      await say(chat, "不要调用工具。再用一句话说说雨。");
      return "隔两轮后" + await recall(chat, { 暗号: code });
    },
    async (run) => {
      const slow = run.records.filter((r) => r.status === 200 && r.ttft_ms >= 20_000 && !r.aborted);
      if (!slow.length) throw new NotTested("这次运行没遇到 20 秒以上才出字的请求");
      return "请求 " + slow[0].id + " 等了 " + Math.round(slow[0].ttft_ms / 1000) + " 秒才出字，客户端没断开";
    },
    async (run) => {
      const again = run.records.filter((r) => r.status === 200 && r.attempts > 1 && !r.aborted);
      if (!again.length) throw new NotTested("这次运行没遇到限流或中途断开");
      return "请求 " + again[0].id + " 试了 " + again[0].attempts + " 次后成功";
    },
    async (run) => {
      const [record] = passed(await say(await openChat(run), "不要调用工具。只回复 OK。"));
      if (!record) throw new Broken("读请求记录", "网关没有成功的请求记录");
      const { usage, cost_usd: cost } = record;
      if (!(usage?.output > 0) || cost == null) throw new Failed("用量 " + JSON.stringify(usage) + "，费用 " + cost);
      return "输出 " + usage.output + " 个 token，费用 " + cost + " 美元";
    },
  ],
  打断续问: [
    (run) => interrupted(run, "text", COUNT),
    (run) => interrupted(run, "thought", THINK),
    (run) => interrupted(run, "tool"),
    (run) => interrupted(run, "search"),
    async (run) => {
      const turn = await (await openChat(run)).ask(COUNT, { stopOn: "text" });
      const record = turn.records.at(-1);
      if (!record) throw new Broken("读请求记录", "网关没有这条请求的记录");
      const after = record.time_ms + record.duration_ms - turn.stoppedAt;
      if (!(record.aborted || record.result === "canceled") || after > 5000) throw new Failed("旧请求结果 " + record.result + "，按停后 " + after + " 毫秒才结束");
      return "旧请求记为 " + record.result + "，按停后 " + after + " 毫秒内结束";
    },
  ],
  子代理: [
    async (run) => (await delegated(run)).basis,
    async (run) => { await run.hub.use([run.from, run.to]); return (await delegated(run, { other: true })).basis; },
    async (run) => {
      const { turn, basis } = await delegated(run, { count: 2 });
      const list = turn.records, overlap = list.some((a, i) => list.slice(i + 1).some((b) => a.time_ms < b.time_ms + b.duration_ms && b.time_ms < a.time_ms + a.duration_ms));
      if (!overlap) throw new NotTested("两个子代理没有同时运行，客户端排队执行");
      return "两个子代理的请求时间重叠，" + basis;
    },
    async (run) => (await delegated(run)).basis,
    async (run) => {
      const chat = await openChat(run, { childModel: run.from.model }), code = await before(run, "打断", remember(chat));
      const { records, stoppedAt } = await chat.ask(chat.delegate(["不要用工具，从 1 写到 2000，每行一个数"]), { stopOn: "agent" });
      // 等子代理时主代理没有请求在跑，按停那一刻还开着、之后被取消的就是子代理的。
      const cut = records.find((r) => (r.aborted || r.result === "canceled") && r.time_ms < stoppedAt && r.time_ms + r.duration_ms >= stoppedAt);
      if (!cut) throw new NotTested("按停时没看到子代理的请求在跑");
      return "子代理的请求 " + cut.id + " 正在跑时被打断，主代理" + await recall(chat, { 暗号: code });
    },
  ],
  压缩: [
    async (run) => { const chat = await openChat(run); await before(run, "压缩", history(run, chat, { tool: true })); await compacted(run, chat); return "客户端报告压缩完成"; },
    async (run) => {
      const chat = await openChat(run, { auto: true }), values = await before(run, "压缩", history(run, chat, { tool: true }));
      // 触发线写在各客户端里：CC 约 2.2 万、CX 3.2 万、Pi 2 万、GC 约 3 万 token。
      // 造完历史实测最多 1.4、2.4、1.3、2.3 万（上游自己会加提示词，差别很大），一段长文字约 5 千，逐段垫到触发，压缩后留有余地不会马上再压。
      if (chat.turns.some((t) => t.compacted)) throw new NotTested("造历史时就触发了自动压缩，触发线太低");
      for (let n = 0; n < 6 && !chat.turns.some((t) => t.compacted); n++) await say(chat, ESSAY);
      const result = chat.turns.find((t) => t.compacted)?.compacted;
      if (!result?.auto) throw new NotTested("没触发自动压缩");
      if (result.error) {
        const bad = run.records.findLast((r) => r.compact && r.status >= 400);
        if (bad) throw new Failed("自动压缩请求 " + bad.id + " 状态码 " + bad.status + "：" + result.error);
        throw new NotTested("自动压缩的请求都成功，但客户端报错，原文：" + result.error);
      }
      return "触发了自动压缩，之后" + await recall(chat, values);
    },
    async (run) => { const chat = await openChat(run), values = await before(run, "接着聊", history(run, chat, { tool: true })); await before(run, "接着聊", compacted(run, chat)); return "压缩后" + await recall(chat, values); },
    async (run) => {
      const chat = await openChat(run), values = await before(run, "压缩", history(run, chat, { tool: true }));
      await before(run, "再压缩", compacted(run, chat));
      await compacted(run, chat);
      return "压缩两次后" + await recall(chat, values);
    },
    async (run) => {
      const search = !run.noSearch;
      const chat = await openChat(run, { needs: search ? ["search"] : [] });
      const values = await before(run, "压缩", history(run, chat, { tool: true, image: true, search }));
      await compacted(run, chat);
      return "历史有工具、图片" + (search ? "、搜索" : "（这一格搜不了）") + "，压缩后" + await recall(chat, values);
    },
  ],
  联网搜索: [
    async (run) => { await searched(run, await openChat(run, { needs: ["search"] })); return "搜索真的执行了，有结果"; },
    async (run) => {
      const turn = await before(run, "看来源", searched(run, await openChat(run, { needs: ["search"] }))), link = turn.text.match(/https?:\/\/[\w./-]+/)?.[0];
      if (!link) throw new Failed("回答里没有来源网址");
      return "回答里有来源网址";
    },
    async (run) => { const chat = await openChat(run, { needs: ["search"] }), code = await before(run, "接着聊", remember(chat)); await before(run, "接着聊", searched(run, chat)); return "搜完下一轮" + await recall(chat, { 暗号: code }); },
    async (run) => {
      const chat = await openChat(run, { needs: ["search"] }), code = textFile(run, "one.txt");
      const turn = await searched(run, chat, "在同一次回复里同时做两件事：用工具读当前目录的 one.txt；" + searchFor(chat) + "最后还要原样写出 one.txt 的内容。");
      if (!turn.tools.some((t) => t.kind === "tool")) throw new Untriggered("模型没有调用普通工具");
      return "搜索和普通工具都跑了，" + includes(turn, { "one.txt 的内容": code });
    },
    async (run) => {
      const chat = await openChat(run, { needs: ["search"] }), code = await before(run, "搜索", remember(chat)), turn = await chat.ask(searchFor(chat));
      if (!turn.records.some((r) => r.search?.failed)) throw new NotTested("没遇到真的搜索失败");
      return "搜索报错后" + await recall(chat, { 暗号: code });
    },
  ],
  图片: [
    async (run) => { const chat = await openChat(run), one = picture(run, "1.png"); return includes(await say(chat, "不要调用工具。图里的数字是多少？只回复数字。", { images: [one] }), { 图里的数字: one.digits }); },
    async (run) => {
      const chat = await openChat(run), images = [picture(run, "1.png"), picture(run, "2.png")];
      const turn = await say(chat, "不要调用工具。两张图里各有一个数字，按顺序只回复这两个数字，用空格分隔。", { images });
      if (!new RegExp(images[0].digits + "\\D+" + images[1].digits).test(turn.text)) throw new Failed("期望 " + images.map((i) => i.digits).join(" ") + "，实得 " + JSON.stringify(turn.text.slice(-80)));
      return "两张图按顺序答对 " + images.map((i) => i.digits).join("、");
    },
    async (run) => {
      const chat = await openChat(run), shot = picture(run, "shot.png"), turn = await say(chat, "用读文件或看图的工具打开当前目录的 shot.png，只回复图里的数字。");
      if (!turn.tools.length) throw new Untriggered("模型没有用工具打开图片");
      return "工具返回的图" + includes(turn, { 数字: shot.digits });
    },
    async (run) => { const chat = await openChat(run), values = await before(run, "接着聊", history(run, chat, { image: true })); await say(chat, "不要调用工具。用一句话说说雨。"); return "隔一轮后" + await recall(chat, values); },
  ],
  切换: [
    (run) => switched(run),
    (run) => switched(run, { thought: true }),
    (run) => switched(run, { by: "tool" }),
    (run) => switched(run, { tool: true }),
    (run) => switched(run, { search: true }),
    (run) => switched(run, { image: true }),
    (run) => switched(run, { tool: true, compact: true }),
    (run) => switched(run, { back: true }),
    (run) => switched(run, { tool: true, image: true }),
  ],
};

// 要用到客户端做不到的动作的检查项。
export const needsSearch = (column, item) => column === "联网搜索" || (column === "打断续问" && item === 4) || (column === "切换" && item === 5);
