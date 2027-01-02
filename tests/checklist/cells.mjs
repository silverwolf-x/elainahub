// 格子编号和检查项，与仓库根目录的 协议转换清单.md 一致。
export const CLIENTS = {
  CC: { client: "claude", format: "messages", label: "Claude Code · Messages" },
  CX: { client: "codex", format: "responses", label: "Codex · Responses" },
  PM: { client: "pi", format: "messages", label: "Pi Agent · Messages" },
  PR: { client: "pi", format: "responses", label: "Pi Agent · Responses" },
  PC: { client: "pi", format: "chat", label: "Pi Agent · Chat" },
  PG: { client: "pi", format: "gemini", label: "Pi Agent · Gemini" },
  DM: { client: "dsh", format: "messages", label: "DeepSeek Harness · Messages" },
  DR: { client: "dsh", format: "responses", label: "DeepSeek Harness · Responses" },
  DC: { client: "dsh", format: "chat", label: "DeepSeek Harness · Chat" },
  DG: { client: "dsh", format: "gemini", label: "DeepSeek Harness · Gemini" },
  GC: { client: "gemini", format: "gemini", label: "Gemini CLI · Gemini" },
};

const OFFICIAL = /(^|\.)(anthropic\.com|openai\.com|chatgpt\.com|googleapis\.com|deepseek\.com|amazonaws\.com)$/;
const at = (pattern) => (host) => pattern.test(host);
const relay = (host) => !OFFICIAL.test(host);
const key = (account) => account.kind === "api_key";
const ROTATES = "登录的刷新令牌会轮换，用副本会让原来的登录失效";

// host、account 用来在网关配置里认出这一行的渠道；blocked 是不许用副本测的原因。
export const ROWS = {
  C1: { family: "Claude", label: "官方长期令牌（setup token）", model: "claude-haiku-5-5", host: at(/(^|\.)anthropic\.com$/), account: (a) => a.kind === "claude" && a.plan === "setup-token" },
  C2: { family: "Claude", label: "官方账号登录", model: "claude-haiku-5-5", blocked: ROTATES },
  C3: { family: "Claude", label: "官方 API key", model: "claude-haiku-5-5", host: at(/(^|\.)anthropic\.com$/), account: key },
  C4: { family: "Claude", label: "中转站", model: "claude-haiku-5-5", host: relay, account: key },
  C5: { family: "Claude", label: "云平台（Bedrock、Vertex）", model: "claude-haiku-5-5", host: at(/(^|\.)amazonaws\.com$|aiplatform\.googleapis\.com$/), account: () => true },
  G1: { family: "GPT", label: "官方账号登录（ChatGPT）", model: "gpt-6.2-sol", blocked: ROTATES },
  G2: { family: "GPT", label: "官方 API key", model: "gpt-6.2-sol", host: at(/(^|\.)openai\.com$/), account: key },
  G3: { family: "GPT", label: "中转站", model: "gpt-6.2-sol", host: relay, account: key },
  M1: { family: "Gemini", label: "官方 API key", model: "gemini-4-hydrogen", host: at(/^generativelanguage\.googleapis\.com$/), account: key },
  M2: { family: "Gemini", label: "中转站", model: "gemini-4-hydrogen", host: relay, account: key },
  M3: { family: "Gemini", label: "云平台（Vertex）", model: "gemini-4-hydrogen", host: at(/aiplatform\.googleapis\.com$/), account: () => true },
  D1: { family: "DeepSeek", label: "官方 API key", model: "deepseek-flash", host: at(/(^|\.)deepseek\.com$/), account: key },
  D2: { family: "DeepSeek", label: "中转站", model: "deepseek-v4.1-flash", host: relay, account: key },
};

export const COLUMNS = {
  正常: ["流式文字完整，不缺不重", "思考能显示，下一轮带着思考历史不报错", "调用一个工具，拿到结果后继续", "同一轮调用多个工具，结果不串", "连续聊多轮，前面的内容还在", "上游很久没出字时，客户端不断开", "上游限流或中途断开时，能换渠道继续，或给出清楚的报错", "网关记下用量和费用"],
  打断续问: ["输出文字时按停，接着问", "思考时按停，接着问", "工具运行时按停，接着问", "联网搜索时按停，接着问", "按停后，网关里的旧请求随之结束"],
  子代理: ["子代理和主代理用同一个模型", "子代理用另一类模型", "多个子代理同时运行，内容不串", "结果能交回主代理", "打断子代理后，主代理能继续"],
  压缩: ["手动压缩", "上下文快满时自动压缩", "压缩后接着聊，还记得前面的内容", "压缩后再压缩一次", "历史里有工具、搜索和图片时压缩"],
  联网搜索: ["能搜到结果", "显示来源网址", "搜完下一轮能接着聊", "同一轮既搜索又用普通工具", "搜索失败时，对话能继续"],
  图片: ["用户贴一张图", "用户一次贴多张图", "工具返回截图", "历史里有旧图时接着聊"],
  切换: ["只有文字的历史", "带思考的历史", "工具没跑完就切换", "工具已跑完的历史", "带搜索记录的历史", "带图片的历史", "压缩过的历史", "切过去再切回来", "同类模型换渠道（对角线）"],
};

export const FAMILIES = ["Claude", "GPT", "Gemini", "DeepSeek"];
// 切换表只写模型类别，这里给出默认用哪一行。对角线的第二个渠道另选。
const HOME = { Claude: "C1", GPT: "G3", Gemini: "M1", DeepSeek: "D1" };
const PEER = { Claude: "C4", GPT: "G3", Gemini: "M2", DeepSeek: "D2" };

// 没过时换哪一行做对照，按下游格式排：先选客户端原生格式的，再选能给思考、能搜索的。
export const CONTROL = {
  messages: ["C1", "C3", "D1", "D2", "G3"],
  responses: ["G2", "G3", "C1", "D1", "D2"],
  chat: ["D1", "D2", "G3", "C1"],
  gemini: ["M1", "M2", "D1", "D2", "G3", "C1"],
};

// 对照格子：换掉出问题的那一行。切换表换的是目标。DSH 不管选哪种格式，搜索请求都走 Messages，对照也按它选。
export const controls = (cell) => CONTROL[cell.column === "联网搜索" && CLIENTS[cell.down].client === "dsh" ? "messages" : CLIENTS[cell.down].format]
  .filter((row) => ROWS[row].family !== ROWS[cell.column === "切换" ? cell.to : cell.from].family)
  .map((row) => cell.column === "切换" ? { ...cell, id: cell.down + "-" + cell.from + "→" + row, to: row } : { ...cell, id: cell.down + "-" + row + "-" + cell.column, from: row, to: ROWS[row].family === "Claude" ? "G3" : "C1" });

export function parseCell(text) {
  const [down, second, third, extra] = text.split("-");
  if (!CLIENTS[down] || extra !== undefined) return null;
  if (ROWS[second] && third !== "切换" && COLUMNS[third])
    return { id: text, down, column: third, from: second, to: ROWS[second].family === "Claude" ? "G3" : "C1", items: COLUMNS[third].map((_, i) => i + 1) };
  if (!FAMILIES.includes(second) || !FAMILIES.includes(third)) return null;
  const same = second === third;
  return { id: text, down, column: "切换", from: HOME[second], to: (same ? PEER : HOME)[third], items: same ? [9] : [1, 2, 3, 4, 5, 6, 7, 8] };
}

export const allCells = () => Object.keys(CLIENTS).flatMap((down) => [
  ...Object.keys(ROWS).flatMap((row) => Object.keys(COLUMNS).filter((c) => c !== "切换").map((column) => down + "-" + row + "-" + column)),
  ...FAMILIES.flatMap((from) => FAMILIES.map((to) => down + "-" + from + "-" + to)),
]);
