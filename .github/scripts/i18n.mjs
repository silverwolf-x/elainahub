// 多语言检查，不过就退出码 1：缺翻译、Rust 用到的键没有中文、ui/ 里写死的中文。要求 nsh 在 PATH 里。
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../..", import.meta.url));
const ui = join(root, "ui");
const bad = [];
const files = (dir, pattern) => !existsSync(dir) ? [] : readdirSync(dir, { recursive: true })
  .filter((name) => pattern.test(name) && !/(^|[\\/])(\.nsh|target|node_modules)([\\/]|$)/.test(name))
  .map((name) => join(dir, name));

// plugin.* 的中英文在 plugin.toml 里，运行时才登记，这里放过。
const run = spawnSync("nsh", ["check", "--format", "json"], { cwd: ui, encoding: "utf8" });
if (run.error) throw run.error;
let report;
try {
  report = JSON.parse(run.stdout);
} catch (error) {
  throw new Error(`nsh check 没有给出 JSON：${run.stdout}${run.stderr}`, { cause: error });
}
for (const one of report.diagnostics) {
  const text = JSON.stringify(one);
  if ((one.severity === "error" || text.includes("nsh-locale")) && !/\bplugin\./.test(one.message)) bad.push(text);
}

const known = new Set();
const gateway = join(ui, "locales", "gateway.zh.toml");
if (existsSync(gateway)) {
  let section = "";
  for (const line of readFileSync(gateway, "utf8").split("\n")) {
    const head = /^\[([^\]]+)\]/.exec(line);
    if (head) section = head[1] + ".";
    const key = /^\s*"?([\w.-]+)"?\s*=/.exec(line);
    if (key) known.add(section + key[1]);
  }
}
for (const file of ["src", "sdk/src", "plugins"].flatMap((dir) => files(join(root, dir), /\.rs$/))) {
  for (const [, key] of readFileSync(file, "utf8").matchAll(/(?:Said::new\(|phrase\([^",()]+,\s*)"([^"]+)"/g)) {
    if (!known.has(key)) bad.push(`${file}: gateway.zh.toml 里没有 ${key}`);
  }
}

for (const file of files(ui, /\.tsx?$/)) {
  // 注释换成同样多的空行，行号不变。
  const code = readFileSync(file, "utf8").replace(/\/\*[\s\S]*?\*\//g, (block) => block.replace(/[^\n]/g, "")).replace(/(^|\s)\/\/.*$/gm, "$1");
  code.split("\n").forEach((line, at) => { if (/\p{Script=Han}/u.test(line)) bad.push(`${file}:${at + 1}: 写死的中文 ${line.trim().slice(0, 80)}`); });
}

if (bad.length) {
  console.error(bad.join("\n"));
  process.exit(1);
}
console.log("i18n 检查通过");
