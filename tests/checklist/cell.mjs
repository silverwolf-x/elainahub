// 跑一格：起隔离网关，逐项跑流程，没过的再用另一个上游对照。四种结果都在这里定。
import { execFileSync } from "node:child_process";
import { randomInt, randomUUID } from "node:crypto";
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import { veil } from "../../.github/scripts/live.mjs";
import { CLIENTS, COLUMNS, controls, ROWS } from "./cells.mjs";
import { FLOWS } from "./flows.mjs";
import { Broken, Failed, gateway, NotTested, Untriggered, Upstream } from "./gateway.mjs";
import { cleanEnv, locate } from "./process.mjs";

const { log } = console;
const TRIES = 3; // 模型没照做时，最多开几次新会话。
export const RESULTS = ["通过", "没过", "没测到", "框架出错"];

// 找客户端并问版本。问得出版本才算能用。
export async function findClient(down, custom) {
  const { default: client } = await import("./clients/" + CLIENTS[down].client + ".mjs");
  const command = locate(client.command, custom);
  if (!command) throw new Broken("找客户端", "没找到 " + client.command + (custom ? "，--client 指的路径不存在" : "，装好它或用 --client 指定路径"));
  const options = { encoding: "utf8", env: cleanEnv(process.cwd()), windowsHide: true, timeout: 30_000, stdio: ["ignore", "pipe", "pipe"] };
  try {
    return { client, command, version: execFileSync(command[0], [...command.slice(1), "--version"], options).trim().split("\n").at(-1) };
  } catch (error) { throw new Broken("找客户端", client.command + " 问不出版本：" + error.message.split("\n")[0]); }
}

// 一格要用到的渠道。没有渠道是没测到，不是框架出错。
export function pickChannels(hub, cell, spec) {
  const picked = {}, switching = cell.column === "切换";
  for (const side of switching || cell.column === "子代理" ? ["from", "to"] : ["from"]) {
    const row = ROWS[cell[side]], prefix = side === "to" ? "to-" : "", title = cell[side] + "（" + row.family + "，" + row.label + "）";
    if (row.blocked) throw new NotTested(title + "不能用副本测：" + row.blocked);
    const model = spec[prefix + "model"] ?? row.model, found = hub.candidates(row, model), of = found.length;
    const index = spec[prefix + "channel"] ?? (side === "to" && cell.to === cell.from ? (spec.channel ?? 1) + 1 : 1);
    if (found[index - 1]) picked[side] = { ...found[index - 1], model, row: cell[side], index, of };
    // 子代理里只有第 2 项用得到第二行，缺了不影响别的项。
    else if (side === "from" || switching) throw new NotTested(title + "没有第 " + index + " 个提供 " + model + " 的渠道，共找到 " + of + " 个");
  }
  return picked;
}

const label = (channel) => channel.row + " 第 " + channel.index + " 个渠道";
const cost = (list) => list.reduce((sum, r) => sum + (r.cost_usd ?? 0), 0);

// 有的中转站按 prompt_cache_key 自己记历史，网关把历史丢了它也答得出。同一个键先说暗号，再不带历史去问，答得出就是会记的。
// 每次运行每个渠道只探一次。返回不能用它考记忆的原因，干净的返回空串。
const probed = new Map();
async function unfit(run, channel) {
  const id = channel.id + " " + channel.model;
  if (probed.has(id)) return probed.get(id);
  const { hub } = run, code = "ZK" + randomInt(1e5, 1e6), prompt_cache_key = randomUUID();
  const ask = async (text) => {
    const input = [{ type: "message", role: "user", content: [{ type: "input_text", text }] }];
    const response = await fetch(hub.base + "/v1/responses", {
      method: "POST", signal: AbortSignal.timeout(60_000), headers: { authorization: "Bearer " + hub.key, "content-type": "application/json" },
      body: JSON.stringify({ model: channel.model, store: false, stream: true, prompt_cache_key, reasoning: { effort: "low" }, input }),
    });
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
  const result = why || "不会自己记住历史";
  run.probes.push({ channel: label(channel), result, cost_usd: cost(await hub.records()) }); // 在这里取走，不混进检查项的请求。
  log("    探测 " + label(channel) + "：" + result);
  return why;
}

// 选渠道。side 是考记忆的最后一问发给哪一侧，那一侧是 GPT 时只用干净的，没指定就往后换。
async function pickClean(run, cell, spec, side) {
  const option = side === "to" ? "to-channel" : "channel", skipped = [];
  for (let now = spec; ;) {
    let picked;
    try { picked = pickChannels(run.hub, cell, now); } catch (error) { error.message = [...skipped, error.message].join("；"); throw error; }
    const one = picked[side], why = one?.family === "GPT" && await unfit(run, one);
    if (!why) return { ...picked, skipped: skipped.length ? "（" + skipped.join("，") + "，换成第 " + one.index + " 个）" : "" };
    skipped.push(label(one) + why);
    if (spec[option]) throw new NotTested(skipped[0] + "，这一项考还记不记得，用它答对也证明不了网关没丢历史");
    now = { ...now, [option]: one.index + 1 };
  }
}

// 没过要有正面证据：请求进了网关，走了指定渠道，有了结果。走没走指定格式由 hub.records 核对。
function proven({ from, to }, records) {
  const stray = records.find((r) => r.channel_id !== from.id && r.channel_id !== to?.id);
  const why = !records.length ? "没有网关请求记录" : stray ? "请求 " + stray.id + " 没走指定渠道，状态码 " + stray.status
    : !records.at(-1).status && "最后一条请求没有结果";
  if (why) throw new Broken("核对证据", why);
}

// 抛出来的错误归到哪种结果。
function judge(error) {
  const result = error instanceof Failed ? "没过" : error instanceof NotTested ? "没测到" : "框架出错";
  const known = result !== "框架出错" || error instanceof Broken;
  return { result, basis: known ? error.message : "脚本异常：" + (error.stack ?? String(error)).split("\n").slice(0, 2).join(" ") };
}

async function runItem(base, cell, spec, item) {
  const flows = FLOWS[cell.column], flow = flows[(flows[item - 1].same ?? item) - 1];
  const run = { ...base, chat: undefined }, { hub, client, records } = run, from = records.length, used = [];
  let verdict, since = from; // 换了渠道，核对证据只看换之后的请求。
  try {
    if (hub.broken) throw new Broken("运行中", hub.broken);
    hub.rearm(cell.id + "-" + item);
    Object.assign(run, await pickClean(run, cell, spec, flow.asks));
    used.push(...[run.from, run.to].filter(Boolean));
    if (flow.other && !run.to) throw new NotTested("没有 " + cell.to + " 的渠道，派不出另一类模型的子代理");
    run.noSearch = client.noSearch?.(run.from.family);
    if (flow.search && run.noSearch) throw new NotTested(run.noSearch);
    run.models = used.map((channel) => channel.model);
    hub.direct = flow.direct ? client.direct : undefined;
    await hub.use([run.from]);
    let first; // 上游出问题的原话，有了就换第二个渠道，只换一次。
    for (let n = 1; !verdict; n++) {
      try {
        if (first) {
          const { from: next } = await pickClean(run, { ...cell, column: "" }, { ...spec, channel: run.from.index + 1 }, flow.asks);
          if (next.id === run.to?.id) throw new NotTested("第二个渠道就是要切去的那个，换过去就不是切换了");
          used.push(run.from = next);
          since = records.length;
          await hub.use([next]);
        }
        verdict = { result: "通过", basis: await flow.run(run) };
      } catch (error) {
        if (first && error instanceof NotTested) error.message = first + "；换第二个渠道：" + error.message;
        if (first || !(error instanceof Upstream || (error instanceof Untriggered && n < TRIES))) throw error;
        if (error instanceof Upstream) first = error.message;
        log("    " + (first ? "上游的问题，换第二个渠道再试：" : "第 " + n + " 次没触发，开新会话再试：") + error.message);
      }
    }
  } catch (error) {
    verdict = judge(error);
    // 网关自己拒的搜索还没选渠道，不用核对走没走指定渠道。
    if (verdict.result === "没过" && !error.refused) try { proven(run, records.slice(since)); } catch (missing) { verdict = judge(missing); }
  } finally { await run.chat?.close(); }
  const direct = hub.direct && used.some((channel) => channel.family === hub.direct);
  const basis = verdict.basis + (direct ? "（" + hub.direct + " 渠道走直连，Codex 的独立搜索不转换格式）" : "") + (run.skipped ?? "");
  // 渠道只写是哪一行的第几个，不写名字和编号。
  const labels = new Map(used.map((channel) => [channel.id, label(channel)]));
  const requests = records.slice(from).map(({ id, channel_id, protocol, upstream_protocol, model, status, result, usage, cost_usd, error, search }) => ({
    id: String(id), channel: channel_id ? labels.get(channel_id) ?? "没选中的渠道" : "没选到渠道", path: protocol + " -> " + upstream_protocol,
    model, status, result, usage, cost_usd, ...(error && { error }), ...(search && { search }),
  }));
  return { ...verdict, basis, channels: [...new Set(requests.map((r) => r.channel))], requests };
}

// 没过要同一格两次都没过，并且换一个上游能通过，免得把模型偶尔没照做、框架的毛病当成网关的问题。
async function confirm(run, cell, spec, item, first) {
  const again = async (title, other, own) => {
    log("  " + title);
    const got = await runItem(run, other, own, item);
    log("    " + got.result + "：" + got.basis);
    return got;
  };
  const second = await again("同一格重跑一次", cell, spec), report = { ...first, again: second };
  const unsure = (basis) => ({ ...report, result: "没测到", basis });
  if (second.result !== "没过") return unsure("两次结果不一致。第一次没过：" + first.basis + "；第二次" + second.result + "：" + second.basis);
  if (!spec.control) return { ...report, control: "没做对照" };
  report.control = [];
  // 对照没测到或框架出错说明不了什么，换下一行。
  for (const other of controls(cell)) {
    const got = await again("对照 " + other.id + "-" + item, other, {});
    report.control.push({ cell: other.id, ...got });
    if (got.result === "通过") return report;
    if (got.result === "没过") return unsure("对照 " + other.id + " 也没过，分不清是框架还是上游。本格：" + first.basis);
  }
  return unsure("没有能说明问题的对照。本格：" + first.basis);
}

export async function runCell(cell, spec, dir) {
  const { id, column } = cell, { mode } = spec;
  const report = { cell: id, mode, rows: [cell.from, ...(column === "切换" ? [cell.to] : [])], checks: [] };
  const work = join(dir, "work"), records = [], probes = [];
  let hub, found, sent = 0;
  mkdirSync(work, { recursive: true });
  log("== " + id + "，走法 " + mode);
  // 网关中途没了就重起一个，不影响后面的项。
  const ready = async () => {
    found ??= await findClient(cell.down, spec.client);
    if (hub && !hub.broken) return;
    sent += hub?.sent.length ?? 0;
    await hub?.close();
    hub = undefined;
    hub = await gateway({ ...spec, dir });
    veil(hub.secrets);
    log("网关 " + hub.version + "，客户端 " + found.version);
  };
  for (const item of cell.items) {
    const name = column + "-" + item, twin = report.checks.find((c) => c.item === column + "-" + FLOWS[column][item - 1].same);
    log(name + " " + COLUMNS[column][item - 1]);
    let check = twin && { ...twin, item: name, basis: twin.basis + "（和" + twin.item + " 是同一次）" };
    if (!twin) try {
      await ready();
      const run = { hub, ...found, format: CLIENTS[cell.down].format, dir, work, timeout: spec.timeout * 1000, records, probes };
      check = await runItem(run, cell, spec, item);
      if (check.result === "没过") {
        log("  没过：" + check.basis);
        check = await confirm(run, cell, spec, item, check);
      }
    } catch (error) { check = { ...judge(error), requests: [] }; }
    log("  " + check.result + "：" + check.basis);
    report.checks.push({ item: name, ...check });
  }
  sent += hub?.sent.length ?? 0;
  Object.assign(report, { client: found?.version, gateway: hub?.version, sent, cost_usd: cost([...records, ...probes]) });
  const rejected = hub?.sent.filter((call) => call.tools).map(({ path, status, tools }) => ({ path, status, tools }));
  if (probes.length) report.probes = probes;
  if (rejected?.length) report.rejected = rejected;
  if (hub?.counts.length) report.counts = hub.counts; // 数 token 的请求不参与判断，只留着备查。
  await hub?.close();
  return report;
}
