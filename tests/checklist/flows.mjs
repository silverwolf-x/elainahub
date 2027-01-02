// 检查项的流程，所有客户端共用。通过就返回依据，没过抛 Failed，没触发到抛 NotTested。
import { randomInt } from "node:crypto";
import { unlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { crc32, deflateSync } from "node:zlib";
import { openChat } from "./chat.mjs";
import { Broken, Failed, NotTested, Untriggered, Upstream } from "./gateway.mjs";

const number = () => String(randomInt(2001, 10000)); // 避开 ESSAY 里的占位数字。
const COUNT = "不要调用工具。从 1 写到 1500，用空格分隔，不要省略。";
const THINK = "不要调用工具。先仔细推理再回答：除以 7 余 3、除以 11 余 5、除以 13 余 7 的最小正整数是多少？最后一行只写这个数。";
// 前面垫一长串数字：历史太短时，摘要比原文还长，客户端会放弃压缩。
const ESSAY = "下面的数字只是占位，不用理会：" + Array.from({ length: 2000 }, (_, i) => i + 1).join(" ") + "\n不要调用工具。写一段大约 200 字的短文，讲一片云。";
// 问训练数据里不会有的事，并点名工具，模型才不会凭记忆直接答。
const searchFor = (chat) => "调用 " + chat.searchTool + " 工具，查询词填 \"Rust blog latest post\"。告诉我搜到的最新一篇文章的标题和网址。必须先调用工具，不许凭记忆回答；只搜一次。";
const tail = (text, length = 120) => JSON.stringify(text.slice(-length));
const listed = (pairs) => pairs.map(([name, value]) => name + " " + value).join("、");

// 用色块不用数字（便宜模型会看错数字），繁体和思考里的英文也认。
const COLORS = { 红: [[230, 0, 0], "红|紅|\\bred"], 黄: [[255, 220, 0], "黄|黃|\\byellow"], 蓝: [[0, 70, 230], "蓝|藍|\\bblue"],
  绿: [[0, 160, 60], "绿|綠|\\bgreen"], 黑: [[0, 0, 0], "黑|\\bblack"], 紫: [[150, 0, 180], "紫|\\bpurple|\\bviolet"] };
const ANY = Object.values(COLORS).map(([, words]) => words).join("|");
function colors() {
  let row = "";
  while (row.length < 5) { const next = Object.keys(COLORS)[randomInt(6)]; if (!row.endsWith(next)) row += next; }
  return row;
}
// 颜色之间可以夹顿号和“色”字，不能夹别的颜色。
const pattern = (value) => COLORS[value[0]]
  ? new RegExp([...value].map((one) => "(?:" + COLORS[one][1] + ")").join("(?:(?!" + ANY + ")[\\s\\S]){0,12}"), "i")
  : new RegExp("(?<!\\w)" + value + "(?!\\w)");
const hit = (text, value) => COLORS[value[0]] ? pattern(value).test(text) : text.includes(value);
const LOOK = "从左到右是什么颜色？按顺序每块只写一个颜色字，不要写别的。";

const word = (value) => { const bytes = Buffer.alloc(4); bytes.writeUInt32BE(value); return bytes; };
const chunk = (type, body) => { const named = Buffer.concat([Buffer.from(type), body]); return Buffer.concat([word(body.length), named, word(crc32(named))]); };
function picture(run, name, rows = [colors()]) {
  const block = 100, step = 140, width = 5 * step + 40, height = rows.length * step + 40; // 长宽都在 768 以内，不会被缩小。
  const line = width * 3 + 1, raw = Buffer.alloc(line * height, 255);
  for (let y = 0; y < height; y++) {
    raw[y * line] = 0;
    for (let x = 0; x < width; x++) {
      const left = x - 40, top = y - 40;
      if (left < 0 || top < 0 || left % step >= block || top % step >= block) continue;
      raw.set(COLORS[rows[Math.floor(top / step)][Math.floor(left / step)]][0], y * line + 1 + x * 3);
    }
  }
  const header = Buffer.concat([word(width), word(height), Buffer.from([8, 2, 0, 0, 0])]);
  const data = Buffer.concat([Buffer.from("89504e470d0a1a0a", "hex"), chunk("IHDR", header), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]);
  const path = join(run.work, name);
  writeFileSync(path, data);
  return { row: rows[0], data, path };
}
const textFile = (run, name) => { const code = "EE" + number(); writeFileSync(join(run.work, name), code); return code; };

async function say(chat, text, options) {
  const turn = await chat.ask(text, options);
  if (!turn.error) return turn;
  // 有失败的请求才是证据。请求全都成功、只有客户端报错时分不清是谁的问题，留下原文。
  const bad = turn.records.find((r) => r.status >= 400 || !["ok", "canceled"].includes(r.result));
  if (bad) throw new Failed("对话报错，请求 " + bad.id + " 状态码 " + bad.status + "：" + turn.error);
  throw new NotTested("请求都成功，但客户端报错，原文：" + turn.error);
}
function includes(turn, values) {
  const missing = lost(turn, values);
  if (missing.length) throw new Failed("期望" + listed(missing) + "，实得 " + tail(turn.text));
  return "答对" + listed(Object.entries(values));
}
const lost = (turn, values) => Object.entries(values).filter(([, value]) => !hit(turn.text, value));
async function remember(chat, name = "暗号") {
  const code = "ZK" + number();
  await say(chat, "记住" + name + " " + code + "。只回复 OK。");
  return code;
}
async function recall(chat, values) {
  // 前面回复里出现过的值抄得出来，证明不了历史还在（压缩后只剩摘要，不要求）。
  const said = !chat.packed.length && Object.entries(values).find(([, value]) => chat.turns.some((t) => hit(t.text, value)));
  if (said) throw new NotTested("模型提前说出了" + said[0] + "，之后答对也证明不了历史还在");
  const turn = await say(chat, "前面没做完的任务已经取消，不要继续做，不要调用工具。根据这次对话，只回复这几项的值：" + Object.keys(values).join("、") + "。");
  const missing = lost(turn, values), last = turn.sent.at(-1)?.id;
  if (!missing.length) return "答对" + listed(Object.entries(values));
  const wrong = "期望" + listed(missing) + "，实得 " + tail(turn.text);
  // 交了值还答错算没过；客户端没交就怪不到网关，压缩过的分不清是模型漏写还是网关丢的。
  const holds = (calls, [name, value]) => {
    const want = pattern(value), image = name.startsWith("图里");
    return calls.find((c) => want.test(c.body) || (image && /image\/(png|jpe?g|webp)/.test(c.body)));
  };
  const sealed = chat.packed.length && turn.sent.some((c) => /"type":\s*"(context_)?compaction(_summary)?"/.test(c.body));
  if (sealed) throw new Failed(wrong + "（压缩结果是加密的，看不到摘要）");
  if (missing.some((one) => holds(turn.sent, one))) throw new Failed(wrong);
  if (!chat.packed.length) throw new NotTested("客户端发来的请求 " + last + " 里就没有" + listed(missing) + "，不是网关丢的");
  const where = missing.map((one) => {
    const call = holds(chat.packed, one);
    return call ? "压缩请求 " + call.id + " 里有 " + one[1] + "，摘要里没有" : "压缩请求里就没有 " + one[1];
  });
  throw new NotTested(where.join("；") + "，分不清是模型漏写还是网关丢的（压缩后的请求 " + last + "）");
}

// 思考里抄过的也不能用：思考会跟着历史发回去。
function unsaid(turn, values) {
  const left = values.filter((value) => !hit(turn.text + turn.thoughts, value));
  if (!left.length) throw new Untriggered("模型把所有值都说了出来，之后答对也证明不了历史还在");
  return left;
}

// 之后问没让模型说过的值，历史里的工具结果和图片还在才答得出；压缩后只剩摘要，所以 spoken 问说过的。
async function history(run, chat, { tool, image, search, spoken } = {}) {
  const values = { 暗号: await remember(chat) };
  if (tool) {
    const code = textFile(run, "one.txt"), path = join(run.work, "one.txt"), rest = Array.from({ length: 11 }, (_, i) => ["code" + (i + 2), "EE" + number()]);
    if (!spoken) writeFileSync(path, [["code1", code], ...rest].map((one) => one.join("=")).join("\n"));
    const turn = await say(chat, "用工具读当前目录的 one.txt，" + (spoken ? "原样回复内容。" : "只回复 code1 的值，不要提别的。"));
    if (!turn.tools.length) throw new Untriggered("模型没有调用工具");
    includes(turn, { "one.txt 的内容": code });
    if (spoken) values["one.txt 的内容"] = code;
    else {
      const value = unsaid(turn, rest.map((one) => one[1])).at(-1), [name] = rest.find((one) => one[1] === value);
      values["one.txt 里 " + name + " 的值"] = value;
      unlinkSync(path); // 免得重新读。
    }
  }
  if (image) {
    const first = colors(), second = colors(), shown = picture(run, "history.png", spoken ? [first] : [first, second]);
    // 爱思考的模型会在思考里把两排都抄一遍。读得出已经证明过，重来时就先不让它看内容。
    const ask = "不要调用工具。" + (spoken ? "图里一排 5 个色块，" : "图里有两排色块，每排 5 个。只说第一排，不要提第二排。第一排") + LOOK;
    const turn = await say(chat, run.seen ? "这张图后面才用，现在不要看也不要描述图里的内容，只回复 OK。" : ask, { images: [shown] });
    if (!run.seen) includes(turn, { 图里的颜色: first });
    if (spoken) values["图里 5 个色块从左到右的颜色"] = first;
    else { run.seen = true; [values["图里第二排 5 个色块从左到右的颜色"]] = unsaid(turn, [second]); }
    unlinkSync(shown.path);
  }
  if (search) await searched(run, chat);
  return values;
}

// Codex 独立搜索的那条请求记录，没有就返回 undefined。
async function standalone(run, turn) {
  if (!turn.sent.some((c) => c.path.endsWith("/alpha/search"))) return;
  for (const r of turn.records) if ((await run.hub.admin("GET", "/api/requests/" + r.id)).operation === 4) return r;
}

// 只认网关记下的搜索次数：上游没搜时模型会凭记忆写网址。
async function searched(run, chat, text = searchFor(chat)) {
  const had = chat.turns.length;
  let turn, cut;
  try { turn = await say(chat, text); } catch (error) { if (chat.turns.length === had) throw error; turn = chat.turns.at(-1); cut = error; }
  // Codex 的独立搜索是单独一条请求（operation 4），成不成只看它。网关自己拒的没过，上游的问题说明不了网关。
  const apart = await standalone(run, turn);
  if (apart && apart.result !== "ok") {
    const why = "搜索请求 " + apart.id + " 状态码 " + (apart.status || "无（到截断时还没返回）") + (apart.error ? "：" + JSON.stringify(apart.error) : "");
    if (apart.channel_id) throw new Upstream("上游没搜成，" + why);
    throw Object.assign(new Failed("网关拒了搜索，" + why), { refused: true });
  }
  if (cut) throw cut;
  if (turn.records.some((r) => r.search?.count > 0 && !r.search.failed)) return turn;
  if (!turn.tools.some((t) => t.kind === "search")) {
    // 有转换丢失记录才怪网关。0 是 translate 插件的“转换丢失字段”视图，行是尝试序号、字段、模型。
    for (const r of turn.records) {
      const lost = (await run.hub.admin("GET", "/api/plugins/translate/view/0?subject=" + r.id)).rows.find((row) => /^tools\[\]\..*search/.test(row[1]));
      if (lost) throw new Failed("网关转换请求 " + r.id + " 时拿掉了客户端声明的搜索工具（转换丢失字段 " + lost[1] + "），模型没法搜");
    }
    // Codex 对有些模型不声明搜索工具，再试也搜不了。
    if (!turn.sent.some((c) => /"(type|name)":\s*"[^"]*(web|google)_?search|web__run/i.test(c.body))) throw new NotTested("客户端发来的请求里没有声明搜索工具，这一格搜不了");
    throw new Untriggered("模型没有发起联网搜索");
  }
  const bad = turn.records.find((r) => r.status >= 400);
  throw new Failed("模型调用了搜索工具，但网关没有记到搜索，" + (bad ? "请求 " + bad.id + " 状态码 " + bad.status + "，" : "") + "实得 " + tail(turn.text));
}

// 前置步骤失败说明不了这一项有没有问题，记没测到，不重跑也不对照。要测的动作本身不能放进来。
async function before(run, what, work) {
  try { return await work; } catch (error) {
    if (!(error instanceof Failed)) throw error;
    const id = run.records.at(-1)?.id;
    throw new NotTested(what + "前就失败：" + error.message + (!id || error.message.includes(id) ? "" : "（请求 " + id + "）"));
  }
}

// 按停时机各有一个会跑一阵的问题。
const halt = (chat, by) => chat.ask({ text: COUNT, thought: THINK, search: searchFor(chat),
  tool: "用命令行工具前台运行这一条命令，等它结束：" + chat.sleepCommand }[by], { stopOn: by });
const needs = (by) => by === "tool" ? ["shell"] : by === "search" ? ["search"] : [];

const REPORT = "全部完成后按“文件名=内容”逐行回复。";
async function delegated(run, { other = false, count = 1 } = {}) {
  const model = (other ? run.to : run.from).model, chat = await openChat(run, { childModel: model });
  const values = Object.fromEntries(["a.txt", "b.txt"].slice(0, count).map((name) => [name, textFile(run, name)]));
  const tasks = Object.keys(values).map((name) => "读当前目录的 " + name + "，原样返回内容");
  const turn = await say(chat, chat.delegate(tasks) + "\n你自己不要读文件。" + REPORT);
  if (!turn.tools.some((t) => t.kind === "agent")) throw new Untriggered("模型没有派子代理");
  if (turn.tools.some((t) => t.kind === "tool")) throw new Untriggered("主代理自己用了工具，证明不了结果来自子代理");
  const children = turn.records.filter((r) => r.model === model).length;
  if (other && !children) throw new NotTested("没看到 " + model + " 的子代理请求");
  for (const [name, value] of Object.entries(values))
    if (!new RegExp(name.replace(".", "\\.") + "[^A-Z]*" + value).test(turn.text)) throw new Failed("期望 " + name + "=" + value + "，实得 " + tail(turn.text, 160));
  return { turn, basis: "子代理读到的内容交回来了：" + Object.values(values).join("、") + (other ? "，其中 " + model + " 的请求 " + children + " 条" : "") };
}

async function parallel(run) {
  const { turn, basis } = await delegated(run, { count: 2 });
  // 只算子代理自己的请求：主代理的带着这句原话；Codex 子代理继承整段历史，靠线程编号分开。
  const thread = (call) => call.body.match(/"thread_id":\s*"([^"]+)"/)?.[1], first = thread(turn.sent[0]);
  const main = new Set(turn.sent.filter((c) => c.body.includes(REPORT) && thread(c) === first).map((c) => c.id));
  // 按开始时间排好后，只要有两条重叠，就一定有相邻的两条重叠。
  const list = turn.records.filter((r) => !main.has(String(r.id))).sort((a, b) => a.time_ms - b.time_ms);
  if (!list.some((r, i) => i && r.time_ms < list[i - 1].time_ms + list[i - 1].duration_ms)) throw new NotTested("两个子代理没有同时运行，客户端排队执行");
  return "两个子代理的请求时间重叠，" + basis;
}

// 压缩请求报错算没过；请求都成功而客户端报错分不清是谁的问题。
function failedCompact(what, records, error) {
  const bad = records.find((r) => r.status >= 400);
  if (bad) throw new Failed(what + "请求 " + bad.id + " 状态码 " + bad.status + "：" + error);
  throw new NotTested(what + (what === "压缩" ? "请求" : "的请求") + "都成功，但客户端报错，原文：" + error);
}
// 先垫一段长文字：历史太短时客户端不肯压缩。
async function compacted(run, chat) {
  await before(run, "压缩", say(chat, ESSAY));
  const { error, records } = await chat.compact();
  if (error) failedCompact("压缩", records, error);
}

const SUMMARY = "只证明带着这种历史能压缩、能接着聊，不证明原来的工具结果和图片还在";

// 考记忆的项都是一条线：开会话、造历史（没有 parts 就只记暗号）、做几个动作、最后一问。
// 只有 what 和动作后面标了名字的步骤算前置，其余是要测的动作。
async function scene(run, { open, parts, what, steps = [], ask = (s) => recall(s.chat, s.values), lead = "", note = "" }) {
  const chat = await openChat(run, typeof open === "function" ? await open() : open);
  const work = parts ? history(run, chat, parts) : remember(chat).then((code) => ({ 暗号: code }));
  const s = { run, chat, values: what ? await before(run, what, work) : await work };
  for (const [act, pre] of steps) await (pre ? before(run, pre, act(s)) : act(s));
  const answer = await ask(s);
  return (typeof lead === "function" ? lead(s) : lead) + answer + note;
}

const talk = (text) => ({ chat }) => say(chat, text);
const stop = (by) => async ({ run, chat }) => {
  const turn = await halt(chat, by);
  // 独立搜索取消时不记次数，请求已经发给渠道就算搜起来了。
  if (by === "search" && !turn.records.some((r) => r.search?.count > 0) && !(await standalone(run, turn))?.channel_id)
    throw new NotTested("按停时网关没记到搜索，没真的搜起来");
};
const compact = ({ run, chat }) => compacted(run, chat);
const search = ({ run, chat }) => searched(run, chat);

async function cutChild(s) {
  const { records, stoppedAt } = await s.chat.ask(s.chat.delegate(["不要用工具，从 1 写到 2000，每行一个数"]), { stopOn: "agent" });
  // 等子代理时主代理没有请求在跑，按停那一刻还开着、之后被取消的就是子代理的。
  s.cut = records.find((r) => (r.aborted || r.result === "canceled") && r.time_ms < stoppedAt && r.time_ms + r.duration_ms >= stoppedAt);
  if (!s.cut) throw new NotTested("按停时没看到子代理的请求在跑");
}

async function fill({ run, chat }) {
  // 各客户端触发线 2 万到 3.2 万 token，造完历史实测最多 2.4 万；一段长文字约 5 千，逐段垫到触发。
  const done = () => chat.turns.find((t) => t.compacted)?.compacted;
  if (done()) throw new NotTested("造历史时就触发了自动压缩，触发线太低");
  for (let n = 0; n < 6 && !done(); n++) await say(chat, ESSAY);
  const result = done();
  if (!result?.auto) throw new NotTested("没触发自动压缩");
  if (result.error) failedCompact("自动压缩", run.records.filter((r) => r.compact).reverse(), result.error);
}

// 搜索没成也接着压缩，工具和图片照样能测。对话本身报了错才停。
async function trySearch(s) {
  s.unsearched = s.run.noSearch;
  if (s.unsearched) return;
  try { await searched(s.run, s.chat); } catch (error) {
    if (error instanceof Broken || s.chat.turns.at(-1).error) await before(s.run, "压缩", Promise.reject(error));
    s.unsearched = error.message;
  }
}

async function searchFails({ chat }) {
  const turn = await chat.ask(searchFor(chat));
  if (!turn.records.some((r) => r.search?.failed)) throw new NotTested("没遇到真的搜索失败");
}

// 打断后切换。by 是按停的时机，back 表示切过去再切回来。
// 会话必须从“从”那一类模型开始：同样是 Codex 切到 Claude，起点是 GPT 报 400，从 Claude 绕一圈回来却正常，起点不同测的就不是这一格。
const across = ({ by = "text", thought, back, compact: packed, ...parts }) => (run) => {
  const same = run.from.model === run.to.model, narrow = run.from.family === run.to.family;
  let start, later;
  const move = async (chat, target, values) => {
    if (narrow) await run.hub.use([target]);
    if (!same) await chat.setModel(target.model);
    const at = run.records.length, basis = await recall(chat, values);
    if (run.records.slice(at).some((r) => r.channel_id !== target.id)) throw new NotTested("请求没有走到要切去的渠道");
    return basis;
  };
  // 切过去时已经说出了第一个暗号，切回来要问另一个。名字也不能相近，都叫暗号会一起说出来，叫口令会答混。
  const room = async ({ chat }) => { later = { 房间号: await remember(chat, "房间号") }; };
  const think = async ({ chat }) => { if (!(await say(chat, THINK)).thought) throw new NotTested("切换前的模型没给出思考"); };
  const astray = () => {
    const stray = run.records.slice(start).find((r) => r.channel_id !== run.from.id);
    if (stray) throw new Broken("切换起点", "请求 " + stray.id + " 没从 " + run.from.model + " 开始");
  };
  return {
    open: async () => {
      await run.hub.use(same || narrow ? [run.from] : [run.from, run.to]);
      start = run.records.length;
      return { needs: [...(parts.search ? ["search"] : []), ...needs(by)], models: [run.from.model, run.to.model] };
    },
    parts: { ...parts, spoken: packed }, what: "切换",
    // 按停那一步放在 astray 后面：起点走错渠道是框架的问题。
    steps: [...(back ? [[room, "切换"]] : []), ...(thought ? [[think, "切换"]] : []), ...(packed ? [[compact, "切换"]] : []), [astray], [stop(by), "切换"]],
    lead: "切到 " + run.to.model + " 后",
    ask: async ({ chat, values }) => {
      let basis = await move(chat, run.to, values);
      if (packed) basis += "。" + SUMMARY;
      else if (parts.search) basis += "。只证明带着搜索记录能接着聊，不证明搜索结果还在";
      else if (thought) basis += "。只证明带着思考能接着聊，不证明思考还在";
      if (!back) return basis;
      await halt(chat, by);
      return basis + "；切回 " + run.from.model + " 后" + await move(chat, run.from, later);
    },
  };
};

// 发一句、看工具用了没有、对答案。make 返回这一句和判法。
async function once(run, make, options) {
  const chat = await openChat(run, options);
  const { text, images, viaSearch, idle, judge } = make(run, chat);
  const turn = viaSearch ? await searched(run, chat, text) : await say(chat, text, images && { images });
  const why = idle?.(turn);
  if (why) throw new Untriggered(why);
  return judge(turn);
}

function oneTool(run) {
  const code = textFile(run, "one.txt");
  return {
    text: "用工具读当前目录的 one.txt，原样回复内容。",
    idle: (turn) => !turn.tools.some((t) => t.done) && "模型没有调用工具",
    judge: (turn) => "工具 " + turn.tools[0].name + " 跑完后" + includes(turn, { 内容: code }),
  };
}

function twoTools(run) {
  const a = textFile(run, "a.txt"), b = textFile(run, "b.txt");
  return {
    text: "在同一次回复里同时发起两个工具调用：一个读 a.txt，另一个读 b.txt。然后只回复一行：A=a.txt的内容 B=b.txt的内容",
    idle: (turn) => (turn.tools.length < 2 || turn.records.filter((r) => r.status === 200).length > 2) &&
      "模型没有在同一轮里调用两个工具（工具 " + turn.tools.length + " 次，请求 " + turn.records.length + " 条）",
    judge: (turn) => {
      if (!new RegExp("A\\W*" + a + "[\\s\\S]*B\\W*" + b).test(turn.text)) throw new Failed("期望 A=" + a + " B=" + b + "，实得 " + tail(turn.text));
      return "一次回复里 " + turn.tools.length + " 个工具，A=" + a + " B=" + b + " 没串";
    },
  };
}

function onePicture(run) {
  const one = picture(run, "1.png");
  return { text: "不要调用工具。图里一排 5 个色块，" + LOOK, images: [one], judge: (turn) => includes(turn, { 图里的颜色: one.row }) };
}

function twoPictures(run) {
  const images = [picture(run, "1.png"), picture(run, "2.png")], rows = images.map((i) => i.row);
  return {
    text: "不要调用工具。两张图里各有一排 5 个色块，每张写一行，先写第一张。" + LOOK, images,
    judge: (turn) => {
      if (!hit(turn.text, rows.join(""))) throw new Failed("期望 " + rows.join(" ") + "，实得 " + tail(turn.text, 80));
      return "两张图按顺序答对 " + rows.join("、");
    },
  };
}

function screenshot(run) {
  const shot = picture(run, "shot.png");
  return {
    text: "用读文件或看图的工具打开当前目录的 shot.png。图里一排 5 个色块，" + LOOK,
    idle: (turn) => !turn.tools.length && "模型没有用工具打开图片",
    judge: (turn) => "工具返回的图" + includes(turn, { 颜色: shot.row }),
  };
}

function searchAndTool(run, chat) {
  const code = textFile(run, "one.txt");
  return {
    text: "在同一次回复里同时做两件事：用工具读当前目录的 one.txt；" + searchFor(chat) + "最后还要原样写出 one.txt 的内容。",
    viaSearch: true,
    idle: (turn) => !turn.tools.some((t) => t.kind === "tool") && "模型没有调用普通工具",
    judge: (turn) => "搜索和普通工具都跑了，" + includes(turn, { "one.txt 的内容": code }),
  };
}

async function streamed(run) {
  const chat = await openChat(run), turn = await say(chat, "不要调用工具。从 1 写到 80，用空格分隔，不要写别的。");
  const got = turn.text.match(/\d+/g) ?? [], want = Array.from({ length: 80 }, (_, i) => String(i + 1));
  if (got.join() !== want.join()) throw new Failed("1 到 80 不完整，收到 " + got.length + " 个数，末尾 " + tail(turn.text, 60));
  if (turn.final !== undefined && turn.final !== turn.text) throw new Failed("流式拼起来的文字和最终文字不一样");
  return "1 到 80 逐个完整" + (turn.final === undefined ? "" : "，流式拼接和最终文字一致");
}

async function thinking(run) {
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
}

// 只看这次运行里前面各项的请求，下一项同。
async function slowReply(run) {
  const slow = run.records.find((r) => r.status === 200 && r.ttft_ms >= 20_000 && !r.aborted);
  if (!slow) throw new NotTested("这次运行没遇到 20 秒以上才出字的请求");
  return "请求 " + slow.id + " 等了 " + Math.round(slow.ttft_ms / 1000) + " 秒才出字，客户端没断开";
}

async function retried(run) {
  const again = run.records.filter((r) => r.status === 200 && r.attempts > 1 && !r.aborted);
  if (!again.length) throw new NotTested("这次运行前面各项没遇到限流或中途断开");
  // 换渠道也可能是别的原因，第一次真是限流、5xx、连不上或断流才算。
  const lost = /^attempt\.(connect_failed|no_reply|silent|unfinished|reply_(closed|stalled)|stream_(broken|error)|read_(timeout|failed))$/;
  const seen = [];
  for (const r of again) {
    const { tries } = await run.hub.admin("GET", "/api/requests/" + r.id);
    const told = tries.map((t) => (t.status || "没有状态码") + (t.error ? " " + (t.error.args?.detail ?? t.error.key).slice(0, 80) : ""));
    const basis = "请求 " + r.id + " 试了 " + tries.length + " 次：" + told.join("，");
    if (tries[0].status === 429 || tries[0].status >= 500 || lost.test(tries[0].error?.key)) return basis + "，最后成功";
    seen.push(basis);
  }
  throw new NotTested("重试的原因不是限流或断开，" + seen.join("；"));
}

async function billed(run) {
  const turn = await say(await openChat(run), "不要调用工具。只回复 OK。"), record = turn.records.find((r) => r.status === 200);
  if (!record) throw new Broken("读请求记录", "网关没有成功的请求记录");
  const { usage, cost_usd: cost } = record;
  if (!(usage?.output > 0) || cost == null) throw new Failed("用量 " + JSON.stringify(usage) + "，费用 " + cost);
  return "输出 " + usage.output + " 个 token，费用 " + cost + " 美元";
}

async function oldEnds(run) {
  const turn = await halt(await openChat(run), "text");
  const record = turn.records.at(-1);
  if (!record) throw new Broken("读请求记录", "网关没有这条请求的记录");
  const after = record.time_ms + record.duration_ms - turn.stoppedAt;
  if (!(record.aborted || record.result === "canceled") || after > 5000) throw new Failed("旧请求结果 " + record.result + "，按停后 " + after + " 毫秒才结束");
  return "旧请求记为 " + record.result + "，按停后 " + after + " 毫秒内结束";
}

const SEEK = { needs: ["search"] };
async function sources(run) {
  const turn = await before(run, "看来源", searched(run, await openChat(run, SEEK))), urls = turn.text.match(/https?:\/\/[\w./-]+/g);
  if (!urls) throw new Failed("回答里没有来源网址");
  // 模型会凭记忆写网址，要和客户端收到的搜索结果对上。Codex 不给看搜索结果，对不了。
  const results = turn.tools.filter((t) => t.kind === "search").map((t) => t.output).join(" ");
  if (!results) return "回答里有来源网址（客户端不给看搜索结果，没法核对是不是搜来的）";
  if (!/https?:/.test(results)) throw new Failed("网关记到了搜索，但客户端收到的搜索结果里没有网址");
  if (!urls.some((url) => results.includes(url))) throw new NotTested("回答里的网址不在搜索结果里，可能是凭记忆写的");
  return "回答里的来源网址在搜索结果里";
}

// asks 是考记忆的最后一问发给哪一侧；search 要用搜索；direct 走客户端的直连例外；other 必须有第二行渠道；same 和本列第几项是同一段流程。
const memo = (row, extra) => ({ run: (run) => scene(run, typeof row === "function" ? row(run) : row), asks: "from", ...extra });
const sent = (make, options, extra) => ({ run: (run) => once(run, make, options), ...extra });
const SEARCH = { search: true, direct: true };
const DONE = { spoken: true, tool: true }; // 压缩各项的历史
const SWITCHES = [{}, { thought: true }, { by: "tool" }, { tool: true }, { search: true }, { image: true },
  { tool: true, compact: true }, { back: true }, { tool: true, image: true }];

export const FLOWS = {
  正常: [
    { run: streamed },
    { run: thinking, asks: "from" },
    sent(oneTool),
    sent(twoTools),
    memo({ steps: [[talk("不要调用工具。用一句话说说云。")], [talk("不要调用工具。再用一句话说说雨。")]], lead: "隔两轮后" }),
    { run: slowReply },
    { run: retried },
    { run: billed },
  ],
  打断续问: [
    ...["text", "thought", "tool", "search"].map((by) => memo({ open: { needs: needs(by) }, what: "按停", steps: [[stop(by)]], lead: "按停后接着问，" },
      by === "search" && SEARCH)),
    { run: oldEnds },
  ],
  子代理: [
    { run: async (run) => (await delegated(run)).basis },
    { run: async (run) => { await run.hub.use([run.from, run.to]); return (await delegated(run, { other: true })).basis; }, other: true },
    { run: parallel },
    { same: 1 },
    memo((run) => ({ open: { childModel: run.from.model }, what: "打断", steps: [[cutChild]], lead: (s) => "子代理的请求 " + s.cut.id + " 正在跑时被打断，主代理" })),
  ],
  压缩: [
    { run: (run) => scene(run, { parts: DONE, what: "压缩", steps: [[compact]], ask: () => "", lead: "客户端报告压缩完成" }) },
    memo({ open: { auto: true }, parts: DONE, what: "压缩", steps: [[fill]], lead: "触发了自动压缩，之后" }),
    memo({ parts: DONE, what: "接着聊", steps: [[compact, "接着聊"]], lead: "压缩后" }),
    memo({ parts: DONE, what: "压缩", steps: [[compact, "再压缩"], [compact]], lead: "压缩两次后" }),
    memo((run) => ({
      open: { needs: run.noSearch ? [] : ["search"] }, parts: { ...DONE, image: true }, what: "压缩", steps: [[trySearch], [compact]],
      lead: (s) => (s.unsearched ? "这一格搜索没成，历史里只有工具和图片（" + s.unsearched + "）" : "历史有工具、图片、搜索") + "，压缩后",
      note: "。" + SUMMARY,
    }), { direct: true }),
  ],
  联网搜索: [
    { run: async (run) => { await searched(run, await openChat(run, SEEK)); return "搜索真的执行了，有结果"; }, ...SEARCH },
    { run: sources, ...SEARCH },
    memo({ open: SEEK, what: "接着聊", steps: [[search, "接着聊"]], lead: "搜完下一轮", note: "。不证明搜索结果还在历史里" }, SEARCH),
    sent(searchAndTool, SEEK, SEARCH),
    memo({ open: SEEK, what: "搜索", steps: [[searchFails]], lead: "搜索报错后" }, SEARCH),
  ],
  图片: [
    sent(onePicture),
    sent(twoPictures),
    sent(screenshot),
    memo({ parts: { image: true }, what: "接着聊", steps: [[talk("不要调用工具。用一句话说说雨。")]], lead: "隔一轮后" }),
  ],
  切换: SWITCHES.map((how) => memo(across(how), { asks: how.back ? "from" : "to", ...(how.search && SEARCH) })),
};
