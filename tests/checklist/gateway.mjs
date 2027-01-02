// 隔离的网关实例：复制配置、只开选中的渠道、限请求数、读请求记录。用户的网关目录只读。
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer, request } from "node:http";
import { join } from "node:path";
import { sleep, start, stop } from "./process.mjs";

// 强制转换时，每类模型的渠道只留这一种上游格式。
const KEEP = { Claude: "messages", GPT: "responses", Gemini: "gemini", DeepSeek: "chat" };
export const CONFIG_FILES = ["config.toml", "secrets.dat", "discovery.json"];

// 没测到：没触发到要测的情况。没过：有正面证据。框架出错：框架、客户端或网关进程的问题。
export class NotTested extends Error {}
export class Untriggered extends NotTested {} // 模型没照做，开新会话再试。
export class Upstream extends NotTested {} // 上游超时或报错，换渠道再试。
export class Failed extends Error {}
export class Broken extends Error {
  constructor(step, message) { super(step + "：" + message); }
}

// 不能出现在输出里的词：渠道名、备注、邮箱、域名，公共厂商名不算。起网关前就要取，启动报错里也可能带着。
export function privateWords(config) {
  const common = /^(anthropic|openai|deepseek|gemini|google|claude|codex|chat|gpt|messages|responses)$/i;
  const official = /(^|\.)(anthropic|openai|deepseek|googleapis)\.com$/;
  return [...config.matchAll(/^\s*(?:name|label|note|email|user\w*|url|base_url|proxy)\s*=\s*"([^"]+)"/gm)].flatMap(([, value]) => {
    if (!URL.canParse(value) || !new URL(value).hostname) return [value, ...value.split(" · ")];
    const { host, hostname } = new URL(value);
    return official.test(hostname) ? [] : [value, host, hostname, hostname.split(".").slice(-2).join(".")];
  }).filter((word) => word.length > 3 && !common.test(word));
}

const field = (block, name) => block.join("\n").match(new RegExp("^" + name + '\\s*=\\s*"?([^"\\n]*)', "m"))?.[1].trim();

// 起网关前改副本：渠道和账号全停用，请求跑不出去；去掉站点、自动更新和 Codex 登录（副本刷新令牌会让原登录失效）。
// 按编号记下用户原来的 enabled 和 endpoints。
function isolate(text) {
  const blocks = text.split(/\r?\n(?=\[)/).map((block) => block.split(/\r?\n/));
  const channels = [], enabled = {}, endpoints = {};
  for (const block of blocks) {
    if (block[0] === "[[upstream]]") channels.push([block]);
    else if (/^\[+upstream\./.test(block[0])) channels.at(-1).push(block);
  }
  for (const parts of channels) {
    const inline = parts[0].filter((line) => /^endpoints\s*=/.test(line));
    const own = [...inline, ...parts.filter((b) => b[0] === "[upstream.endpoints]").flat()].join("\n");
    const pairs = [...own.matchAll(/(chat|responses|messages|gemini)\s*=\s*(["'])(.*?)\2/g)].map(([, name, , url]) => [name, url]);
    if (pairs.length) endpoints[field(parts[0], "id")] = Object.fromEntries(pairs);
  }
  const codex = new Set(channels.filter((parts) => parts.some((b) => field(b, "channel") === "codex" || field(b, "kind") === "codex")).flat());
  const out = blocks.filter((b) => !codex.has(b) && !/^\[+(site|update)\b/.test(b[0])).flatMap((block) => {
    if (block[0] === "[server]") return block.filter((line) => !/^listen\s*=/.test(line));
    if (!/^\[\[upstream(\.account)?\]\]$/.test(block[0])) return block;
    enabled[field(block, "id")] = field(block, "enabled") !== "false";
    return [block[0], "enabled = false", ...block.slice(1).filter((line) => !/^enabled\s*=/.test(line))];
  });
  return { text: [...out, "[update]", "auto = false", ""].join("\n"), enabled, endpoints };
}

// 请求被拒时只留工具的名字、类型、命名空间和位置，不留正文。
function toolNames(text) {
  let body;
  try { body = JSON.parse(text); } catch { return "正文不是 JSON"; }
  const list = (tools, at, ns) => (tools ?? []).flatMap((t) =>
    [{ at, type: t.type, name: t.name ?? t.function?.name, namespace: ns ?? t.namespace }, ...list(t.tools, at, t.name)]);
  const input = Array.isArray(body.input) ? body.input : [];
  return [...list(body.tools, "tools"), ...input.flatMap((item, i) => list(item.tools, "input[" + i + "] " + item.type))];
}

export async function gateway({ exe, config, dir, limit, mode }) {
  const data = join(dir, "data");
  mkdirSync(data, { recursive: true });
  for (const name of CONFIG_FILES.slice(1)) copyFileSync(join(config, name), join(data, name));
  const { text: safe, enabled, endpoints } = isolate(readFileSync(join(config, "config.toml"), "utf8"));
  writeFileSync(join(data, "config.toml"), safe);

  const env = { ...process.env, ELAINA_LISTEN: "127.0.0.1:0", TEMP: dir, TMP: dir, USERPROFILE: dir, APPDATA: dir, LOCALAPPDATA: dir };
  const child = start(exe, ["--headless", "--data", data], { env });
  const [base, token] = await new Promise((done, fail) => {
    let text = "";
    const give = (why) => fail(new Broken("启动网关", why + "：" + child.tail().trim()));
    const timer = setTimeout(give, 30_000, "30 秒内没启动");
    child.stdout.on("data", (chunk) => {
      const match = (text += chunk).match(/(http:\/\/127\.0\.0\.1:\d+)\/#t=(\w+)/);
      if (match) { clearTimeout(timer); done([match[1], match[2]]); }
    });
    child.gone.then((why) => give("网关没起来，" + why));
  });

  const admin = async (method, path, body) => {
    const headers = { "x-elaina-admin": token, "content-type": "application/json" };
    const response = await fetch(base + path, { method, headers, body: body && JSON.stringify(body), signal: AbortSignal.timeout(15_000) });
    const text = await response.text();
    if (!response.ok) throw new Error(method + " " + path + "：HTTP " + response.status + " " + text.slice(0, 300));
    return JSON.parse(text);
  };
  await admin("POST", "/api/clients", { id: "checklist" });
  const { key } = await admin("GET", "/api/clients/checklist/key");
  const state = await admin("GET", "/api/state");

  // 符合一行要求的渠道，用户自己开着的排前面。
  const candidates = (row, model) => state.channels.flatMap((channel) => {
    const fit = row.host(new URL(channel.base_url).hostname) ? channel.accounts.filter(row.account) : [];
    if (!fit.length || !channel.discovery?.models.includes(model)) return [];
    const live = fit.filter((a) => enabled[a.id]);
    const accounts = (live.length ? live : fit).map((a) => a.id);
    return [{ id: channel.id, family: row.family, live: enabled[channel.id] && live.length > 0, accounts }];
  }).sort((a, b) => b.live - a.live);

  // 强制转换时 hub.direct 这一类模型例外，照渠道原来的格式走。
  const forced = (c) => c && mode === "convert" && c.family !== hub.direct;
  let active = [];
  // 只开 on 里的渠道和账号，一次改完；PATCH 返回时已经生效。
  const use = async (on) => {
    const set = {};
    for (const channel of state.channels) {
      const want = on.find((c) => c.id === channel.id), path = "/upstream/" + channel.id;
      const offs = forced(want) && Object.values(KEEP).filter((f) => f !== KEEP[want.family]).map((f) => [f, "off"]);
      set[path + "/enabled"] = Boolean(want);
      set[path + "/endpoints"] = offs ? Object.fromEntries(offs) : endpoints[channel.id] ?? null;
      for (const a of channel.accounts) set[path + "/account/" + a.id + "/enabled"] = Boolean(want?.accounts.includes(a.id));
    }
    for (let n = 1; ; n++) {
      const { revision } = await admin("GET", "/api/state");
      try { await admin("PATCH", "/api/config", { revision, set }); break; } catch (error) {
        // 检测结果落盘也会让版本号变，版本冲突才重试。
        if (n === 3 || !error.message.includes("HTTP 409")) throw new Broken("切换渠道", "网关没接受配置：" + error.message);
      }
    }
    active = on;
  };

  // 客户端连这个本机转发，不直连网关：在这里数请求、到上限就拦下，内容原样转给网关。
  let item, begun = 0, missing = 0, closing = false, onTrip = () => {};
  // byId 按 x-elaina-request-id 找请求；waiting 是记录还没取走的请求，按发出先后排。
  const sent = [], byId = new Map(), waiting = new Set();
  const hub = { base: "", key, admin, candidates, use, sent, version: state.version, child, tripped: null, broken: null, counts: [],
    set onTrip(call) { onTrip = call; } };
  const trip = (why) => { hub.tripped ??= why; onTrip(); };
  const broke = (why) => { if (!closing) { hub.broken ??= why; onTrip(); } };
  child.gone.then((why) => broke("网关中途退出，" + why));
  // 每一项开始时调用（重跑和对照也算），404 次数和请求数从头数，前面的项不挤后面的。
  hub.rearm = (name) => { item = name; begun = sent.length; missing = 0; hub.tripped = null; };
  const relay = createServer((incoming, reply) => {
    const chunks = [];
    incoming.on("data", (chunk) => chunks.push(chunk));
    incoming.on("end", () => {
      const body = Buffer.concat(chunks), text = body.toString();
      const call = { path: incoming.url.split("?")[0], body: text, snapshot: text.includes("state_snapshot") }; // 正文不进结果。
      if (incoming.method === "POST" && !/count_?tokens/i.test(call.path)) {
        if (sent.length - begun >= limit) trip(item + " 到了每项的请求数上限 " + limit);
        if (hub.tripped) return void reply.writeHead(400, { "content-type": "application/json" }).end('{"error":{"message":"checklist: stopped"}}');
        sent.push(call);
      }
      call.at = Date.now();
      waiting.add(call);
      const { connection, host, ...headers } = incoming.headers;
      const out = request(base + incoming.url, { method: incoming.method, headers }, (answer) => {
        call.status = answer.statusCode;
        call.id = answer.headers["x-elaina-request-id"];
        if (call.id) byId.set(call.id, call);
        else waiting.delete(call); // 网关没记它。
        if (call.status === 400) call.tools = toolNames(text);
        missing = call.status === 404 ? missing + 1 : 0;
        if (missing >= 4) trip("网关连续 4 次返回 404（没有渠道提供客户端要的模型）");
        reply.writeHead(call.status, answer.headers);
        answer.pipe(reply);
        answer.on("error", () => reply.destroy());
      });
      // 没回应就断是转发没接上；回应到一半断是要测的内容，留给请求记录判。
      out.on("error", (error) => { if (!call.status && !reply.destroyed) broke("本机转发连不上网关，" + error.message); reply.destroy(); });
      reply.on("close", () => { call.closed = true; out.destroy(); }); // 客户端按停要传给网关。
      out.end(body);
    });
  });
  await new Promise((done) => relay.listen(0, "127.0.0.1", done));
  hub.base = "http://127.0.0.1:" + relay.address().port;
  hub.close = () => { closing = true; relay.closeAllConnections(); relay.close(); stop(child); return child.gone; };

  const seen = new Set(), counted = new Set();
  let lost = 0, since = Date.now();
  // 客户端另发的计数请求不算对话（网关拒了客户端会自己估）。按转发记下的路径认；编号对不上的查详情，不能当成对话。
  const talk = async (r) => {
    const path = byId.get(String(r.id))?.path;
    if (path ? !/count_?tokens/i.test(path) : (await admin("GET", "/api/requests/" + r.id)).operation !== 1) return true;
    counted.add(r.id);
    hub.counts.push({ id: String(r.id), path: "count_tokens", status: r.status, error: r.error });
    return false;
  };
  // 取还没取过的记录。发了几条就等几条记完账，10 秒等不齐有几条算几条。
  hub.records = async () => {
    // 只从最早一条没取到记录的请求往后取，整次运行一共 O(请求数)。留 1 秒余量。
    since = waiting.values().next().value?.at - 1000 || since;
    let fresh = [];
    for (const end = Date.now() + 10_000; Date.now() < end; await sleep(300)) {
      const { items } = await admin("GET", "/api/requests?limit=1000&origin=client&since=" + since);
      fresh = [];
      for (const r of items.reverse()) if (!seen.has(r.id) && !counted.has(r.id) && await talk(r)) fresh.push(r);
      if (seen.size + fresh.length + lost >= sent.length && fresh.every((r) => r.cost_state !== "pending")) break;
    }
    lost = Math.max(0, sent.length - seen.size - fresh.length); // 免得后面每轮都再等 10 秒。
    for (const r of fresh) {
      seen.add(r.id);
      const want = active.find((c) => c.id === r.channel_id);
      // 有的判定要靠编号找这条请求的正文，对不上不能往下判。
      if (r.status === 200 && r.result === "ok" && !byId.has(String(r.id)))
        throw new Broken("对请求编号", "请求 " + r.id + " 成功了，但转发收到的回复头里没有它的 x-elaina-request-id");
      if (forced(want) && r.upstream_protocol && r.upstream_protocol !== KEEP[want.family])
        throw new Broken("切换走法", "请求 " + r.id + " 没按强制转换走，上游格式是 " + r.upstream_protocol);
    }
    // 取到记录的不用再等；没等到回复头就断了的认不出是哪条记录，这一轮等过也不再等。
    for (const call of waiting) if (call.id ? seen.has(Number(call.id)) || counted.has(Number(call.id)) : call.closed) waiting.delete(call);
    return fresh;
  };

  hub.secrets = [key, token, ...state.channels.flatMap((c) => c.accounts.map((a) => a.email))].filter((word) => word?.length > 3);
  return hub;
}
