// 合并 LiteLLM 和 models.dev 的公开价格，更新 assets/prices.json。异常的条目保持原样，列进报告等人看。
// 用法：node prices.mjs <价表> <litellm.json> <modelsdev.json> <报告.md> [接受的模型，逗号分隔] [main 现在的价表] [上次发布时 main 的价表]
// 后两份不同的地方是人在 main 里改正的，以它为准。
import { readFileSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { gzipSync } from "node:zlib";

const [tablePath, litellmPath, modelsDevPath, reportPath, acceptText = "", ownPath, lastPath] = process.argv.slice(2);
if (!reportPath) throw new Error("参数不够");
const read = (path) => JSON.parse(readFileSync(path, "utf8"));
const table = read(tablePath);
const start = JSON.stringify(table.models);
const today = new Date().toISOString().slice(0, 10);
// 来源里从哪天起没有它。摊开比价时不带，最后再写回去。
const keptSince = Object.fromEntries(Object.entries(table.models).filter(([, e]) => e.kept).map(([name, e]) => [name, e.kept]));
table.models = unfold(table.models);
const litellm = read(litellmPath);
const modelsDev = read(modelsDevPath);
const accept = new Set(acceptText.split(",").map((s) => s.trim().toLowerCase()).filter(Boolean));

// 只收厂商自己的直连价。靠前的先占名字：同名模型以原厂为准。
const VENDORS = [
  ["anthropic", "anthropic"], ["openai", "openai"], ["gemini", "google"], ["deepseek", "deepseek"],
  ["moonshot", "moonshotai"], ["zai", "zai"], ["minimax", "minimax"], ["xai", "xai"],
  ["xiaomi_mimo", "xiaomi"], ["meta", "meta"], ["mistral", "mistral"], ["dashscope", "alibaba"],
];
// 模型名自己说明是谁家的。别家也会托管它，价格不是官方价，原厂没有列出时也不能拿来顶替。
const BRANDS = [
  [/^claude/, "anthropic"], [/^(gpt|chatgpt|codex|o\d)/, "openai"], [/^(gemini|gemma)/, "google"], [/^deepseek/, "deepseek"],
  [/^(kimi|moonshot)/, "moonshotai"], [/^(zai-)?glm/, "zai"], [/^minimax/, "minimax"], [/^grok/, "xai"],
  [/^mimo/, "xiaomi"], [/^(llama|muse)/, "meta"], [/^(mistral|ministral|magistral|codestral|devstral|pixtral|voxtral)/, "mistral"],
  [/^(qwen|qwq|qvq)/, "alibaba"],
];
const hosted = (name, vendor) => BRANDS.some(([mark, owner]) => owner !== vendor && mark.test(name));
const NOT_TEXT = /^ft:|container|audio|realtime|tts|image|live|lyria|robotics|omni|transcribe|deep-research/;
const DIFFER = 0.01; // 两个来源相差超过它就不自动更新
const JUMP = 0.5; // 一次变化超过它就不自动更新
const MIN_KEPT = 0.8; // 来源里认得的模型少于现有的八成，当作来源坏了
const MAX_GZIP = 300 * 1024;
const FIELDS = ["in", "read", "write", "write_1h", "out"];

// 两个来源对不上、但人已经照官网核过的价。每天的运行直接用它，不会再扣下。价格是美元每百万 token。
// qwen：https://www.alibabacloud.com/help/en/model-studio/model-pricing 新加坡（国际）原价，2026-12-28 核对。
// 官网页面没列缓存价，read、write 沿用 LiteLLM，没有照官网核过。qwen3.7-plus 页面标着限时八折，这里记原价。
const REVIEWED = {
  "qwen4-max": { vendor: "alibaba", in: 1.5, read: 0.075, write: 1.875, out: 4.5 },
  "qwen3.8-flash": { vendor: "alibaba", in: 0.15, read: 0.016, write: 0.2, out: 0.47 },
  "qwen3.7-plus": { vendor: "alibaba", in: 0.4, read: 0.08, write: 0.5, out: 1.6, more: [{ over: 256000, in: 1.2, read: 0.24, write: 1.5, out: 4.8 }] },
};

// 官网写明已经退役、由另一个型号代答并按它收费的旧名，和官网给同一个型号的别的写法。来源的价和它们无关，每天都并进主名字。
// deepseek：https://api-docs.deepseek.com/quick_start/pricing ，2026-12-28 核对。
const ALIASES = {
  "deepseek-flash": ["deepseek-v4-flash", "deepseek-v4-flash-vision-exp", "deepseek-v4.1-flash"],
};
const ALIASED = new Set(Object.values(ALIASES).flat());

const bare = (name) => name.toLowerCase().split("/").at(-1);
const perMillion = (v) => Number((v * 1e6).toPrecision(12));
const near = (a, b, limit) => a === b || Math.abs(a - b) <= limit * Math.min(Math.abs(a), Math.abs(b)) + 1e-12;

const KEY = /^(input_cost_per_token|output_cost_per_token|cache_read_input_token_cost|cache_creation_input_token_cost)(_above_1hr)?(?:_above_(\d+)k_tokens)?(?:_(flex|priority|ultrafast))?$/;
const FIELD = {
  input_cost_per_token: "in",
  output_cost_per_token: "out",
  cache_read_input_token_cost: "read",
  cache_creation_input_token_cost: "write",
};

/** 一个 LiteLLM 对象里的全部单价，按档位和上下文长度分行。缺输入价或输出价的行不要。 */
function rowsOf(raw, extra = {}) {
  const rows = new Map();
  const add = (over, tier, field, value) => {
    const key = `${over}|${tier}`;
    if (!rows.has(key)) rows.set(key, { ...(tier && { tier }), ...(over && { over }), ...extra });
    rows.get(key)[field] = perMillion(value);
  };
  for (const [name, value] of Object.entries(raw)) {
    const m = KEY.exec(name);
    if (!m || typeof value !== "number") continue;
    if (m[2] && FIELD[m[1]] !== "write") continue;
    add(Number(m[3] ?? 0) * 1000, m[4] ?? "", FIELD[m[1]] + (m[2] ? "_1h" : ""), value);
  }
  for (const step of raw.tiered_pricing ?? []) {
    for (const [name, field] of Object.entries(FIELD)) {
      if (typeof step[name] === "number") add(step.range[0], "", field, step[name]);
    }
  }
  const fast = raw.provider_specific_entry?.fast;
  const base = rows.get("0|");
  if (fast && base) {
    const scaled = FIELDS.filter((f) => base[f] !== undefined).map((f) => [f, Number((base[f] * fast).toPrecision(12))]);
    rows.set("0|fast", { tier: "fast", ...extra, ...Object.fromEntries(scaled) });
  }
  const order = ["tier", "over", "from", "week", ...FIELDS];
  const tidy = (row) => Object.fromEntries(order.filter((k) => row[k] !== undefined).map((k) => [k, row[k]]));
  return [...rows.values()].filter((r) => r.in !== undefined && r.out !== undefined).map(tidy);
}

/** 低谷时段换成“一周里的第几分钟”，周一零点（UTC）是 0。 */
function weekMinutes(off) {
  const minute = (text) => { const [h, m] = text.split(":").map(Number); return h * 60 + m; };
  const spans = [];
  for (const w of off.windows ?? [{ hours_utc: off.hours_utc, weekdays: [1, 2, 3, 4, 5, 6, 7] }]) {
    for (const day of w.weekdays) {
      for (const hours of [w.hours_utc].flat()) {
        const [from, to] = hours.split("-").map(minute);
        spans.push([(day - 1) * 1440 + from, (day - 1) * 1440 + (to > from ? to : 1440)]);
        if (to < from && to > 0) spans.push([(day % 7) * 1440, (day % 7) * 1440 + to]);
      }
    }
  }
  return spans.sort((a, b) => a[0] - b[0]);
}

/** 和插件里 `names::key`、`undated` 的规则一致：两个名字查到同一条价格，就算同一个模型。 */
function plain(name) {
  let key = name.replace(/[.@]/g, "-");
  for (let at = key.lastIndexOf("-"); at > 0; at = key.lastIndexOf("-", at - 1)) {
    const tail = key.slice(at).replaceAll("-", "");
    if (/\D/.test(tail)) break;
    if (tail.length >= 3) {
      key = key.slice(0, at);
      at = key.length;
    }
  }
  return key;
}

function fromLitellm() {
  const all = new Map();
  const owners = new Map();
  for (const [provider, vendor] of VENDORS) {
    for (const [key, raw] of Object.entries(litellm)) {
      const name = bare(key);
      if (raw.litellm_provider !== provider || !["chat", "responses"].includes(raw.mode) || NOT_TEXT.test(name)) continue;
      if (hosted(name, vendor)) continue;
      // 别家托管的同一个模型不收。
      const owner = owners.get(plain(name)) ?? vendor;
      if (owner !== vendor) continue;
      const [base, ...more] = rowsOf(raw).sort((a, b) => (a.over ?? 0) - (b.over ?? 0) || Number(!!a.tier) - Number(!!b.tier));
      if (!base || base.over || base.tier) continue;
      if (raw.off_peak_pricing) more.push(...rowsOf(raw.off_peak_pricing, { week: weekMinutes(raw.off_peak_pricing) }));
      for (const next of raw.scheduled_pricing ?? []) more.push(...rowsOf(next, { from: next.effective_at }));
      const old = all.get(name);
      if (old && (old.vendor !== vendor || key.includes("/"))) continue;
      owners.set(plain(name), vendor);
      all.set(name, { vendor, ...base, ...(more.length && { more }) });
    }
  }
  return all;
}

/** models.dev 的同名模型；它没有的返回 undefined。 */
function second(vendor, name) {
  const models = modelsDev[vendor]?.models ?? {};
  const cost = Object.entries(models).find(([id]) => bare(id) === name)?.[1].cost;
  if (cost?.input === undefined || cost?.output === undefined) return undefined;
  return { in: cost.input, out: cost.output, read: cost.cache_read, write: cost.cache_write || undefined };
}

/** 现价、低谷价、已公布的新价，对上任何一个都算一致。返回对不上的说法，一致时为空串。 */
function disagreement(entry, other) {
  const rows = [entry, ...(entry.more ?? []).filter((r) => r.week || (r.from && !r.tier && !r.over))];
  const fields = ["in", "out", "read", "write"];
  const bad = (row) => fields.filter((f) => row[f] !== undefined && other[f] !== undefined && !near(row[f], other[f], DIFFER));
  if (rows.some((row) => bad(row).length === 0)) return "";
  return bad(entry).map((f) => `${f}：LiteLLM ${entry[f]}，models.dev ${other[f]}`).join("；");
}

/** 价表里 `same` 是同一个模型的其他官方写法。比价时逐个比，所以先摊开。 */
function unfold(models) {
  const flat = {};
  for (const [name, { same = [], kept, ...entry }] of Object.entries(models)) {
    for (const each of [name, ...same]) flat[each] = entry;
  }
  return flat;
}

/** 带日期的、-latest 的、只差标点的写法并进主名字，厂商和每一档价格都要完全一样。没有不带日期的名字时不并。 */
function fold(flat) {
  const listed = (name) => second(flat[name].vendor, name) !== undefined;
  const text = (name) => JSON.stringify(flat[name]);
  const mains = new Map();
  for (const name of Object.keys(flat).sort()) {
    const key = name.replace(/[.@]/g, "-");
    const old = mains.get(key);
    if (!old || (listed(name) && !listed(old))) mains.set(key, name);
  }
  const out = {};
  const same = new Map(Object.entries(ALIASES).map(([main, names]) => [main, [...names]]));
  for (const name of Object.keys(flat).sort()) {
    const key = name.replace(/[.@]/g, "-");
    const bases = [key.replace(/-(latest|\d{4}-\d{2}-\d{2}|\d{8}|\d{4})$/, ""), key];
    const main = bases.map((base) => mains.get(base)).find((main) => main && text(main) === text(name)) ?? name;
    if (main === name) out[name] = flat[name];
    else same.set(main, [...(same.get(main) ?? []), name]);
  }
  for (const [main, names] of same) {
    if (!out[main]) throw new Error(`${main} 不在价表里，或自己也并进了别的名字`);
    const { vendor, ...rest } = out[main];
    out[main] = { vendor, same: names.sort(), ...rest };
  }
  return out;
}

/** 现在在用的那批档，门槛低的在前。和插件 merge.rs 的规则一致。 */
function live(entry) {
  const rows = [entry, ...(entry.more ?? [])];
  const from = (row) => (row.from ? Date.parse(row.from) : 0);
  const since = Math.max(...rows.map(from).filter((t) => t <= Date.now()));
  return rows.filter((row) => from(row) === since).sort((a, b) => (a.over ?? 0) - (b.over ?? 0));
}
const kind = (row) => [row.tier, row.over && "长上下文", row.week && "低谷"].filter(Boolean).join(" ");

/** 每一档都比。返回 [变化太大的, 没了的]，都是给人看的话。 */
function compare(before, after) {
  const [old, now] = [live(before), live(after)];
  const jumped = [], lost = [];
  old.forEach((row, at) => {
    const nth = old.slice(0, at).filter((r) => kind(r) === kind(row)).length;
    const next = now.filter((r) => kind(r) === kind(row))[nth];
    if (!next) return lost.push(`${kind(row) || "标准"}价`);
    if ((row.over ?? 0) !== (next.over ?? 0)) jumped.push(`${kind(row)} 门槛：${row.over ?? 0} → ${next.over ?? 0}`);
    // 长上下文价变得和标准价一样，等于丢了加价。
    const flat = (a, b) => FIELDS.every((f) => a[f] === b[f]);
    if (row.over && !flat(row, old[0]) && flat(next, now[0])) lost.push(`${kind(row)}加价`);
    for (const f of FIELDS) {
      if (row[f] === undefined) continue;
      if (next[f] === undefined) lost.push(`${kind(row)} ${f}`.trim());
      else if (Math.abs(next[f] - row[f]) >= JUMP * row[f] && next[f] !== row[f]) jumped.push(`${kind(row)} ${f}：${row[f]} → ${next[f]}`.trim());
    }
  });
  return [jumped, lost];
}

const digest = (entry) => createHash("sha256").update(JSON.stringify(entry ?? null)).digest("hex").slice(0, 8);

const found = fromLitellm();
// 早先误收的托管价要删掉，不能当作“来源里已经没有”留着。
const wrong = Object.keys(table.models).filter((name) => hosted(name, table.models[name].vendor));
for (const name of [...wrong, ...ALIASED]) delete table.models[name];
for (const name of ALIASED) found.delete(name);
// 人在 main 里改正过的价。记下当时来源的价：来源没变就一直用改正的，来源变了才重新跟着走。
const corrected = [];
if (ownPath) {
  const [own, last] = [unfold(read(ownPath).models), unfold(read(lastPath).models)];
  for (const [name, entry] of Object.entries(own)) {
    const same = (other) => JSON.stringify(other) === JSON.stringify(entry);
    if (ALIASED.has(name) || same(last[name]) || same(table.models[name])) continue;
    table.models[name] = { ...entry, hand: digest(found.get(name)) };
    corrected.push(`${name}：in ${entry.in}，out ${entry.out}`);
  }
}
const known = Object.keys(table.models);
const still = known.filter((name) => found.has(name)).length;
if (still < known.length * MIN_KEPT) throw new Error(`LiteLLM 里只剩 ${still}/${known.length} 个现有模型，来源可能坏了，不更新`);
const checked = [...found].filter(([name, e]) => second(e.vendor, name)).length;
if (checked < 100) throw new Error(`models.dev 只对得上 ${checked} 个模型，来源可能坏了，不更新`);

const models = { ...table.models };
const keyed = new Map(Object.keys(models).map((name) => [name.replace(/[.@]/g, "-"), name]));
const added = [], changed = [], held = [];
// 来源的价变了，可能是官网调价了，提醒人回去核对。
const recheck = Object.entries(REVIEWED)
  .filter(([name, e]) => found.has(name) && (found.get(name).in !== e.in || found.get(name).out !== e.out))
  .map(([name, e]) => `${name}：官网核对价 in ${e.in} out ${e.out}，LiteLLM in ${found.get(name).in} out ${found.get(name).out}`);
if (recheck.length) console.log(`::warning::${recheck.length} 个官网核对过的价和 LiteLLM 不同，见运行摘要`);
for (const [name, entry] of Object.entries(REVIEWED)) {
  if (JSON.stringify(table.models[name]) === JSON.stringify(entry)) continue;
  models[name] = entry;
  keyed.set(name.replace(/[.@]/g, "-"), name);
  (table.models[name] ? changed : added).push(name);
}
for (const [name, entry] of found) {
  if (Object.hasOwn(REVIEWED, name)) continue;
  const before = table.models[name];
  if (before && (before.hand === digest(entry) || JSON.stringify(before) === JSON.stringify(entry))) continue;
  const other = second(entry.vendor, name);
  const reasons = [];
  const rows = [entry, ...(entry.more ?? [])];
  if (rows.some((r) => r.read > r.in)) reasons.push("缓存读价高于输入价");
  if (rows.some((r) => FIELDS.some((f) => r[f] < 0))) reasons.push("有负数价格");
  if (entry.in === 0 && entry.out === 0 && !(other?.in === 0 && other?.out === 0)) reasons.push("价格是 0，另一来源没有证实");
  const differ = other && disagreement(entry, other);
  if (differ) reasons.push(`两个来源相差超过 1%（${differ}）`);
  const twin = keyed.get(name.replace(/[.@]/g, "-"));
  if (twin && twin !== name && JSON.stringify(models[twin]) !== JSON.stringify(entry)) reasons.push(`和 ${twin} 只差标点，价格却不同`);
  const [jumped, lost] = before ? compare(before, entry) : [[], []];
  if (jumped.length) reasons.push(`单次变化达到 50% 或改了门槛（${jumped.join("；")}）`);
  if (lost.length) reasons.push(`少了原来有的价（${lost.join("；")}）`);
  if (reasons.length && (!accept.has(name) || reasons.some((r) => r.startsWith("和 ")))) {
    held.push(`${name}：${reasons.join("；")}。${before ? "保留原价" : "暂不收录"}`);
    continue;
  }
  models[name] = entry;
  keyed.set(name.replace(/[.@]/g, "-"), name);
  (before ? changed : added).push(before ? `${name}：in ${before.in} → ${entry.in}，out ${before.out} → ${entry.out}` : name);
}
const gone = known.filter((name) => !found.has(name) && !Object.hasOwn(REVIEWED, name));

if (held.length) console.log(`::warning::${held.length} 个模型的价格没有自动更新，见运行摘要`);

const folded = fold(models);
for (const [name, entry] of Object.entries(folded)) {
  if ([name, ...(entry.same ?? [])].every((each) => gone.includes(each))) entry.kept = keptSince[name] ?? today;
}
// 名字怎么归变了也算变动：插件只收日期不比现在旧的价表。
const touched = JSON.stringify(folded) !== start;
const lines = Object.keys(folded).sort().map((name) => `    ${JSON.stringify(name)}: ${JSON.stringify(folded[name])}`);
const text = `{
  "about": "由 .github/scripts/prices.mjs 生成。单位是每一百万 token 多少美元。来源 LiteLLM（MIT）和 models.dev（MIT）",
  "updated": ${JSON.stringify(touched ? today : table.updated)},
  "models": {
${lines.join(",\n")}
  }
}
`;
const packed = gzipSync(text).length;
if (packed > MAX_GZIP) throw new Error(`价表压缩后 ${packed} 字节，超过 300 KB`);
if (text !== readFileSync(tablePath, "utf8")) writeFileSync(tablePath, text);

const section = (title, items) => (items.length ? `## ${title}（${items.length}）\n\n${items.map((i) => `- ${i}`).join("\n")}\n` : "");
const fresh = added.length > 40 ? [...added.slice(0, 40), `另外 ${added.length - 40} 个见文件`] : added;
writeFileSync(reportPath, [
  `共 ${lines.length} 个模型，压缩后 ${packed} 字节。${checked} 个有 models.dev 对照，其余只有 LiteLLM 一个来源。\n`,
  section("没有自动更新，要人看", held),
  section("官网核对价要复查", recheck),
  section("不是原厂的价，已删掉", wrong),
  section("main 里人改正的，以它为准", corrected),
  section("改了价", changed),
  section("新收录", fresh),
  section("来源里已经没有，保留旧价", gone),
  held.length ? "确认某个价格没错：手动运行这个工作流，在 accept 里填模型名，多个用逗号隔开。\n" : "",
].filter(Boolean).join("\n"));
console.log(JSON.stringify({ models: lines.length, packed, added: added.length, changed: changed.length, held: held.length, gone: gone.length }));
