// 拿 CI 编好的便携版接真实上游做实测。用法和保密规矩见 docs/live-test.md。
//
//   node .github/scripts/live.mjs <PR 号或运行号>        跑默认检查
//
// 写自己的场景（脚本放 tmp/，同样用 node 运行，运行号照旧放在参数里）：
//   import { live } from "../.github/scripts/live.mjs";
//   const hub = await live();                             // 下载、启动、加好真实渠道
//   try {
//     const got = await hub.send("chat", hub.pick("chat"), { stream: true });
//     console.log(got.status, got.record.cost_usd, hub.check(got));
//   } finally { await hub.close(); }
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { downloadBuild, out, root } from "./build.mjs";

const KEY = "ELAINA_LIVE_KEY";
const TIMEOUT = 60_000;

// 同名环境变量优先，否则从主文件夹的 temp.env 里只取这两行。
function credentials() {
  const found = { live_url: process.env.live_url, live_key: process.env.live_key };
  if (!found.live_url || !found.live_key) {
    const main = dirname(out("git", "rev-parse", "--path-format=absolute", "--git-common-dir").trim());
    for (const line of readFileSync(join(main, "temp.env"), "utf8").split(/\r?\n/)) {
      const match = line.match(/^\s*(live_url|live_key)\s*=\s*(.*?)\s*$/);
      if (match) found[match[1]] ||= match[2].replace(/^(["'])(.*)\1$/, "$2");
    }
  }
  if (!found.live_url || !found.live_key) throw new Error("缺少 live_url 或 live_key（环境变量或主文件夹的 temp.env）");
  const url = /^https?:\/\//i.test(found.live_url) ? found.live_url : "https://" + found.live_url;
  return { url, key: found.live_key };
}

function hide({ url, key }) {
  const { host, hostname } = new URL(url);
  const labels = hostname.split(".");
  // 上游自己的响应头名字里常带它的名字，主机名里 4 个字符以上的每一段也遮掉。
  return veil([key, url, host, hostname, labels.slice(-2).join("."), ...labels].filter((s) => s.length > 3));
}

// 之后写到标准输出和错误输出的东西都过一遍，导入方自己的 console.log 和未捕获的报错也一样。
// 可以多次调用，词只增不减，监听只挂一次。
const secrets = new Set();
let pattern;
const mask = (text) => String(text).replace(pattern, "***");
export function veil(words) {
  const first = !pattern;
  words.forEach((word) => secrets.add(word));
  const escaped = [...secrets].sort((a, b) => b.length - a.length).map((s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  pattern = new RegExp([...escaped, "sk-[\\w*.-]{6,}"].join("|"), "gi");
  if (!first) return mask;
  for (const stream of [process.stdout, process.stderr]) {
    const write = stream.write.bind(stream);
    stream.write = (chunk, ...rest) => write(mask(chunk), ...rest);
  }
  process.on("uncaughtException", (error) => {
    console.error(error);
    process.exit(1);
  });
  return mask;
}

// 各接口的请求怎么发、客户端收到的用量怎么读。
const FORMATS = {
  chat: {
    path: () => "/v1/chat/completions",
    body: (model, text, max, stream) => ({ model, messages: [{ role: "user", content: text }], max_tokens: max, stream, ...(stream && { stream_options: { include_usage: true } }) }),
    usage: (u) => [u.prompt_tokens, u.completion_tokens],
  },
  responses: {
    path: () => "/v1/responses",
    body: (model, text, max, stream) => ({ model, input: text, max_output_tokens: max, stream }),
    usage: (u) => [u.input_tokens, u.output_tokens],
  },
  messages: {
    path: () => "/v1/messages",
    body: (model, text, max, stream) => ({ model, messages: [{ role: "user", content: text }], max_tokens: max, stream }),
    usage: (u) => [u.input_tokens + (u.cache_read_input_tokens ?? 0) + (u.cache_creation_input_tokens ?? 0), u.output_tokens],
  },
  gemini: {
    path: (model, stream) => `/v1beta/models/${model}:${stream ? "streamGenerateContent?alt=sse" : "generateContent"}`,
    body: (_, text, max) => ({ contents: [{ role: "user", parts: [{ text }] }], generationConfig: { maxOutputTokens: max } }),
    usage: (u) => [u.promptTokenCount, (u.candidatesTokenCount ?? 0) + (u.thoughtsTokenCount ?? 0)],
  },
};
const FAMILY = { chat: /./, responses: /gpt|codex|^o\d/i, messages: /claude/i, gemini: /gemini/i };

// 合并回复里的用量：整段 JSON，或 SSE 的各个事件。
function usageOf(text, stream) {
  const events = stream
    ? [...text.matchAll(/^data: ?(\{.*)$/gm)].map((m) => JSON.parse(m[1]))
    : [JSON.parse(text)];
  const parts = events.map((e) => e.usage ?? e.message?.usage ?? e.response?.usage ?? e.usageMetadata).filter(Boolean);
  return parts.length ? Object.assign({}, ...parts) : null;
}

export async function live(build = process.argv[2], { limit = 20 } = {}) {
  if (!/^\d+$/.test(build ?? "")) throw new Error("用法：node .github/scripts/live.mjs <PR 号或运行号>");
  const { url, key } = credentials();
  const mask = hide({ url, key });

  mkdirSync(join(root, "tmp"), { recursive: true });
  const dir = mkdtempSync(join(root, "tmp", "live-"));
  const data = join(dir, "data");
  let child;
  let exited;
  const remove = () => {
    child?.kill();
    rmSync(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 });
  };
  process.on("exit", remove);
  for (const signal of ["SIGINT", "SIGTERM", "SIGBREAK"]) process.on(signal, () => process.exit(130));

  const close = async () => {
    child?.kill();
    await exited;
    try {
      // 密钥只用环境变量引用，数据目录里不该出现它。
      const leaked = child && readdirSync(data, { recursive: true, withFileTypes: true })
        .filter((f) => f.isFile() && readFileSync(join(f.parentPath, f.name)).includes(key));
      if (leaked?.length) throw new Error(`密钥落盘了：${leaked.map((f) => f.name).join("、")}`);
    } finally {
      remove();
      process.off("exit", remove);
    }
  };

  try {
    const { id, manifest } = await downloadBuild(build, join(dir, "app"));
    console.log(`运行 ${id}，提交 ${manifest.checkout_sha.slice(0, 9)}`);
    mkdirSync(data);
    const env = { ...process.env, [KEY]: key, ELAINA_LISTEN: "127.0.0.1:0", TEMP: dir, TMP: dir, USERPROFILE: dir, APPDATA: dir, LOCALAPPDATA: dir };
    delete env.live_key;
    delete env.live_url;
    child = spawn(join(dir, "app", "elainahub.exe"), ["--headless", "--data", data], { env, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] });
    exited = new Promise((done) => child.once("exit", done));
    let errors = "";
    child.stderr.on("data", (chunk) => (errors += chunk));
    const [base, token] = await new Promise((done, fail) => {
      let text = "";
      const timer = setTimeout(() => fail(new Error(`30 秒内没启动：${errors}`)), 30_000);
      child.stdout.on("data", (chunk) => {
        const match = (text += chunk).match(/(http:\/\/127\.0\.0\.1:\d+)\/#t=(\w+)/);
        if (match) {
          clearTimeout(timer);
          done([match[1], match[2]]);
        }
      });
      child.once("error", fail);
      child.once("exit", (code) => fail(new Error(`程序退出，退出码 ${code}：${errors}`)));
    });

    const admin = async (method, path, body) => {
      const response = await fetch(base + path, {
        method, body: body && JSON.stringify(body), signal: AbortSignal.timeout(TIMEOUT),
        headers: { "x-elaina-admin": token, "content-type": "application/json" },
      });
      const text = await response.text();
      if (!response.ok) throw new Error(`${method} ${path}：HTTP ${response.status} ${text}`);
      return JSON.parse(text);
    };

    const ask = { base_url: url, key: `env:${KEY}` };
    const found = await admin("POST", "/api/discover", ask);
    const made = await admin("POST", "/api/upstreams", { ...ask, name: "live", discovery: found });
    if (!made.accounts?.added?.length) throw new Error(`渠道没加上账号：${JSON.stringify(made)}`);
    const { clients } = await admin("GET", "/api/state");
    const client = await admin("GET", `/api/clients/${encodeURIComponent(clients[0].id)}/key`);
    const prices = (await admin("GET", "/api/prices")).models;
    const records = async (origin) => (await admin("GET", `/api/requests?limit=1000&origin=${origin}`)).items;
    const probes = (await records("probe")).length;
    let used = probes;
    let last = 0;

    // 等这次请求记完账。一个时间只发一条，新出现的那条就是它。
    const recordOf = async () => {
      for (const end = Date.now() + 15_000; Date.now() < end; await new Promise((r) => setTimeout(r, 200))) {
        const [item] = (await admin("GET", "/api/requests?limit=1&origin=client")).items;
        if (item && item.id > last && item.cost_state !== "pending") {
          last = item.id;
          return await admin("GET", `/api/requests/${item.id}`);
        }
      }
      throw new Error("15 秒内没有等到请求记录");
    };

    // 原样发一条。不自动重试。
    const post = async (path, body, headers = {}) => {
      if (used >= limit) throw new Error(`到了请求数上限 ${limit}（含探测 ${probes} 条）`);
      used++;
      const response = await fetch(base + path, {
        method: "POST", body: JSON.stringify(body), signal: AbortSignal.timeout(TIMEOUT),
        headers: { authorization: `Bearer ${client.key}`, "content-type": "application/json", "anthropic-version": "2023-06-01", ...headers },
      });
      const text = await response.text();
      return { status: response.status, text, record: await recordOf() };
    };

    const send = async (protocol, model, { stream = false, text = "Reply with: ok", max = 64 } = {}) => {
      const format = FORMATS[protocol];
      const got = await post(format.path(model, stream), format.body(model, text, max, stream));
      const usage = got.status < 300 ? usageOf(got.text, stream) : null;
      return { ...got, protocol, model, stream, usage: usage && format.usage(usage) };
    };

    // 按价表手算。没有价格返回 null。
    // text 是回复原文：档位以上游在回复里报的为准，没报按标准价。
    const cost = ({ record, text }) => {
      const tried = record.tries.at(-1);
      const price = prices[tried?.official ?? tried?.model_sent ?? record.model];
      if (!price) return null;
      const u = record.usage;
      const day = new Date(record.time_ms);
      const minute = ((day.getUTCDay() + 6) % 7) * 1440 + day.getUTCHours() * 60 + day.getUTCMinutes();
      const rows = [price, ...(price.more ?? [])];
      let tier = [...text.matchAll(/"(?:service_tier|serviceTier)"\s*:\s*"(\w+)"/g)].at(-1)?.[1].toLowerCase();
      // OpenAI 把 priority 改名叫 fast，价表没有单独的 fast 价时就是 priority 价。
      if (tier === "fast" && !rows.some((row) => row.tier === "fast")) tier = "priority";
      const at = (row) => (row.from ? Date.parse(row.from) : 0);
      const since = Math.max(...rows.map(at).filter((from) => from <= record.time_ms));
      const context = u.input + u.cache_read + u.cache_write;
      const rank = (row) => (row.over ?? 0) * 4 + (row.tier ? 2 : 0) + (row.week ? 1 : 0);
      const rate = rows
        .filter((row) => at(row) === since && (!row.over || context > row.over) && (!row.tier || row.tier === tier) &&
          (!row.week || row.week.some(([a, b]) => minute >= a && minute < b)))
        .sort((a, b) => rank(b) - rank(a))[0];
      const hour = Math.min(u.cache_write_1h, u.cache_write);
      return (u.input * rate.in + u.cache_read * (rate.read ?? rate.in) + (u.cache_write - hour) * (rate.write ?? rate.in) +
        hour * (rate.write_1h ?? rate.write ?? rate.in) + u.output * rate.out) / 1e6;
    };

    // 默认的核对项，返回问题列表。
    const check = (got) => {
      const { status, text, stream, usage, record } = got;
      if (status >= 300) return [`HTTP ${status}：${text.slice(0, 300)}`];
      const problems = [];
      const u = record.usage;
      const kept = [u.input + u.cache_read + u.cache_write, u.output];
      if (!usage) problems.push("回复里没有用量");
      else if (usage[0] !== kept[0] || usage[1] !== kept[1]) problems.push(`用量不一致：客户端 ${usage}，网关 ${kept}`);
      if (record.error) problems.push(`记录里有错误：${JSON.stringify(record.error)}`);
      if (stream && record.ttft_ms == null) problems.push("流式没有首字时间");
      if (!record.duration_ms) problems.push("没有总耗时");
      const want = cost(got);
      if (want == null) {
        if (record.cost_usd != null) problems.push(`价表里没有价格，网关却记了 ${record.cost_usd}`);
      } else if (record.cost_usd == null || Math.abs(record.cost_usd - want) > 1e-9) {
        problems.push(`费用不一致：网关 ${record.cost_usd}（${record.cost_state}），手算 ${want}`);
      }
      return problems;
    };

    // 这个接口同族里最便宜的模型，没有同族的就在全部文本模型里挑。
    const pick = (protocol) => {
      const sum = (name) => (prices[name] ? prices[name].in + prices[name].out : Infinity);
      const text = found.models.filter((name) => !/embed|image|audio|tts|whisper|rerank|realtime|moderation/i.test(name));
      const family = text.filter((name) => FAMILY[protocol].test(name));
      return (family.length ? family : text).sort((a, b) => sum(a) - sum(b))[0];
    };

    return { models: found.models, endpoints: found.endpoints, probes, limit, used: () => used, admin, post, send, check, cost, pick, records, mask, close };
  } catch (error) {
    await close();
    throw error;
  }
}

async function main() {
  const hub = await live();
  let failed = 0;
  let passed = 0;
  try {
    console.log(`上游模型 ${hub.models.length} 个：${hub.models.join(" ")}`);
    console.log(`探测用了 ${hub.probes} 条请求，总上限 ${hub.limit}`);
    for (const protocol of Object.keys(FORMATS)) {
      const end = hub.endpoints.find((e) => e.protocol === protocol);
      const model = hub.pick(protocol);
      if (end?.status !== "yes" || !model) {
        const why = end?.status !== "yes" ? `探测结果 ${end?.status ?? "无"}：${JSON.stringify(end?.reason)}` : "没有可用的文本模型";
        console.log(`${end?.status === "unknown" ? "未确认" : "不支持"} ${protocol}（${why}）`);
        continue;
      }
      for (const stream of [false, true]) {
        const name = `${protocol} ${stream ? "流式" : "非流式"} ${model}`;
        try {
          const got = await hub.send(protocol, model, { stream });
          const problems = hub.check(got);
          const r = got.record;
          if (r.upstream_protocol !== protocol) problems.push(`没有直通，发给上游的接口是 ${r.upstream_protocol}`);
          console.log(`${problems.length ? "失败" : "通过"} ${name}：HTTP ${got.status}，结果 ${r.result}，尝试 ${r.attempts} 次，上游接口 ${r.upstream_protocol}，` +
            `用量 客户端 ${got.usage} / 网关 ${[r.usage.input + r.usage.cache_read + r.usage.cache_write, r.usage.output]}，` +
            `首字 ${r.ttft_ms ?? "-"} ms，总 ${r.duration_ms} ms，费用 ${r.cost_usd ?? "未知"}（${r.cost_state}），手算 ${hub.cost(got) ?? "无价格"}，上游报的档位 ${/"(?:service_tier|serviceTier)"\s*:\s*"(\w+)"/.exec(got.text)?.[1] ?? "无"}`);
          for (const problem of problems) console.log("  " + problem);
          // 网关照上游报的数记账，这类数不可信时只提醒，不算网关失败。
          if (got.usage?.[1] === 0) console.log("  注意：回复成功，但上游报的输出用量是 0，这条费用不可信");
          problems.length ? failed++ : passed++;
        } catch (error) {
          failed++;
          console.log(`失败 ${name}：${error.stack}${error.cause ? `\n  ${error.cause}` : ""}`);
        }
      }
    }
  } finally {
    await hub.close();
  }
  console.log(`通过 ${passed}，失败 ${failed}，请求共 ${hub.used()} 条。进程已停，数据目录已删`);
  if (failed || !passed) process.exitCode = 1;
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) await main();
