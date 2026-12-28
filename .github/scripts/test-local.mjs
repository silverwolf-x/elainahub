// 下载 CI 编好的测试程序，在本机一个个跑；打包好的界面放到 exe 旁的 ui/。用法：node .github/scripts/test-local.mjs <PR 号或运行号> [--keep]
// 不启动 elainahub.exe，测试用到的用户目录和临时目录都指进下载目录里。
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const [arg, flag] = process.argv.slice(2);
if (!/^\d+$/.test(arg ?? "") || (flag && flag !== "--keep")) {
  console.error("用法：node .github/scripts/test-local.mjs <PR 号或运行号> [--keep]");
  process.exit(2);
}

// 只读 stdout。命令失败时抛出的错误里带着它的 stderr。
const out = (cmd, ...args) =>
  execFileSync(cmd, args, { cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 1 << 26, timeout: 180_000, windowsHide: true });

let id = arg;
let sha;
if (arg.length < 8) {
  sha = JSON.parse(out("gh", "pr", "view", arg, "--json", "headRefOid")).headRefOid;
  const runs = JSON.parse(out("gh", "run", "list", "--workflow", "ci.yml", "--commit", sha, "--event", "pull_request", "--json", "databaseId,conclusion"));
  const run = runs.find((r) => r.conclusion === "success");
  if (!run) throw new Error(`PR ${arg} 的最新提交 ${sha} 没有编译成功的运行`);
  id = String(run.databaseId);
} else {
  sha = JSON.parse(out("gh", "run", "view", id, "--json", "headSha")).headSha;
}

// 只改界面的运行没有 build，只改网关的运行没有 ui。
const artifacts = out("gh", "api", `repos/{owner}/{repo}/actions/runs/${id}/artifacts`, "--jq", ".artifacts[].name").split("\n");
const [hasBuild, hasUi] = ["build", "ui"].map((name) => artifacts.includes(name));
if (!hasBuild && !hasUi) throw new Error(`运行 ${id} 没有 build 也没有 ui 产物（可能过期了）`);
if (!hasBuild) console.log(`运行 ${id} 没有编 Rust：没有 elainahub.exe，测试一个都不跑，只下载界面`);
if (!hasUi) console.log(`运行 ${id} 没有打包界面：exe 旁没有 ui/，/new/ 会提示界面文件缺失`);

// 源码里全部测试的函数名。
if (spawnSync("git", ["cat-file", "-e", `${sha}^{commit}`], { cwd: root, windowsHide: true }).status !== 0) out("git", "fetch", "-q", "origin", sha);
const expected = [];
for (const path of !hasBuild ? [] : out("git", "ls-tree", "-r", "--name-only", sha).split("\n").filter((f) => f.endsWith(".rs"))) {
  let found = false;
  for (const line of out("git", "show", `${sha}:${path}`).split("\n")) {
    if (/^\s*#\[(tokio::)?test[\](]/.test(line)) found = true;
    const name = found && line.match(/\bfn (\w+)/);
    if (name) {
      expected.push(name[1]);
      found = false;
    }
  }
}
if (hasBuild && expected.length === 0) throw new Error("源码里没有找到测试");

const dir = join(root, "tmp", `local-${id}`);
const ran = [];
let failed = 0;
rmSync(dir, { recursive: true, force: true });
try {
  mkdirSync(join(dir, "home"), { recursive: true });
  if (hasBuild) out("gh", "run", "download", id, "-n", "build", "-D", dir);
  if (hasUi) {
    out("gh", "run", "download", id, "-n", "ui", "-D", dir);
    readFileSync(join(dir, "ui", "index.html"));
  }
  const home = join(dir, "home");
  const env = { ...process.env, TEMP: home, TMP: home, USERPROFILE: home, APPDATA: home, LOCALAPPDATA: home };
  const run = (exe, args, cwd) => spawnSync(exe, args, { cwd, env, encoding: "utf8", timeout: 120_000, windowsHide: true, maxBuffer: 1 << 26 });
  const programs = hasBuild ? JSON.parse(readFileSync(join(dir, "tests.json"), "utf8")) : [];
  for (const { file, dir: pkg } of programs) {
    const exe = join(dir, file);
    const cwd = join(root, pkg);
    const list = run(exe, ["--list"], cwd);
    const names = [...(list.stdout ?? "").matchAll(/^(.+): test\r?$/gm)].map((m) => m[1]);
    if (list.status !== 0 || names.length === 0) {
      failed++;
      console.log(`失败 ${file} 没有列出测试：${list.error?.message ?? list.stderr}`);
      continue;
    }
    for (const name of names) {
      const start = Date.now();
      const result = run(exe, ["--exact", name], cwd);
      const ok = result.status === 0 && /^test result: ok\. 1 passed/m.test(result.stdout);
      ran.push(name.split("::").pop());
      console.log(`${ok ? "通过" : "失败"} ${name}，${((Date.now() - start) / 1000).toFixed(1)} 秒`);
      if (!ok) {
        failed++;
        console.log(result.error?.message ?? `退出码 ${result.status}`, `\n${result.stdout}${result.stderr}`);
      }
    }
  }
} finally {
  if (flag === "--keep") console.log(`保留 ${dir}`);
  else rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}

// 按个数对，同名的测试少跑一个也看得出来。
const left = [...ran];
const missing = expected.filter((name) => {
  const at = left.indexOf(name);
  if (at < 0) return true;
  left.splice(at, 1);
  return false;
});
if (missing.length || left.length) console.log(`和源码对不上。没跑：${missing.join(" ") || "无"}；源码里没有：${left.join(" ") || "无"}`);
console.log(`运行 ${id}：跑了 ${ran.length} 个测试，源码里有 ${expected.length} 个，失败 ${failed} 个`);
if (failed || missing.length || left.length) process.exitCode = 1;
