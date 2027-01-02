// 命令行入口：读设置、挑格子、清理现场、写结果。用法见 --help。
import { existsSync, mkdirSync, openSync, readdirSync, readFileSync, renameSync, rmSync, writeSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { downloadBuild, root } from "../../.github/scripts/build.mjs";
import { veil } from "../../.github/scripts/live.mjs";
import { findClient, pickChannels, RESULTS, runCell } from "./cell.mjs";
import { CLIENTS, COLUMNS, FAMILIES, parseCell, ROWS } from "./cells.mjs";
import { CONFIG_FILES, gateway, privateWords } from "./gateway.mjs";
import { alive, stopAll } from "./process.mjs";

const INT = /^[1-9]\d*$/, ROW = new RegExp("^(" + Object.keys(ROWS).join("|") + ")$");
// 每个设置只写在这里。选项名: [文件里的键, 说明, 取值格式（没有的是开关）, 默认值]
const SETTINGS = {
  gateway: ["网关", "网关程序的路径，或 PR 号、运行号（自动下载编好的便携版），必填", /./],
  items: ["检查项", "只跑这几项，例如 1,3，不写就跑整格", /^[\d, ]+$/],
  mode: ["走法", "convert 强制网关转换格式，direct 按渠道原样走", /^(convert|direct)$/, "convert"],
  model: ["模型", "换掉这一行默认的便宜模型", /./],
  channel: ["渠道", "用这一行的第几个渠道，不写用第一个，数量见 --check", INT],
  from: ["从", "切换表从哪一行切走，不写时 Claude=C1、GPT=G3、Gemini=M1、DeepSeek=D1", ROW],
  to: ["到", "切换的目标行，或子代理-2 里子代理用的行", ROW],
  "to-model": ["到模型", "换掉目标行的默认模型", /./],
  "to-channel": ["到渠道", "目标行用第几个渠道", INT],
  client: ["客户端", "客户端程序或它的 .js 入口，不写就从 PATH 里找；DSH 指 @deepseek-ai/dsh/lib/bin.js", /./],
  config: ["网关配置", "从哪个目录复制网关配置，只读，不写就用本机网关的数据目录", /./],
  limit: ["上限", "每一项最多发多少条请求，重跑和对照各自另算", INT, "60"],
  timeout: ["超时", "每一轮对话最多等多少秒", INT, "90"],
  control: ["对照", "没过时不用另一个上游对照，文件里写 false", , true],
  out: ["结果", "结果 JSON 写到哪个文件，不写就放 tmp/checklist/", /./],
  keep: [, "保留工作目录和请求记录供排查，含凭据的文件照样删"],
  check: [, "只检查客户端、渠道和凭据，不发请求"],
  list: [, "列出所有格子和检查项"],
  help: [, "显示这段说明"],
};
const entries = Object.entries(SETTINGS);
const HELP = `用真实客户端和真实上游跑协议转换清单里的格子，会花钱。

  node tests/checklist/run.mjs <文件.json>     在文件里挑下游、上游、内容，示例见 tests/checklist/example.json
  node tests/checklist/run.mjs <格子> [选项]   例如 CC-G3-压缩 --items 1,3，或 CX-GPT-Claude --items 7

选项（括号里是文件里的写法，命令行的优先）：
${entries.map(([key, [name, what, rule, value]]) =>
    "  --" + (value === true ? "no-" : "") + key + (name ? "（" + name + "）" : "") + "  " + what + (rule && value ? "，默认 " + value : "")).join("\n")}

结果：通过；没过，有证据且对照通过；没测到，没触发到或分不清；框架出错，与检查项无关。
退出码：0 全部通过，1 有没过的，2 有没测到的，3 参数或文件写错，4 有框架出错。同时有几种时取 4、1、2 里靠前的。
可以同时开几个，互不影响。强行结束 node 进程时来不及清理，下次启动会删掉它留下的目录。`;

const quit = (message) => { console.error(message); process.exit(3); };
const need = async (what, work) => { try { return await work(); } catch (error) { quit(what + "：" + error.message); } };
const options = Object.fromEntries(entries.map(([key, [, , rule]]) => [key, { type: rule ? "string" : "boolean" }]));
const { values: given, positionals: [name] } = await need("参数写错了，用法见 --help", () => parseArgs({ allowPositionals: true, allowNegative: true, options }));
if (given.help || (!name && !given.list)) { console.log(HELP); process.exit(given.help ? 0 : 3); }

// 三个维度按组合展开。切换只和“Claude-GPT”这样的上游配，其余内容只和行编号配。
const PAIRS = FAMILIES.flatMap((from) => FAMILIES.map((to) => from + "-" + to));
const PARTS = { 下游: Object.keys(CLIENTS), 上游: [...Object.keys(ROWS), ...PAIRS], 内容: Object.keys(COLUMNS) };
const fits = (up, column) => (column === "切换") === PAIRS.includes(up);
const combine = ([downs, ups, columns]) => downs.flatMap((down) => ups.flatMap((up) =>
  columns.filter((column) => fits(up, column)).map((column) => (down + "-" + up + "-" + column).replace("-切换", ""))));
if (given.list) {
  for (const [column, items] of Object.entries(COLUMNS)) items.forEach((line, i) => console.log(column + "-" + (i + 1) + "  " + line));
  console.log(combine(Object.values(PARTS)).join("\n"));
  process.exit(0);
}

const set = Object.fromEntries(entries.map(([key, [, , , value]]) => [key, value]));
let names = [name]; // 命令行直接写格子，只有一格。
if (name.endsWith(".json")) {
  const { 下游, 上游, 内容, ...rest } = await need("读不了 " + name, () => JSON.parse(readFileSync(name, "utf8")));
  const picked = Object.entries({ 下游, 上游, 内容 }).map(([key, value = []]) => {
    const values = [value].flat(), ok = values.length && values.every((one) => PARTS[key].includes(one));
    return ok ? values : quit("文件里的“" + key + "”没写或写错了：" + values.join("、") + "，可选：" + PARTS[key].join("、"));
  });
  const [, ups, columns] = picked;
  const lone = ups.find((up) => !columns.some((column) => fits(up, column))) ?? columns.find((column) => !ups.some((up) => fits(up, column)));
  if (lone) quit("“" + lone + "”和文件里选的其他项配不上：“切换”要配 Claude-GPT 这样的上游，其余内容要配 C1、G3 这样的行编号");
  names = combine(picked);
  for (const [key, value] of Object.entries(rest)) {
    const [option, [, , rule]] = entries.find(([, [name]]) => name === key) ?? quit("文件里不认识“" + key + "”，能写的见 --help");
    set[option] = rule ? String(value) : value;
  }
}
Object.assign(set, given);
for (const [key, [, what, rule]] of entries) {
  if (set[key] === undefined) continue;
  if (rule ? !rule.test(set[key]) : typeof set[key] !== "boolean") quit("--" + key + " 写错了：" + set[key] + "。它的用法：" + what);
  if (rule === INT) set[key] = Number(set[key]);
}
if (!set.gateway) quit("缺网关程序，用 --gateway 或文件里的“网关”指定路径、PR 号或运行号");
const items = set.items?.split(",").map(Number);
const cells = names.map((id) => {
  const cell = parseCell(id) ?? quit("没有这一格：" + id + "。用 --list 看全部格子");
  for (const side of ["from", "to"]) {
    const row = set[side];
    if (!row) continue;
    if (cell.column === "切换" ? ROWS[row].family !== ROWS[cell[side]].family : side === "from")
      quit("--" + side + " " + row + " 和 " + id + " 对不上：--from 只用于切换表，切换表里要选同一类模型的行");
    cell[side] = row;
  }
  const wrong = items?.filter((i) => !cell.items.includes(i)) ?? [];
  if (wrong.length) quit(id + " 没有检查项 " + wrong.join("、") + "，可选：" + cell.items.join("、"));
  return { ...cell, items: items ?? cell.items };
});
if (set.client && new Set(cells.map((cell) => CLIENTS[cell.down].client)).size > 1) quit("指定客户端路径时，一次只能跑同一种客户端");

const top = join(root, "tmp", "checklist"), dir = join(top, "run-" + process.pid);
mkdirSync(dir, { recursive: true });
const remove = (path) => rmSync(path, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 });
const files = (path) => existsSync(path) ? readdirSync(path) : [];
// 上次被强行结束的运行来不及清理，里面有凭据。目录名里的进程不在了就删。
for (const old of files(top)) {
  const pid = old.match(/^run-(\d+)$/)?.[1];
  if (!pid || alive(Number(pid))) continue;
  try { remove(join(top, old)); console.log("清掉上次没删的 " + old); } catch (error) {
    console.error("旧目录 " + old + " 删不掉，里面有凭据，可能还有它启动的进程在用：" + error.message);
  }
}
// 一格跑完就删，里面有凭据。要保留现场时只留工作目录和请求记录。
const clean = (path) => {
  if (!set.keep) return remove(path);
  for (const file of [...files(path), ...files(join(path, "data")).map((one) => "data/" + one)])
    if (/^home-|^data\/(?!telemetry\.db)/.test(file)) remove(join(path, file));
};
// 正常结束、报错、Ctrl+C 都走这里。
process.on("exit", () => {
  stopAll();
  if (!set.keep) return remove(dir);
  remove(join(dir, "app"));
  files(dir).forEach((path) => clean(join(dir, path)));
  const kept = join(top, "keep-" + process.pid); // 改名，免得下次启动当成没清理的删掉。
  renameSync(dir, kept);
  console.log("现场留在 " + kept);
});
for (const signal of ["SIGINT", "SIGTERM", "SIGBREAK"]) process.on(signal, () => process.exit(130));

set.config ??= join(process.env.LOCALAPPDATA ?? "", "elainahub");
const [toml] = await need("读不了网关配置", () => CONFIG_FILES.map((file) => readFileSync(join(set.config, file), "utf8")));
const mask = veil(privateWords(toml));
let exe = resolve(set.gateway);
if (/^\d+$/.test(set.gateway)) {
  await need("下载不到网关", () => downloadBuild(set.gateway, join(dir, "app")));
  exe = join(dir, "app", "elainahub.exe");
} else if (!existsSync(exe)) quit("网关程序不存在：" + set.gateway);
const spec = { ...set, exe };

if (set.check) {
  let bad = 0;
  const hub = await gateway({ ...spec, dir: join(dir, "check") });
  for (const cell of cells) {
    try {
      const { version } = await findClient(cell.down, set.client), sides = Object.values(pickChannels(hub, cell, spec));
      console.log(cell.id + "：可以跑。客户端 " + version + "；" + sides.map((side) =>
        side.row + " 用 " + side.model + "，共 " + side.of + " 个渠道，选中的" + (side.live ? "在用" : "平时停用")).join("；"));
    } catch (error) { bad++; console.log(cell.id + "：跑不了。" + error.message); }
  }
  await hub.close();
  process.exit(bad ? 3 : 0);
}

const file = (cells.length > 1 ? "汇总" : cells[0].id) + "-" + Date.now() + "-" + process.pid + ".json";
const out = resolve(set.out ?? join(top, file)), table = [], seen = new Set();
mkdirSync(dirname(out), { recursive: true });
// 每格只补写自己那段和结尾，文件随时是完整的 JSON，中途停下也有结果。
const fd = openSync(out, "w");
let at = writeSync(fd, '{\n  "time": "' + new Date().toISOString() + '",\n  "cells": [\n');
for (const [index, cell] of cells.entries()) {
  const place = join(dir, String(index)), report = await runCell(cell, spec, place);
  clean(place);
  const text = (index ? ",\n" : "") + mask(JSON.stringify(report, null, 2)).replace(/^/gm, "    ");
  writeSync(fd, text + "\n  ]\n}\n", at);
  at += Buffer.byteLength(text);
  const list = (result) => report.checks.filter((c) => c.result === result).map((c) => c.item.split("-")[1]).join("、") || "无";
  report.checks.forEach((c) => seen.add(c.result));
  table.push([cell.id, ...RESULTS.map(list), report.sent, report.cost_usd.toFixed(4)].join(" | "));
}
console.log("\n格子 | " + RESULTS.join(" | ") + " | 请求 | 美元\n" + table.join("\n") + "\n结果在 " + out);
process.exit(seen.has("框架出错") ? 4 : seen.has("没过") ? 1 : seen.has("没测到") ? 2 : 0);
