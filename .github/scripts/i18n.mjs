// 多语言检查，不过就退出码 1：缺翻译、Rust 用到的键没有中文、网关语言文件里没人用的键、ui/ 里写死的中文。要求 nsh 在 PATH 里。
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

// 打包不查类型和权限，全靠这里，所以错误一条不放。plugin.* 的中英文在 plugin.toml 里，运行时才登记，缺翻译的放过。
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
  if (one.severity === "error" || text.includes("nsh-locale") && !/\bplugin\./.test(one.message)) bad.push(text);
  else console.log(text);
}

const known = new Set();
const gateway = join(ui, "locales", "gateway.zh.toml");
let section = "";
for (const line of readFileSync(gateway, "utf8").split("\n")) {
  const head = /^\[([^\]]+)\]/.exec(line);
  if (head) section = head[1] + ".";
  const key = /^\s*"?([\w-]+)"?\s*=/.exec(line);
  if (key && section !== "language.") known.add(section + key[1]);
}
// Rust 里凡是以语言文件里的表名开头的字符串都是键，不管传给谁。带 {} 拼出来的只认前缀。
const tables = new Set([...known].map((key) => key.split(".")[0]));
const word = new RegExp(`"((?:${[...tables].join("|")})\\.[\\w.]*)("|\\{)`, "g");
const used = new Set();
const built = [];
for (const file of ["src", "crates", "sdk/src", "plugins"].flatMap((dir) => files(join(root, dir), /\.rs$/))) {
  for (const [, key, end] of readFileSync(file, "utf8").matchAll(word)) {
    // config.json 这类文件名、"config." 这类前缀判断不是键。
    if (end !== "{" && !known.has(key) && /\.(json|toml)?$/.test(key)) continue;
    if (end === "{") built.push(key);
    else {
      used.add(key);
      if (!known.has(key)) bad.push(`${file}: gateway.zh.toml 里没有 ${key}`);
    }
  }
}
for (const key of known) {
  if (!used.has(key) && !built.some((head) => key.startsWith(head))) bad.push(`gateway.zh.toml: 没人用 ${key}`);
}

// 插件的 said!：键在它自己清单的 [text] 里，中英文都有，参数名一致。
const holes = (text) => [...new Set([...text.matchAll(/%\{(\w+)\}/g)].map((found) => found[1]))].sort().join();
// 从左括号后面起，按顶层逗号切开一次调用的参数。时间 O(调用长度)。
const argsOf = (code, at) => {
  const parts = [""];
  const token = /"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)'|[\s\S]/y;
  token.lastIndex = at;
  for (let depth = 0, found; (found = token.exec(code)); ) {
    const [one] = found;
    if ("([{".includes(one)) depth += 1;
    else if (")]}".includes(one) && depth-- === 0) break;
    if (one === "," && depth === 0) parts.push("");
    else parts[parts.length - 1] += one;
  }
  return parts.map((part) => part.trim()).filter(Boolean);
};
for (const name of readdirSync(join(root, "plugins"))) {
  const dir = join(root, "plugins", name);
  if (!existsSync(join(dir, "plugin.toml"))) continue;
  const table = /^\[text\]\s*$([\s\S]*?)(?=^\[|(?![\s\S]))/m.exec(readFileSync(join(dir, "plugin.toml"), "utf8").replace(/\r/g, ""));
  const words = new Map([...(table?.[1] ?? "").matchAll(/^(\w+)\s*=\s*\{(.*)\}\s*$/gm)]
    .map(([, key, body]) => [key, Object.fromEntries([...body.matchAll(/\b(zh|en)\s*=\s*("(?:[^"\\]|\\.)*"|'[^']*')/g)].map(([, language, text]) => [language, text]))]));
  for (const file of files(join(dir, "src"), /\.rs$/)) {
    const code = readFileSync(file, "utf8").replace(/^\s*\/\/.*$/gm, "");
    const calls = [...code.matchAll(/\bsaid!\(/g)].map((found) => {
      const [key, ...rest] = argsOf(code, found.index + found[0].length);
      return [key.slice(1, -1), rest.map((one) => one.split("=")[0].trim())];
    });
    // cost 的 why 不经过宏，形状一样。
    for (const [, key, body] of code.matchAll(/\bwhy\(\s*"(\w+)",\s*json!\(\{([^}]*)\}/g)) calls.push([key, [...body.matchAll(/"(\w+)"\s*:/g)].map((found) => found[1])]);
    for (const [key, args] of calls) {
      for (const language of ["zh", "en"]) {
        const text = words.get(key)?.[language];
        if (text === undefined) bad.push(`${file}: [text] 里 ${key} 没有 ${language}`);
        else if (holes(text) !== [...args].sort().join()) bad.push(`${file}: ${key} 的 ${language} 参数是 {${holes(text)}}，代码给的是 {${[...args].sort().join()}}`);
      }
    }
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
