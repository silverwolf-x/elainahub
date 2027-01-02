// 隔离的网关实例：复制配置、只开选中的渠道、切换走法、限制请求数、读请求记录。用户的网关目录只读。
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer, request } from "node:http";
import { join } from "node:path";
import { sleep, start, stop } from "./process.mjs";

// 强制转换时，每类模型的渠道只留这一种上游格式。
const KEEP = { Claude: "messages", GPT: "responses", Gemini: "gemini", DeepSeek: "chat" };
const FORMATS = ["chat", "responses", "messages", "gemini"];
export const CONFIG_FILES = ["config.toml", "secrets.dat", "discovery.json"];

// 没测到：没触发到要测的情况。没过：有正面证据说明不符合标准。框架出错：本框架、客户端或网关进程的问题，与检查项无关。
export class NotTested extends Error {}
export class Untriggered extends NotTested {} // 模型没照做，开新会话再试可能就触发了。
export class Upstream extends NotTested {} // 上游自己超时或报错，换个渠道再试。
export class Failed extends Error {}
export class Broken extends Error {
  constructor(step, message) { super(step + "：" + message); }
}

// 配置里不能出现在输出里的词：渠道名、备注、邮箱、域名。起网关前就要取，启动失败的报错里也可能带着。公共厂商名不算。
export function privateWords(config) {
  const common = /^(anthropic|openai|deepseek|gemini|google|claude|codex|chat|gpt|messages|responses)$/i;
  const official = /(^|\.)(anthropic|openai|deepseek|googleapis)\.com$/;
  return [...config.matchAll(/^\s*(?:name|label|note|email|user\w*|url|base_url|proxy)\s*=\s*"([^"]+)"/gm)].flatMap(([, value]) => {
    if (!URL.canParse(value) || !new URL(value).hostname) return [value, ...value.split(" · ")];
    const { host, hostname } = new URL(value);
    return official.test(hostname) ? [] : [value, host, hostname, hostname.split(".").slice(-2).join(".")];
  }).filter((word) => word.length > 3 && !common.test(word));
}

const field = (block, name) => block.map((line) => line.match(new RegExp("^" + name + "\\s*=\\s*\"?([^\"]*)"))?.[1]).find((value) => value !== undefined);

// 按段落切开配置，去掉站点、更新和 Codex 登录。Codex 的刷新令牌会轮换，用副本会让原登录失效。
function paragraphs(text) {
  const blocks = [[]], channels = [];
  for (const line of text.split(/\r?\n/)) {
    if (line.startsWith("[")) blocks.push([]);
    blocks.at(-1).push(line);
  }
  for (const block of blocks) {
    if (block[0] === "[[upstream]]") channels.push([block]);
    else if (/^\[+upstream\./.test(block[0])) channels.at(-1).push(block);
  }
  const codex = new Set(channels.filter((parts) => parts.some((b) => field(b, "channel") === "codex" || field(b, "kind") === "codex")).flat());
  return blocks.filter((b) => !codex.has(b) && !/^\[+(site|update)\b/.test(b[0]))
    .map((b) => b[0] === "[server]" ? b.filter((line) => !/^listen\s*=/.test(line)) : b);
}

// 请求被拒时留下工具名单，只有名字、类型、命名空间和所在位置，不留正文。
function toolNames(text) {
  let body;
  try { body = JSON.parse(text); } catch { return "正文不是 JSON"; }
  const list = (tools, at, namespace) => (tools ?? []).flatMap((t) => [{ at, type: t.type, name: t.name ?? t.function?.name, namespace: namespace ?? t.namespace }, ...list(t.tools, at, t.name)]);
  return [...list(body.tools, "tools"), ...(Array.isArray(body.input) ? body.input : []).flatMap((item, i) => list(item.tools, "input[" + i + "] " + item.type))];
}

export async function gateway({ exe, config, dir, limit, mode }) {
  const data = join(dir, "data"), file = join(data, "config.toml");
  mkdirSync(data, { recursive: true });
  for (const name of CONFIG_FILES.slice(1)) copyFileSync(join(config, name), join(data, name));
  let blocks = paragraphs(readFileSync(join(config, "config.toml"), "utf8"));

  // 强制转换时 hub.direct 这一类模型例外，照渠道原来的格式走。
  const forced = (family) => mode === "convert" && family !== hub.direct;
  // 只开 on 里的渠道和账号，其余全部停用，请求不会跑到别处。
  const render = (on) => {
    let open;
    return [...blocks.flatMap((block) => {
      const top = block[0] === "[[upstream]]";
      if (!top && block[0] !== "[[upstream.account]]") return block;
      const id = Number(field(block, "id"));
      if (top) open = on.find((c) => c.id === id);
      const force = top && open && forced(open.family);
      return [block[0],
        "enabled = " + Boolean(top ? open : open?.accounts.includes(id)),
        ...(force ? ["endpoints = { " + FORMATS.filter((f) => f !== KEEP[open.family]).map((f) => f + ' = "off"').join(", ") + " }"] : []),
        ...block.slice(1).filter((line) => !/^enabled\s*=/.test(line) && !(force && /^endpoints\s*=/.test(line)))];
    }), "[update]", "auto = false", ""].join("\n");
  };
  const enabled = Object.fromEntries(blocks.filter((b) => /^\[\[upstream(\.account)?\]\]$/.test(b[0])).map((b) => [field(b, "id"), field(b, "enabled")?.trim() !== "false"]));
  writeFileSync(file, render([]));

  const env = { ...process.env, ELAINA_LISTEN: "127.0.0.1:0", TEMP: dir, TMP: dir, USERPROFILE: dir, APPDATA: dir, LOCALAPPDATA: dir };
  const child = start(exe, ["--headless", "--data", data], { env });
  const [base, token] = await new Promise((done, fail) => {
    let text = "";
    const timer = setTimeout(() => fail(new Broken("启动网关", "30 秒内没启动：" + child.tail().trim())), 30_000);
    child.stdout.on("data", (chunk) => {
      const match = (text += chunk).match(/(http:\/\/127\.0\.0\.1:\d+)\/#t=(\w+)/);
      if (match) { clearTimeout(timer); done([match[1], match[2]]); }
    });
    child.gone.then((why) => fail(new Broken("启动网关", "网关没起来，" + why + "：" + child.tail().trim())));
  });

  const admin = async (method, path, body) => {
    const response = await fetch(base + path, { method, body: body && JSON.stringify(body), signal: AbortSignal.timeout(15_000), headers: { "x-elaina-admin": token, "content-type": "application/json" } });
    const text = await response.text();
    if (!response.ok) throw new Error(method + " " + path + "：HTTP " + response.status + " " + text.slice(0, 300));
    return JSON.parse(text);
  };
  await admin("POST", "/api/clients", { id: "checklist" });
  const { key } = await admin("GET", "/api/clients/checklist/key");
  blocks = paragraphs(readFileSync(file, "utf8")); // 网关把新客户端写进了配置，之后以这份为准。
  const state = await admin("GET", "/api/state");

  // 符合一行要求的渠道，用户自己开着的排前面。
  const candidates = (row, model) => state.channels.flatMap((channel) => {
    const host = new URL(channel.base_url).hostname, fit = row.host(host) ? channel.accounts.filter(row.account) : [];
    if (!fit.length || !channel.discovery?.models.includes(model)) return [];
    const live = fit.filter((a) => enabled[a.id]);
    return [{ id: channel.id, family: row.family, live: enabled[channel.id] && live.length > 0, accounts: (live.length ? live : fit).map((a) => a.id) }];
  }).sort((a, b) => b.live - a.live);

  // 热加载，不用重启，记录还在。
  const use = async (on) => {
    writeFileSync(file, render(on));
    for (const end = Date.now() + 20_000; Date.now() < end;) {
      await sleep(300);
      const now = await admin("GET", "/api/state");
      const bad = now.banners.filter((b) => b.level === "error");
      if (bad.length) throw new Broken("切换渠道", "网关没接受配置：" + JSON.stringify(bad.map((b) => b.say)));
      const ready = (channel) => {
        const want = on.find((c) => c.id === channel.id);
        return channel.enabled === Boolean(want) && channel.accounts.every((a) => !want || a.enabled === want.accounts.includes(a.id)) &&
          (!want || !forced(want.family) || channel.discovery.endpoints.every((e) => e.status !== "yes" || e.protocol === KEEP[want.family]));
      };
      if (now.channels.every(ready)) return void (active = on);
    }
    throw new Broken("切换渠道", "网关 20 秒内没换好");
  };
  let active = [];

  // 客户端连这个本机转发，不直接连网关：在这里数请求、到上限就拦下。内容原样转给网关。
  let missing = 0, counting = false, onTrip = () => {};
  const sent = [];
  const hub = { base: "", key, admin, candidates, use, sent, version: state.version, child, tripped: null, broken: null, counts: [], set onTrip(call) { onTrip = call; } };
  const trip = (why) => { hub.tripped ??= why; onTrip(); };
  // 每一项开始时调用，重跑和对照也各算一次。404 次数和请求数都从头数，前面的项不挤后面的。
  let item, begun = 0;
  const full = () => sent.length - begun >= limit ? item + " 到了每项的请求数上限 " + limit : null;
  hub.rearm = (name) => { item = name; begun = sent.length; missing = 0; hub.tripped = null; };
  const broke = (why) => { if (!closing) { hub.broken ??= why; onTrip(); } };
  let closing = false;
  child.gone.then((why) => broke("网关中途退出，" + why));
  const relay = createServer((incoming, reply) => {
    const chunks = [];
    incoming.on("data", (chunk) => chunks.push(chunk));
    incoming.on("end", () => {
      const body = Buffer.concat(chunks), text = body.toString();
      const call = { path: incoming.url.split("?")[0], body: text, snapshot: text.includes("state_snapshot") }; // 正文只留在内存里，不进结果。
      if (/count_?tokens/i.test(call.path)) counting = true;
      else if (incoming.method === "POST") {
        if (full()) trip(full());
        if (hub.tripped) return void reply.writeHead(400, { "content-type": "application/json" }).end('{"error":{"message":"checklist: stopped"}}');
        sent.push(call);
      }
      const { connection, host, ...headers } = incoming.headers;
      const out = request(base + incoming.url, { method: incoming.method, headers }, (answer) => {
        call.status = answer.statusCode;
        call.id = answer.headers["x-elaina-request-id"];
        if (call.status === 400) call.tools = toolNames(text);
        missing = answer.statusCode === 404 ? missing + 1 : 0;
        if (missing >= 4) trip("网关连续 4 次返回 404（没有渠道提供客户端要的模型）");
        reply.writeHead(answer.statusCode, answer.headers);
        answer.pipe(reply);
        answer.on("error", () => reply.destroy());
      });
      // 客户端按停就断开，网关才能跟着停；网关断开也如实断给客户端。
      // 还没有回应就断开，是转发没接上；回应到一半断开是要测的内容，留给请求记录去判。
      out.on("error", (error) => { if (!call.status && !reply.destroyed) broke("本机转发连不上网关，" + error.message); reply.destroy(); });
      reply.on("close", () => out.destroy());
      out.end(body);
    });
  });
  await new Promise((done) => relay.listen(0, "127.0.0.1", done));
  hub.base = "http://127.0.0.1:" + relay.address().port;
  hub.close = () => { closing = true; relay.closeAllConnections(); relay.close(); stop(child); return child.gone; };

  // 取还没取过的请求记录。发了几条就等几条记完账，等不齐 10 秒后有几条算几条。
  const seen = new Set(), operations = new Map();
  let lost = 0;
  // 客户端另外发的计数请求不算对话，网关拒了客户端会自己估。列表里分不出来，要看详情。
  const talk = async (r) => {
    if (!counting) return true;
    if (!operations.has(r.id)) {
      operations.set(r.id, (await admin("GET", "/api/requests/" + r.id)).operation);
      if (operations.get(r.id) === 1) hub.counts.push({ id: String(r.id), path: "count_tokens", status: r.status, error: r.error });
    }
    return operations.get(r.id) !== 1;
  };
  hub.records = async () => {
    let fresh = [];
    for (const end = Date.now() + 10_000; Date.now() < end; await sleep(300)) {
      const rows = (await admin("GET", "/api/requests?limit=1000&origin=client")).items.filter((r) => !seen.has(r.id)).reverse();
      fresh = [];
      for (const r of rows) if (await talk(r)) fresh.push(r);
      if (seen.size + fresh.length + lost >= sent.length && fresh.every((r) => r.cost_state !== "pending")) break;
    }
    lost = Math.max(0, sent.length - seen.size - fresh.length); // 没等到的不再等，免得后面每轮都等 10 秒。
    for (const r of fresh) {
      seen.add(r.id);
      const want = active.find((c) => c.id === r.channel_id);
      // 有的判定要靠编号找到这条请求的正文，对不上就不能往下判。
      if (r.status === 200 && r.result === "ok" && !sent.some((c) => c.id === String(r.id))) throw new Broken("对请求编号", "请求 " + r.id + " 成功了，但转发收到的回复头里没有它的 x-elaina-request-id");
      if (want && forced(want.family) && r.upstream_protocol && r.upstream_protocol !== KEEP[want.family]) throw new Broken("切换走法", "请求 " + r.id + " 没按强制转换走，上游格式是 " + r.upstream_protocol);
    }
    return fresh;
  };

  hub.secrets = [key, token, ...state.channels.flatMap((c) => c.accounts.map((a) => a.email))].filter((word) => word?.length > 3);
  return hub;
}
