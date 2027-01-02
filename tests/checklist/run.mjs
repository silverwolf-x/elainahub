// 主动跑协议转换清单里的格子。只打真实上游，会花钱。用法见 --help。
import { existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { downloadBuild, root } from "../../.github/scripts/build.mjs";
import { veil } from "../../.github/scripts/live.mjs";
import { findClient, pickChannels, RESULTS, runCell } from "./cell.mjs";
import { allCells, CLIENTS, COLUMNS, FAMILIES, parseCell, ROWS } from "./cells.mjs";
import { gateway, privateWords } from "./gateway.mjs";
import { alive, stopAll } from "./process.mjs";

const HELP = `用真实客户端和真实上游跑协议转换清单里的格子。只在手动运行时才跑。

  node tests/checklist/run.mjs <文件.json>     一个文件里挑下游、上游、内容，示例见 tests/checklist/example.json
  node tests/checklist/run.mjs <格子> [选项]   例如 CC-G3-压缩 --items 1,3，或 CX-GPT-Claude --items 7

选项（括号里是文件里对应的写法，命令行的优先）：
  --gateway <路径或号>  （网关）网关程序的路径，或 PR 号、运行号（自动下载编好的便携版），必填
  --items <1,3>         （检查项）只跑这几项，不写就跑整格
  --mode <走法>         （走法）convert 关掉渠道的其他格式，强制网关转换（默认）；direct 按渠道原样走
  --model <模型>        （模型）换掉这一行默认的便宜模型
  --channel <第几个>    （渠道）同一行有多个渠道时用第几个，默认 1，数量见 --check
  --from <行>           （从）切换表从哪一行切走，默认 Claude=C1、GPT=G3、Gemini=M1、DeepSeek=D1
  --to <行>             （到）切换的目标行，或子代理-2 里子代理用的行
  --to-model <模型>     （到模型）换掉目标行的默认模型
  --to-channel <第几个> （到渠道）目标行用第几个渠道
  --client <路径>       （客户端）客户端程序或它的 .js 入口，默认从 PATH 里找；DSH 指 @deepseek-ai/dsh/lib/bin.js
  --config <目录>       （网关配置）从哪里复制网关配置，只读，默认是本机网关的数据目录
  --limit <条数>        （上限）每一项最多发多少条请求，重跑和对照各自另算，默认 60
  --timeout <秒>        （超时）每一轮对话最多等多久，默认 90
  --no-control          （对照: false）没过时不用另一个上游对照，结果里会注明
  --out <文件>          （结果）结果 JSON 写到哪里，默认 tmp/checklist/
  --keep                保留工作目录和请求记录供排查，含凭据的文件照样删
  --check               只检查客户端、渠道和凭据，不发请求
  --list                列出所有格子和检查项
  --help                显示这段说明

结果：通过；没过，有证据且对照通过；没测到，没触发到或分不清；框架出错，与检查项无关。
退出码：0 全部通过，1 有没过的，2 有没测到的，3 参数或文件写错，4 有框架出错。同时有几种时取 4、1、2 里靠前的。
可以同时开几个，互不影响。强行结束 node 进程时来不及清理，下次启动会自动删掉它留下的目录。`;

const quit = (message) => { console.error(message); process.exit(3); };
// 文件里的键和命令行选项一一对应。
const KEYS = { 网关: "gateway", 检查项: "items", 走法: "mode", 模型: "model", 渠道: "channel", 从: "from", 到: "to", 到模型: "to-model", 到渠道: "to-channel", 客户端: "client", 网关配置: "config", 上限: "limit", 超时: "timeout", 对照: "control", 结果: "out" };
const text = { type: "string" }, flag = { type: "boolean" };
let args;
try {
  args = parseArgs({ allowPositionals: true, allowNegative: true, options: { ...Object.fromEntries(Object.values(KEYS).map((key) => [key, text])), control: flag, keep: flag, check: flag, list: flag, help: flag } });
} catch (error) { quit(error.message + "\n用 --help 看全部选项"); }
const { values: given, positionals: [name] } = args;

if (given.help || (!name && !given.list)) { console.log(HELP); process.exit(given.help ? 0 : 3); }
if (given.list) {
  for (const [column, items] of Object.entries(COLUMNS)) console.log(items.map((line, i) => column + "-" + (i + 1) + "  " + line).join("\n"));
  console.log(allCells().join("\n"));
  process.exit(0);
}

// 三个维度按组合展开。切换只和“Claude-GPT”这样的上游配，其余内容只和行编号配。
function expand(file) {
  let plan;
  try { plan = JSON.parse(readFileSync(file, "utf8")); } catch (error) { quit("读不了 " + file + "：" + error.message); }
  const pairs = FAMILIES.flatMap((from) => FAMILIES.map((to) => from + "-" + to));
  const allowed = { 下游: Object.keys(CLIENTS), 上游: [...Object.keys(ROWS), ...pairs], 内容: Object.keys(COLUMNS) };
  for (const key of Object.keys(plan)) if (!allowed[key] && !KEYS[key]) quit("文件里不认识“" + key + "”，可选：" + [...Object.keys(allowed), ...Object.keys(KEYS)].join("、"));
  const picked = Object.entries(allowed).map(([key, options]) => {
    const values = [plan[key] ?? []].flat();
    if (!values.length) quit("文件里缺“" + key + "”，可选：" + options.join("、"));
    for (const value of values) if (!options.includes(value)) quit("“" + key + "”里没有 " + value + "，可选：" + options.join("、"));
    return values;
  });
  const [downs, ups, columns] = picked, fits = (up, column) => (column === "切换") === pairs.includes(up);
  for (const up of ups) if (!columns.some((column) => fits(up, column))) quit("上游 " + up + " 配不上所选的内容：" + (pairs.includes(up) ? "要选“切换”" : "“切换”要配 Claude-GPT 这样的上游"));
  for (const column of columns) if (!ups.some((up) => fits(up, column))) quit("内容“" + column + "”配不上所选的上游：" + (column === "切换" ? "要写 Claude-GPT 这样的上游" : "要写 C1、G3 这样的行编号"));
  for (const [key, option] of Object.entries(KEYS)) if (plan[key] !== undefined) given[option] ??= option === "control" ? plan[key] : String(plan[key]);
  return downs.flatMap((down) => ups.flatMap((up) => columns.filter((column) => fits(up, column)).map((column) => down + "-" + up + (column === "切换" ? "" : "-" + column))));
}
const names = name.endsWith(".json") ? expand(name) : [name];
const number = (key, fallback) => {
  const value = given[key] === undefined ? fallback : Number(given[key]);
  return value === undefined || (Number.isInteger(value) && value > 0) ? value : quit("--" + key + " 要写正整数");
};
const items = given.items?.split(",").map(Number);
const cells = names.map((id) => {
  const cell = parseCell(id) ?? quit("没有这一格：" + id + "。用 --list 看全部格子");
  for (const side of ["from", "to"]) {
    if (!given[side]) continue;
    if (!ROWS[given[side]]) quit("没有 " + given[side] + " 这一行，可选：" + Object.keys(ROWS).join("、"));
    if (side === "from" && cell.column !== "切换") quit("--from 只用于切换表");
    if (cell.column === "切换" && ROWS[given[side]].family !== ROWS[cell[side]].family) quit(given[side] + " 是 " + ROWS[given[side]].family + "，和 " + id + " 对不上");
    cell[side] = given[side];
  }
  const wrong = items?.filter((i) => !cell.items.includes(i)) ?? [];
  if (wrong.length) quit(id + " 没有检查项 " + wrong.join("、") + "，可选：" + cell.items.join("、"));
  return { ...cell, items: items ?? cell.items };
});
if (given.mode && !["direct", "convert"].includes(given.mode)) quit("--mode 只能是 direct 或 convert");
if (!given.gateway) quit("缺网关程序，用 --gateway 或文件里的“网关”指定路径、PR 号或运行号");
if (given.client && new Set(cells.map((cell) => CLIENTS[cell.down].client)).size > 1) quit("指定客户端路径时，一次只能跑同一种客户端");

const top = join(root, "tmp", "checklist"), dir = join(top, "run-" + process.pid);
mkdirSync(dir, { recursive: true });
const gone = { recursive: true, force: true, maxRetries: 20, retryDelay: 200 };
// 上次被强行结束的运行来不及清理，里面有凭据。目录名里的进程不在了就删。
for (const old of readdirSync(top)) {
  const pid = old.match(/^run-(\d+)$/)?.[1];
  if (!pid || alive(Number(pid))) continue;
  try { rmSync(join(top, old), gone); console.log("清掉上次没删的 " + old); } catch (error) { console.error("旧目录 " + old + " 删不掉，里面有凭据，可能还有它启动的进程在用：" + error.message); }
}
// 一格跑完就删。要保留现场时只留工作目录和请求记录。
const clean = (path) => {
  if (!given.keep) return rmSync(path, gone);
  const data = join(path, "data");
  for (const file of existsSync(data) ? readdirSync(data) : []) if (!/^telemetry\.db/.test(file)) rmSync(join(data, file), gone);
  for (const file of existsSync(path) ? readdirSync(path) : []) if (file.startsWith("home-")) rmSync(join(path, file), gone);
};
// 正常结束、报错、Ctrl+C 都走这里。
process.on("exit", () => {
  stopAll();
  if (!given.keep) return rmSync(dir, gone);
  rmSync(join(dir, "app"), gone);
  readdirSync(dir).forEach((path) => clean(join(dir, path)));
  const kept = join(top, "keep-" + process.pid); // 改名，免得下次启动当成没清理的删掉。
  renameSync(dir, kept);
  console.log("现场留在 " + kept);
});
for (const signal of ["SIGINT", "SIGTERM", "SIGBREAK"]) process.on(signal, () => process.exit(130));

const config = given.config ?? join(process.env.LOCALAPPDATA ?? "", "elainahub");
const words = existsSync(join(config, "config.toml")) ? privateWords(readFileSync(join(config, "config.toml"), "utf8")) : [];
const mask = veil(words);
let exe = resolve(given.gateway);
if (/^\d+$/.test(given.gateway)) {
  try { await downloadBuild(given.gateway, join(dir, "app")); } catch (error) { quit("下载不到网关：" + error.message); }
  exe = join(dir, "app", "elainahub.exe");
} else if (!existsSync(exe)) quit("网关程序不存在：" + given.gateway);

const spec = { exe, config, client: given.client, mode: given.mode ?? "convert", model: given.model, channel: number("channel"), toModel: given["to-model"], toChannel: number("to-channel"),
  limit: number("limit", 60), timeout: number("timeout", 90) * 1000, control: given.control ?? true, log: (line) => console.log(line) };

if (given.check) {
  let bad = 0;
  const hub = await gateway({ exe, config, dir: join(dir, "check"), limit: 1, mode: spec.mode });
  for (const cell of cells) {
    try {
      const { version } = await findClient(cell.down, spec.client), { from, to } = pickChannels(hub, cell, spec);
      console.log(cell.id + "：可以跑。客户端 " + version + "；" + [from, to].filter(Boolean).map((side) => side.row + " 用 " + side.model + "，共 " + side.of + " 个渠道，选中的" + (side.live ? "在用" : "平时停用")).join("；"));
    } catch (error) { bad++; console.log(cell.id + "：跑不了。" + error.message); }
  }
  await hub.close();
  process.exit(bad ? 3 : 0);
}

const reports = [], out = resolve(given.out ?? join(top, (cells.length > 1 ? "汇总" : cells[0].id) + "-" + Date.now() + "-" + process.pid + ".json"));
mkdirSync(dirname(out), { recursive: true });
for (const [index, cell] of cells.entries()) {
  const place = join(dir, String(index));
  reports.push(await runCell(cell, spec, place, (hub) => veil(hub.secrets)));
  clean(place);
  writeFileSync(out, mask(JSON.stringify({ time: new Date().toISOString(), cells: reports }, null, 2)) + "\n"); // 每格写一次，中途停下也有结果。
}
const list = (report, result) => report.checks.filter((c) => c.result === result).map((c) => c.item.split("-")[1]).join("、") || "无";
console.log("\n格子 | " + RESULTS.join(" | ") + " | 请求 | 美元");
for (const report of reports) console.log([report.cell, ...RESULTS.map((result) => list(report, result)), report.sent, report.cost_usd.toFixed(4)].join(" | "));
console.log("结果在 " + out);
const has = (result) => reports.some((report) => report.checks.some((c) => c.result === result));
process.exit(has("框架出错") ? 4 : has("没过") ? 1 : has("没测到") ? 2 : 0);
