// 校验同一次运行的完整 build 后，在本机逐个执行测试。用法：node .github/scripts/test-local.mjs <PR 号或运行号> [测试名…] [--keep]
// 不给测试名就跑全部。名字按函数名整个匹配，源码里没有就报错退出。
// 不启动 elainahub.exe，测试用到的用户目录和临时目录都指进下载目录里。
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { verifyBundle } from "./artifacts.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const [arg, ...rest] = process.argv.slice(2);
const keep = rest.includes("--keep");
const short = (name) => name.split("::").pop();
const wanted = rest.filter((value) => value !== "--keep").map(short);
if (!/^\d+$/.test(arg ?? "") || !wanted.every((name) => /^\w+$/.test(name))) {
  console.error("用法：node .github/scripts/test-local.mjs <PR 号或运行号> [测试名…] [--keep]");
  process.exit(2);
}

// 只读 stdout。命令失败时抛出的错误里带着它的 stderr。
const out = (cmd, ...args) =>
  execFileSync(cmd, args, { cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 1 << 26, timeout: 180_000, windowsHide: true });

let id = arg;
if (arg.length < 8) {
  const { headRefOid: sha } = JSON.parse(out("gh", "pr", "view", arg, "--json", "headRefOid"));
  const runs = JSON.parse(out("gh", "run", "list", "--workflow", "ci.yml", "--commit", sha, "--event", "pull_request", "--json", "databaseId,conclusion"));
  const run = runs.find((r) => r.conclusion === "success");
  if (!run) throw new Error(`PR ${arg} 的最新提交 ${sha} 没有编译成功的运行`);
  id = String(run.databaseId);
}

const endpoint = `repos/{owner}/{repo}/actions/runs/${id}`;
const workflow = JSON.parse(out("gh", "api", endpoint));
if (workflow.path !== ".github/workflows/ci.yml" || workflow.conclusion !== "success" ||
    workflow.head_repository?.full_name !== workflow.repository.full_name) {
  throw new Error(`运行 ${id} 不是同仓成功的 ci 运行`);
}
const { artifacts } = JSON.parse(out("gh", "api", endpoint + "/artifacts?name=build"));
const build = artifacts.find(({ name }) => name === "build");
if (!build || build.expired || !(Date.parse(build.expires_at) > Date.now())) {
  throw new Error(`运行 ${id} 的 build 产物缺失或已过期`);
}

function sourceTests(sha) {
  const probe = spawnSync("git", ["cat-file", "-e", `${sha}^{commit}`], { cwd: root, windowsHide: true });
  if (probe.error) throw probe.error;
  if (probe.status !== 0) out("git", "fetch", "-q", "origin", sha);
  const lines = out("git", "grep", "-n", "-z", "-E", "-e", "#\\[(tokio::)?test", "-e", "fn[[:space:]]+[[:alnum:]_]+", sha, "--", "*.rs");
  const expected = [];
  let previous = "";
  let found = false;
  for (const entry of lines.split("\n")) {
    const [path, , line] = entry.split("\0");
    if (path !== previous) found = false;
    previous = path;
    if (/^\s*#\[(tokio::)?test[\](]/.test(line)) found = true;
    const name = found && line.match(/\bfn (\w+)/);
    if (name) {
      expected.push(name[1]);
      found = false;
    }
  }
  if (!expected.length) throw new Error(`检出的 ${sha} 源码里没有找到测试`);
  return expected;
}

const scratch = join(root, "tmp");
mkdirSync(scratch, { recursive: true });
const dir = mkdtempSync(join(scratch, `local-${id}-`));
let expected;
const ran = [];
let failed = 0;
try {
  out("gh", "run", "download", id, "-n", "build", "-D", dir);
  const { manifest, tests } = await verifyBundle(dir);
  const sha = manifest.pr_head_sha ?? manifest.checkout_sha;
  if (manifest.run_id !== workflow.id || manifest.run_attempt !== workflow.run_attempt || sha !== workflow.head_sha) {
    throw new Error(`产物 ${build.id} 的运行或提交与清单不符`);
  }
  expected = sourceTests(manifest.checkout_sha);
  const unknown = wanted.filter((name) => !expected.includes(name));
  if (unknown.length) throw new Error(`没有这个测试：${unknown.join(" ")}。可选：${expected.join(" ")}`);
  const chosen = (name) => !wanted.length || wanted.includes(short(name));
  expected = expected.filter(chosen);
  const home = join(dir, "home");
  mkdirSync(home);
  const env = { ...process.env, TEMP: home, TMP: home, USERPROFILE: home, APPDATA: home, LOCALAPPDATA: home };
  const run = (exe, args, cwd) => spawnSync(exe, args, { cwd, env, encoding: "utf8", timeout: 120_000, windowsHide: true, maxBuffer: 1 << 26 });
  for (const { file, dir: pkg } of tests) {
    const exe = join(dir, file);
    const cwd = join(root, pkg);
    const list = run(exe, ["--list"], cwd);
    const names = [...(list.stdout ?? "").matchAll(/^(.+): test\r?$/gm)].map((m) => m[1]);
    if (list.status !== 0 || names.length === 0) {
      failed++;
      console.log(`失败 ${file} 没有列出测试：${list.error?.message ?? list.stderr}`);
      continue;
    }
    for (const name of names.filter(chosen)) {
      const start = Date.now();
      const result = run(exe, ["--exact", name], cwd);
      const ok = result.status === 0 && /^test result: ok\. 1 passed/m.test(result.stdout);
      ran.push(short(name));
      console.log(`${ok ? "通过" : "失败"} ${name}，${((Date.now() - start) / 1000).toFixed(1)} 秒`);
      if (!ok) {
        failed++;
        console.log(result.error?.message ?? `退出码 ${result.status}`, `\n${result.stdout}${result.stderr}`);
      }
    }
  }
} finally {
  if (keep) console.log(`保留 ${dir}`);
  else rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}

const counts = new Map();
for (const name of ran) counts.set(name, (counts.get(name) ?? 0) + 1);
const missing = [];
for (const name of expected) {
  const count = counts.get(name) ?? 0;
  if (count === 0) missing.push(name);
  else if (count === 1) counts.delete(name);
  else counts.set(name, count - 1);
}
const left = [...counts].flatMap(([name, count]) => Array(count).fill(name));
if (missing.length || left.length) console.log(`和源码对不上。没跑：${missing.join(" ") || "无"}；源码里没有：${left.join(" ") || "无"}`);
console.log(`运行 ${id}：跑了 ${ran.length} 个测试，${wanted.length ? "点名" : "源码里有"} ${expected.length} 个，失败 ${failed} 个`);
if (failed || missing.length || left.length) process.exitCode = 1;
