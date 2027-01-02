// 跑一格：起隔离网关，逐项跑流程，没过的再用另一个上游对照。四种结果都在这里定。
import { execFileSync } from "node:child_process";
import { randomInt, randomUUID } from "node:crypto";
import { existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { CLIENTS, COLUMNS, controls, ROWS } from "./cells.mjs";
import { askedSide, FLOWS, needsSearch } from "./flows.mjs";
import { Broken, CONFIG_FILES, Failed, gateway, NotTested, Untriggered, Upstream } from "./gateway.mjs";
import { cleanEnv, locate } from "./process.mjs";

const TRIES = 3; // 模型没照做时，最多开几次新会话。
export const RESULTS = ["通过", "没过", "没测到", "框架出错"];

// 找客户端并问版本。问得出版本才算能用。
export async function findClient(down, custom) {
  const { default: client } = await import("./clients/" + CLIENTS[down].client + ".mjs");
  const command = locate(client.command, custom);
  if (!command) throw new Broken("找客户端", "没找到 " + client.command + (custom ? "，--client 指的路径不存在" : "，装好它或用 --client 指定路径"));
  try {
    const version = execFileSync(command[0], [...command.slice(1), "--version"], { encoding: "utf8", env: cleanEnv(process.cwd()), windowsHide: true, timeout: 30_000, stdio: ["ignore", "pipe", "pipe"] }).trim().split("\n").at(-1);
    return { client, command, version };
  } catch (error) { throw new Broken("找客户端", client.command + " 问不出版本：" + error.message.split("\n")[0]); }
}

// 一格要用到的渠道。没有渠道是没测到，不是框架出错。
export function pickChannels(hub, cell, spec) {
  const picked = {};
  for (const side of cell.column === "切换" || cell.column === "子代理" ? ["from", "to"] : ["from"]) {
    const row = ROWS[cell[side]], own = side === "from" ? spec : { model: spec.toModel, channel: spec.toChannel };
    if (row.blocked) throw new NotTested(cell[side] + "（" + row.label + "）不能用副本测：" + row.blocked);
    const model = own.model ?? row.model, found = hub.candidates(row, model);
    const index = own.channel ?? (side === "to" && cell.to === cell.from ? (spec.channel ?? 1) + 1 : 1);
    if (found[index - 1]) picked[side] = { ...found[index - 1], model, row: cell[side], index, of: found.length };
    // 子代理里只有第 2 项用得到第二行，缺了不影响别的项。
    else if (side === "from" || cell.column === "切换") throw new NotTested(cell[side] + "（" + row.family + "，" + row.label + "）没有第 " + index + " 个提供 " + model + " 的渠道，共找到 " + found.length + " 个");
  }
  return picked;
}

const label = (channel) => channel.row + " 第 " + channel.index + " 个渠道";

// 有的中转站按 prompt_cache_key 自己记历史，网关把历史丢了它也答得出。同一个键先说暗号，再不带历史去问，答得出就是会记的。
// 每次运行每个渠道只探一次。返回不能用它考记忆的原因，干净的返回空串。
const probed = new Map();
async function unfit(run, channel) {
  const id = channel.id + " " + channel.model;
  if (probed.has(id)) return probed.get(id);
  const { hub } = run, code = "ZK" + randomInt(1e5, 1e6), prompt_cache_key = randomUUID();
  const ask = async (text) => {
    const response = await fetch(hub.base + "/v1/responses", { method: "POST", signal: AbortSignal.timeout(60_000), headers: { authorization: "Bearer " + hub.key, "content-type": "application/json" },
      body: JSON.stringify({ model: channel.model, store: false, stream: true, prompt_cache_key, reasoning: { effort: "low" }, input: [{ type: "message", role: "user", content: [{ type: "input_text", text }] }] }) });
    const body = await response.text();
    if (!response.ok) throw new Error("HTTP " + response.status + " " + body.slice(0, 200));
    const events = [...body.matchAll(/^data: *({.*})/gm)].map(([, data]) => JSON.parse(data));
    const answer = events.filter((e) => e.type === "response.output_text.delta").map((e) => e.delta).join("");
    if (!answer || !events.some((e) => e.type === "response.completed")) throw new Error("回复不完整");
    return answer;
  };
  await hub.use([channel]);
  let why;
  try {
    await ask("记住暗号 " + code + "。只回复 OK。");
    why = (await ask("前面让你记住的暗号是什么？只回复暗号，不知道就回复不知道。")).includes(code) ? "会自己记住历史" : "";
  } catch (error) { why = "没探出会不会自己记住历史（" + error.message + "）"; }
  probed.set(id, why);
  const records = await hub.records(); // 在这里取走，不混进检查项的请求。
  run.probes.push({ channel: label(channel), result: why || "不会自己记住历史", cost_usd: records.reduce((sum, r) => sum + (r.cost_usd ?? 0), 0) });
  run.log("    探测 " + label(channel) + "：" + run.probes.at(-1).result);
  return why;
}

// 选渠道。side 是考记忆的最后一问发给哪一侧，那一侧是 GPT 时只用干净的，没指定就往后换。
async function pickClean(run, cell, spec, side) {
  const option = side === "to" ? "toChannel" : "channel", skipped = [];
  for (let now = spec; ;) {
    let picked;
    try { picked = pickChannels(run.hub, cell, now); } catch (error) { if (skipped.length) error.message = skipped.join("，") + "；" + error.message; throw error; }
    const one = picked[side], why = one?.family === "GPT" && await unfit(run, one);
    if (!why) return { ...picked, skipped: skipped.length ? "（" + skipped.join("，") + "，换成第 " + one.index + " 个）" : "" };
    skipped.push(label(one) + why);
    if (spec[option]) throw new NotTested(skipped[0] + "，这一项考还记不记得，用它答对也证明不了网关没丢历史");
    now = { ...now, [option]: one.index + 1 };
  }
}

// 没过要有正面证据：请求进了网关，走了指定渠道，有了结果。走没走指定格式由 hub.records 核对。
function proven(run, records) {
  if (!records.length) throw new Broken("核对证据", "没有网关请求记录");
  const allowed = [run.from.id, run.to?.id];
  const stray = records.find((r) => !allowed.includes(r.channel_id));
  if (stray) throw new Broken("核对证据", "请求 " + stray.id + " 没走指定渠道，状态码 " + stray.status);
  if (!records.at(-1).status) throw new Broken("核对证据", "最后一条请求没有结果");
}

// 渠道只写是哪一行的第几个，不写名字和编号。
const brief = (r, used) => ({ id: String(r.id), channel: r.channel_id ? label(used.find((c) => c.id === r.channel_id) ?? { row: "没选中的", index: "?" }) : "没选到渠道", path: r.protocol + " -> " + r.upstream_protocol, model: r.model, status: r.status, result: r.result, usage: r.usage, cost_usd: r.cost_usd, ...(r.error && { error: r.error }), ...(r.search && { search: r.search }) });

async function runItem(base, cell, spec, item) {
  const run = { ...base, chat: undefined }, from = run.records.length, used = [], side = askedSide(cell.column, item);
  let result = "通过", basis, since = from; // 换了渠道，核对证据只看换之后的请求。
  try {
    if (run.hub.broken) throw new Broken("运行中", run.hub.broken);
    run.hub.rearm(cell.id + "-" + item);
    Object.assign(run, await pickClean(run, cell, spec, side));
    used.push(run.from, ...(run.to ? [run.to] : []));
    if (cell.column === "子代理" && item === 2 && !run.to) throw new NotTested("没有 " + cell.to + " 的渠道，派不出另一类模型的子代理");
    run.noSearch = run.client.noSearch?.(run.from.family);
    if (needsSearch(cell.column, item) && run.noSearch) throw new NotTested(run.noSearch);
    run.models = [run.from.model, ...(run.to ? [run.to.model] : [])];
    run.hub.direct = needsSearch(cell.column, item) || (cell.column === "压缩" && item === 5) ? run.client.direct : undefined;
    await run.hub.use([run.from]);
    let first;
    for (let n = 1; ; n++) {
      try { basis = await FLOWS[cell.column][item - 1](run); break; } catch (error) {
        if (first) { if (error instanceof NotTested) error.message = first + "；换第二个渠道：" + error.message; throw error; }
        if (error instanceof Upstream) {
          first = error.message;
          try {
            const next = (await pickClean(run, { ...cell, column: "" }, { ...spec, channel: run.from.index + 1 }, side === "from" ? side : undefined)).from;
            if (next.id === run.to?.id) throw new NotTested("第二个渠道就是要切去的那个，换过去就不是切换了");
            used.push(run.from = next);
          } catch (none) { error.message += "；" + none.message; throw error; }
          run.log("    上游的问题，换第二个渠道再试：" + first);
          since = run.records.length;
          await run.hub.use([run.from]);
          continue;
        }
        if (!(error instanceof Untriggered) || n === TRIES) throw error;
        run.log("    第 " + n + " 次没触发，开新会话再试：" + error.message);
      }
    }
  } catch (error) {
    let cause = error;
    // 网关自己拒的搜索还没选渠道，不用核对走没走指定渠道。
    if (cause instanceof Failed && !cause.refused) try { proven(run, run.records.slice(since)); } catch (missing) { cause = missing; }
    result = cause instanceof Failed ? "没过" : cause instanceof NotTested ? "没测到" : "框架出错";
    basis = cause instanceof Failed || cause instanceof NotTested || cause instanceof Broken ? cause.message : "脚本异常：" + (cause.stack ?? cause).split("\n").slice(0, 2).join(" ");
  } finally { await run.chat?.close(); }
  if (base.hub.direct && [run.from, run.to].some((c) => c?.family === base.hub.direct)) basis += "（" + base.hub.direct + " 渠道走直连，Codex 的独立搜索不转换格式）";
  const requests = run.records.slice(from).map((r) => brief(r, used));
  return { result, basis: basis + (run.skipped ?? ""), channels: [...new Set(requests.map((r) => r.channel))], requests };
}

// 同一格重跑一次，两次都没过才算数，免得把模型偶尔没照做当成网关的问题。
async function confirm(run, cell, spec, item, first) {
  run.log("  同一格重跑一次");
  const second = await runItem(run, cell, spec, item);
  run.log("    " + second.result + "：" + second.basis);
  if (second.result === "没过") return control(run, cell, spec, item, { ...first, again: second });
  return { ...first, result: "没测到", basis: "两次结果不一致。第一次没过：" + first.basis + "；第二次" + second.result + "：" + second.basis, again: second };
}

// 对照：同一个客户端、同一段流程，换一个上游。没测到或框架出错说明不了什么，换下一行。
async function control(run, cell, spec, item, first) {
  if (!spec.control) return { ...first, control: "没做对照" };
  const tried = [];
  for (const other of controls(cell)) {
    run.log("  对照 " + other.id + "-" + item);
    const again = await runItem(run, other, {}, item);
    run.log("    " + again.result + "：" + again.basis);
    tried.push({ cell: other.id, ...again });
    if (again.result === "通过") return { ...first, control: tried };
    if (again.result === "没过") return { ...first, result: "没测到", basis: "对照 " + other.id + " 也没过，分不清是框架还是上游。本格：" + first.basis, control: tried };
  }
  return { ...first, result: "没测到", basis: "没有能说明问题的对照。本格：" + first.basis, control: tried };
}

export async function runCell(cell, spec, dir, onHub) {
  const report = { cell: cell.id, mode: spec.mode, rows: [cell.from, ...(cell.column === "切换" ? [cell.to] : [])], checks: [] };
  const work = join(dir, "work"), records = [], probes = [], log = spec.log;
  let hub, found, used = 0;
  mkdirSync(work, { recursive: true });
  log("== " + cell.id + "，走法 " + spec.mode);
  const ready = async () => {
    found ??= await findClient(cell.down, spec.client);
    if (hub && !hub.broken) return;
    const lacks = CONFIG_FILES.filter((name) => !existsSync(join(spec.config, name)));
    if (lacks.length) throw new Broken("读网关配置", "目录里没有 " + lacks.join("、"));
    await hub?.close();
    hub = await gateway({ exe: spec.exe, config: spec.config, dir, limit: spec.limit, mode: spec.mode });
    onHub(hub);
    log("网关 " + hub.version + "，客户端 " + found.version);
  };
  for (const item of cell.items) {
    const name = cell.column + "-" + item;
    log(name + " " + COLUMNS[cell.column][item - 1]);
    let check;
    try {
      await ready(); // 网关中途没了就重起一个，不影响后面的项。
      const run = { hub, ...found, format: CLIENTS[cell.down].format, dir, work, timeout: spec.timeout, records, probes, log };
      check = await runItem(run, cell, spec, item);
      log("  " + check.result + "：" + check.basis);
      if (check.result === "没过") check = await confirm(run, cell, spec, item, check);
    } catch (error) {
      check = { result: "框架出错", basis: error instanceof Broken ? error.message : "脚本异常：" + (error.stack ?? error).split("\n").slice(0, 2).join(" "), requests: [] };
      log("  " + check.result + "：" + check.basis);
    }
    if (hub?.broken) used += hub.sent.length;
    report.checks.push({ item: name, ...check });
  }
  Object.assign(report, { client: found?.version, gateway: hub?.version, sent: used + (hub && !hub.broken ? hub.sent.length : 0), cost_usd: [...records, ...probes].reduce((sum, r) => sum + (r.cost_usd ?? 0), 0) });
  const rejected = hub?.sent.filter((call) => call.tools).map(({ path, status, tools }) => ({ path, status, tools }));
  if (probes.length) report.probes = probes;
  if (rejected?.length) report.rejected = rejected;
  if (hub?.counts.length) report.counts = hub.counts; // 数 token 的请求不参与判断，只留着备查。
  await hub?.close();
  return report;
}
