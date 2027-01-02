// 主动跑协议转换清单里的一格。只打真实上游，会花钱。用法见 --help。
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { downloadBuild, root } from "../../.github/scripts/build.mjs";
import { veil } from "../../.github/scripts/live.mjs";
import { allCells, CLIENTS, COLUMNS, parseCell, ROWS } from "./cells.mjs";
import { Failed, FLOWS, needsSearch } from "./flows.mjs";
import { CONFIG_FILES, gateway, NotTested } from "./gateway.mjs";
import { cleanEnv, locate, stopAll } from "./process.mjs";

const HELP = `用真实客户端和真实上游跑协议转换清单里的一格。只在手动运行时才跑。

  node tests/checklist/run.mjs <格子> --gateway <程序或 PR 号> [选项]
  node tests/checklist/run.mjs CC-G3-压缩 --items 1,3 --gateway 320
  node tests/checklist/run.mjs CX-GPT-Claude --items 7 --gateway tmp/app/elainahub.exe

选项：
  --gateway <路径或号>  网关程序的路径，或 PR 号、运行号（自动下载编好的便携版）
  --items <1,3>         只跑这几项，不写就跑整格
  --mode <走法>         convert 关掉渠道的其他格式，强制网关转换（默认）；direct 按渠道原样走
  --model <模型>        换掉这一行默认的便宜模型
  --from <行>           切换表：从哪一行切走，默认 Claude=C1、GPT=G3、Gemini=M1、DeepSeek=D1
  --to <行>             切换的目标行，或子代理-2 里子代理用的行
  --to-model <模型>     换掉 --to 那一行的默认模型
  --channel <第几个>    同一行有多个渠道时用第几个，默认 1，顺序见 --check
  --to-channel <第几个> --to 那一行用第几个渠道
  --config <目录>       从哪里复制网关配置，只读，默认是本机网关的数据目录
  --client <路径>       客户端程序或它的 .js 入口，默认从 PATH 里找
  --limit <条数>        这次运行最多发多少条请求，默认 40
  --timeout <秒>        每一轮对话最多等多久，默认 90
  --out <文件>          结果 JSON 写到哪里，默认 tmp/checklist/
  --keep                保留工作目录和请求记录供排查，含凭据的文件照样删
  --check               只检查客户端、渠道和凭据，不发请求
  --list                列出所有格子和检查项
  --help                显示这段说明

退出码：0 全部通过，1 有没过的，2 没有没过但有没测到的，3 参数、环境或脚本出错。
强行结束 node 进程时来不及清理，手动删 tmp/checklist/run-*。`;

const { values: opt, positionals: [name] } = parseArgs({ allowPositionals: true, options: {
  gateway: { type: "string" }, items: { type: "string" }, mode: { type: "string", default: "convert" }, model: { type: "string" }, from: { type: "string" }, to: { type: "string" }, "to-model": { type: "string" },
  channel: { type: "string", default: "1" }, "to-channel": { type: "string" }, config: { type: "string", default: join(process.env.LOCALAPPDATA ?? "", "elainahub") }, client: { type: "string" },
  limit: { type: "string", default: "40" }, timeout: { type: "string", default: "90" }, out: { type: "string" },
  keep: { type: "boolean" }, check: { type: "boolean" }, list: { type: "boolean" }, help: { type: "boolean" } } });

const quit = (message) => { console.error(message); process.exit(3); };
const count = (flag) => { const n = Number(opt[flag]); return Number.isInteger(n) && n > 0 ? n : quit("--" + flag + " 要写正整数"); };

if (opt.help || (!name && !opt.list)) { console.log(HELP); process.exit(opt.help ? 0 : 3); }
if (opt.list) {
  for (const [column, items] of Object.entries(COLUMNS)) console.log(items.map((text, i) => column + "-" + (i + 1) + "  " + text).join("\n"));
  console.log(allCells().join("\n"));
  process.exit(0);
}
const cell = parseCell(name) ?? quit("没有这一格：" + name + "。用 --list 看全部格子");
if (!["direct", "convert"].includes(opt.mode)) quit("--mode 只能是 direct 或 convert");
const items = opt.items ? opt.items.split(",").map(Number) : cell.items;
if (items.some((i) => !cell.items.includes(i))) quit(name + " 只有检查项 " + cell.items.join("、"));
if (cell.column !== "切换" && opt.from) quit("--from 只用于切换表");
const rows = { from: opt.from ?? cell.from, to: opt.to ?? cell.to };
for (const id of Object.values(rows)) if (!ROWS[id]) quit("没有这一行：" + id);
const down = CLIENTS[cell.down], limit = count("limit"), timeout = count("timeout") * 1000, channel = count("channel");
const client = (await import("./clients/" + down.client + ".mjs")).default;

const top = join(root, "tmp", "checklist"), dir = join(top, "run-" + process.pid), work = join(dir, "work");
mkdirSync(work, { recursive: true });
// 正常结束、报错、Ctrl+C 都走这里。
process.on("exit", () => {
  stopAll();
  const gone = { recursive: true, force: true, maxRetries: 20, retryDelay: 200 };
  if (!opt.keep) return rmSync(dir, gone);
  const data = join(dir, "data");
  for (const file of existsSync(data) ? readdirSync(data) : []) if (!/^telemetry\.db/.test(file)) rmSync(join(data, file), gone);
  for (const file of existsSync(dir) ? readdirSync(dir) : []) if (/^(home-|app$)/.test(file)) rmSync(join(dir, file), gone);
  console.log("现场留在 " + dir);
});
for (const signal of ["SIGINT", "SIGTERM", "SIGBREAK"]) process.on(signal, () => process.exit(130));

try {
  const lacks = [], command = locate(client.command, opt.client);
  let version;
  if (!command) lacks.push("没找到客户端 " + client.command + "，装好它或用 --client 指定路径");
  else version = execFileSync(command[0], [...command.slice(1), "--version"], { encoding: "utf8", env: cleanEnv(dir), windowsHide: true, timeout: 30_000, stdio: ["ignore", "pipe", "pipe"] }).trim().split("\n").at(-1);
  lacks.push(...CONFIG_FILES.filter((file) => !existsSync(join(opt.config, file))).map((file) => "网关配置目录里没有 " + file));
  if (!opt.gateway) lacks.push("没有用 --gateway 指定网关程序");
  else if (!/^\d+$/.test(opt.gateway) && !existsSync(opt.gateway)) lacks.push("网关程序不存在");
  // 切换和子代理-2 才需要第二行。
  const sides = cell.column === "切换" || (cell.column === "子代理" && items.includes(2)) ? ["from", "to"] : ["from"];
  for (const side of sides) if (ROWS[rows[side]].blocked) lacks.push(rows[side] + "（" + ROWS[rows[side]].label + "）不能用副本测：" + ROWS[rows[side]].blocked);
  if (lacks.length) quit("跑不了：\n  " + lacks.join("\n  "));

  let exe = resolve(opt.gateway);
  if (/^\d+$/.test(opt.gateway)) { await downloadBuild(opt.gateway, join(dir, "app")); exe = join(dir, "app", "elainahub.exe"); }
  const hub = await gateway({ exe, config: opt.config, dir, limit, mode: opt.mode });
  const mask = veil(hub.secrets);

  const run = { hub, client, command, format: down.format, dir, work, timeout, records: [], log: (text) => console.log(text) };
  for (const side of sides) {
    const row = ROWS[rows[side]], model = opt[side === "from" ? "model" : "to-model"] ?? row.model, found = hub.candidates(row, model);
    const same = side === "to" && rows.to === rows.from, index = side === "from" ? channel : opt["to-channel"] ? count("to-channel") : same ? channel + 1 : 1;
    console.log(rows[side] + "（" + row.family + "，" + row.label + "）模型 " + model + "：找到 " + found.length + " 个渠道" + found.map((c, i) => "，第 " + (i + 1) + " 个" + (c.live ? "在用" : "已停用")).join(""));
    if (found[index - 1]) run[side] = { ...found[index - 1], model, row: rows[side] };
    else lacks.push(rows[side] + " 没有第 " + index + " 个提供 " + model + " 的渠道");
  }
  if (lacks.length) quit("跑不了：\n  " + lacks.join("\n  "));
  console.log("网关 " + hub.version + "，客户端 " + version + "，走法 " + opt.mode);
  if (opt.check) { console.log("环境齐全，没有发请求"); process.exit(0); }

  run.models = sides.map((side) => run[side].model);
  const checks = [];
  for (const item of items) {
    const from = run.records.length;
    console.log(cell.column + "-" + item + " " + COLUMNS[cell.column][item - 1]);
    let result = "通过", basis;
    try {
      if (hub.tripped) throw new NotTested(hub.tripped);
      if (needsSearch(cell.column, item) && client.cannot.search) throw new NotTested(client.cannot.search);
      await hub.use([run.from]);
      basis = await FLOWS[cell.column][item - 1](run);
    } catch (error) {
      if (!(error instanceof Failed || error instanceof NotTested)) throw error;
      result = error instanceof Failed ? "没过" : "没测到";
      basis = error.message;
    } finally { await run.chat?.close(); run.chat = undefined; }
    checks.push({ item: cell.column + "-" + item, result, basis, requests: run.records.slice(from).map((r) => ({ id: String(r.id), path: r.protocol + " -> " + r.upstream_protocol, model: r.model, status: r.status, result: r.result, usage: r.usage, cost_usd: r.cost_usd, ...(r.search && { search: r.search }) })) });
    console.log("  " + result + "：" + basis);
  }
  const report = { cell: cell.id, time: new Date().toISOString(), client: version, gateway: hub.version, mode: opt.mode, rows: sides.map((side) => ({ row: rows[side], model: run[side].model })), sent: hub.sent.length, cost_usd: run.records.reduce((sum, r) => sum + (r.cost_usd ?? 0), 0), checks };
  const out = resolve(opt.out ?? join(top, cell.id + "-" + Date.now() + ".json"));
  mkdirSync(dirname(out), { recursive: true });
  writeFileSync(out, mask(JSON.stringify(report, null, 2)) + "\n");
  console.log("请求 " + hub.sent.length + " 条，约 " + report.cost_usd.toFixed(4) + " 美元，结果在 " + out);
  process.exit(checks.some((c) => c.result === "没过") ? 1 : checks.some((c) => c.result === "没测到") ? 2 : 0);
} catch (error) {
  quit("脚本出错：" + (error.stack ?? error));
}
