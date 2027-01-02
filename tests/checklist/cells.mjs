// 格子编号和检查项。检查项直接读仓库根目录的 协议转换清单.md。
import { readFileSync } from "node:fs";

export const CLIENTS = {
  CC: { client: "claude", format: "messages" },
  CX: { client: "codex", format: "responses" },
  PM: { client: "pi", format: "messages" },
  PR: { client: "pi", format: "responses" },
  PC: { client: "pi", format: "chat" },
  PG: { client: "pi", format: "gemini" },
  DM: { client: "dsh", format: "messages" },
  DR: { client: "dsh", format: "responses" },
  DC: { client: "dsh", format: "chat" },
  DG: { client: "dsh", format: "gemini" },
  GC: { client: "gemini", format: "gemini" },
};

const OFFICIAL = /(^|\.)(anthropic\.com|openai\.com|chatgpt\.com|googleapis\.com|deepseek\.com|amazonaws\.com)$/;
const at = (pattern) => (host) => pattern.test(host);
const relay = (host) => !OFFICIAL.test(host);
const key = (account) => account.kind === "api_key";
const any = () => true;
const blocked = "登录的刷新令牌会轮换，用副本会让原来的登录失效";
const ANTHROPIC = at(/(^|\.)anthropic\.com$/), VERTEX = at(/aiplatform\.googleapis\.com$/);

// host、account 用来在网关配置里认出这一行的渠道；blocked 是不许用副本测的原因。
const rows = (family, model, list) => Object.fromEntries(Object.entries(list).map(([id, row]) => [id, { family, model, ...row }]));
export const ROWS = {
  ...rows("Claude", "claude-haiku-5-5", {
    C1: { label: "官方长期令牌（setup token）", host: ANTHROPIC, account: (a) => a.kind === "claude" && a.plan === "setup-token" },
    C2: { label: "官方账号登录", blocked },
    C3: { label: "官方 API key", host: ANTHROPIC, account: key },
    C4: { label: "中转站", host: relay, account: key },
    C5: { label: "云平台（Bedrock、Vertex）", host: at(/(^|\.)amazonaws\.com$|aiplatform\.googleapis\.com$/), account: any },
  }),
  ...rows("GPT", "gpt-6.2-sol", {
    G1: { label: "官方账号登录（ChatGPT）", blocked },
    G2: { label: "官方 API key", host: at(/(^|\.)openai\.com$/), account: key },
    G3: { label: "中转站", host: relay, account: key },
  }),
  ...rows("Gemini", "gemini-4-hydrogen", {
    M1: { label: "官方 API key", host: at(/^generativelanguage\.googleapis\.com$/), account: key },
    M2: { label: "中转站", host: relay, account: key },
    M3: { label: "云平台（Vertex）", host: VERTEX, account: any },
  }),
  ...rows("DeepSeek", "deepseek-flash", {
    D1: { label: "官方 API key", host: at(/(^|\.)deepseek\.com$/), account: key },
    D2: { label: "中转站", model: "deepseek-v4.1-flash", host: relay, account: key },
  }),
};

// 只认“检查项”那一节的表，别的表里也有同样的编号。
const table = readFileSync(new URL("../../协议转换清单.md", import.meta.url), "utf8").split("\n## 检查项")[1]?.split("\n## ")[0] ?? "";
export const COLUMNS = {};
for (const [, column, item, line] of table.matchAll(/^\| (\S+?)-(\d+) \| (.+?) \|/gm)) (COLUMNS[column] ??= [])[item - 1] = line;
const count = Object.values(COLUMNS).flat().length;
if (count !== 41) throw new Error("协议转换清单.md 的“检查项”表应有 41 项，读到 " + count + " 项");

export const FAMILIES = ["Claude", "GPT", "Gemini", "DeepSeek"];
// 切换表只写模型类别，这里给出默认用哪一行。对角线的第二个渠道另选。
const HOME = { Claude: "C1", GPT: "G3", Gemini: "M1", DeepSeek: "D1" };
const PEER = { Claude: "C4", GPT: "G3", Gemini: "M2", DeepSeek: "D2" };
const other = (row) => ROWS[row].family === "Claude" ? "G3" : "C1";

// 没过时换哪一行做对照，按下游格式排：先选客户端原生格式的，再选能给思考、能搜索的。
const CONTROL = {
  messages: ["C1", "C3", "D1", "D2", "G3"],
  responses: ["G2", "G3", "C1", "D1", "D2"],
  chat: ["D1", "D2", "G3", "C1"],
  gemini: ["M1", "M2", "D1", "D2", "G3", "C1"],
};

// 对照格子：换掉出问题的那一行，切换表换的是目标。DSH 不管选哪种格式，搜索请求都走 Messages，对照也按它选。
export function controls(cell) {
  const format = cell.column === "联网搜索" && CLIENTS[cell.down].client === "dsh" ? "messages" : CLIENTS[cell.down].format;
  const switching = cell.column === "切换", family = ROWS[switching ? cell.to : cell.from].family;
  return CONTROL[format].filter((row) => ROWS[row].family !== family).map((row) => switching
    ? { ...cell, id: cell.down + "-" + cell.from + "→" + row, to: row }
    : { ...cell, id: cell.down + "-" + row + "-" + cell.column, from: row, to: other(row) });
}

export function parseCell(text) {
  const [down, second, third, extra] = text.split("-");
  if (!CLIENTS[down] || extra !== undefined) return null;
  if (ROWS[second] && third !== "切换" && COLUMNS[third])
    return { id: text, down, column: third, from: second, to: other(second), items: COLUMNS[third].map((_, i) => i + 1) };
  if (!FAMILIES.includes(second) || !FAMILIES.includes(third)) return null;
  const same = second === third;
  return { id: text, down, column: "切换", from: HOME[second], to: (same ? PEER : HOME)[third], items: same ? [9] : [1, 2, 3, 4, 5, 6, 7, 8] };
}
