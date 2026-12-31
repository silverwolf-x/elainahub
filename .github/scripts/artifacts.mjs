import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { createReadStream, cpSync, mkdirSync, readFileSync, readdirSync, renameSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { pathToFileURL } from "node:url";
import { readUiEntry } from "./ui-entry.mjs";

const schema = 1;
const bundleName = "manifest.json";
const lifetime = 7 * 24 * 60 * 60 * 1000;
const components = ["rust", "ui"];
const packageFiles = ["LICENSE", "README.md", "THIRD_PARTY_NOTICES.md"];
const sharedFiles = [bundleName, "portable.txt", ...packageFiles];
const required = ["elainahub.exe", "sample.dll", "tests.json", "Cargo.lock", "portable.txt",
  ...packageFiles, "ui/digest.txt", "ui/nsh-version.txt", "ui/nsh-components.txt", "tray/elainahub-tray.exe"];
const hex = /^[a-f0-9]{64}$/;
const commit = /^[a-f0-9]{40}$/;
const workflow = ".github/workflows/ci.yml";

export const sha256 = (text) => createHash("sha256").update(text).digest("hex");

export async function fileHashes(dir, include = () => true) {
  const files = Object.create(null);
  async function walk(parent, prefix) {
    for (const entry of readdirSync(parent, { withFileTypes: true })) {
      const file = join(parent, entry.name);
      const path = prefix + entry.name;
      if (entry.isDirectory()) {
        await walk(file, path + "/");
      } else {
        if (!entry.isFile()) throw new Error(`产物中有非普通文件：${path}`);
        if (!include(path)) continue;
        const digest = createHash("sha256");
        for await (const chunk of createReadStream(file)) digest.update(chunk);
        files[path] = digest.digest("hex");
      }
    }
  }
  await walk(dir, "");
  return files;
}

const json = (path) => JSON.parse(readFileSync(path, "utf8"));
const writeJson = (path, value) => writeFileSync(path, JSON.stringify(value, null, 2) + "\n");
const text = (path) => readFileSync(path, "utf8").trim();
const embeddedInstructions = "plugins/agent-codex/src/instructions.md";
const isCode = (path) => path === embeddedInstructions || (!path.startsWith("docs/") && !path.endsWith(".md"));
const rustInput = (path) => /^(?:src|crates|sdk|plugins|tests|channels|\.cargo)\//.test(path) ||
  /^ui\/locales\/gateway\.[^/]+\.toml$/.test(path) ||
  [workflow, ".github/scripts/check.sh", "installer/icon.ico", "Cargo.toml", "Cargo.lock",
    "build.rs", "rust-toolchain", "rust-toolchain.toml"].includes(path);
const uiInput = (path) => path.startsWith("ui/") && isCode(path) ||
  [workflow, ".github/scripts/ui.sh", ".github/scripts/first-screen.mjs", ".github/scripts/i18n.mjs",
    ".github/scripts/artifacts.mjs", ".github/scripts/ui-entry.mjs"].includes(path);
const uiMethods = (path) => path === "ui/src/api.ts" || path === "ui/src/pages/settings/api.ts";

function command(exe, ...args) {
  return execFileSync(exe, args, { encoding: "utf8", windowsHide: true, maxBuffer: 16 << 20 }).trim();
}

function snapshot(ref) {
  const sha = command("git", "rev-parse", ref);
  const tree = new Map(command("git", "ls-tree", "-rz", sha).split("\0").filter(Boolean).map((entry) => {
    const tab = entry.indexOf("\t");
    return [entry.slice(tab + 1), entry.slice(0, tab)];
  }));
  const abi = Number(command("git", "show", `${sha}:sdk/src/lib.rs`).match(/^pub const ABI: u32 = (\d+);$/m)?.[1]);
  if (!Number.isSafeInteger(abi)) throw new Error(`无法读取 ${sha} 的 SDK ABI`);
  const fingerprint = (filter, compatibility = null) =>
    sha256(JSON.stringify([schema, compatibility, [...tree].filter(([path]) => filter(path))]));
  return {
    sha, tree, abi,
    keys: { rust: fingerprint(rustInput), ui: fingerprint(uiInput, abi) },
    methods: fingerprint((path) => path === "crates/admin/src/lib.rs" || uiMethods(path)),
    dto: fingerprint((path) => path.startsWith("crates/admin/") || ["crates/base/src/flights.rs", "crates/base/src/types.rs"].includes(path) || uiMethods(path)),
  };
}

function output(name, value) {
  if (!process.env.GITHUB_OUTPUT) throw new Error("缺少 GITHUB_OUTPUT");
  writeFileSync(process.env.GITHUB_OUTPUT, `${name}=${value}\n`, { flag: "a" });
}

function plan() {
  const checkout = snapshot("HEAD");
  let base = null;
  let head = null;
  if (process.env.GITHUB_EVENT_NAME === "pull_request") {
    const [parent, prHead, ...other] = command("git", "show", "-s", "--format=%P", checkout.sha).split(" ");
    if (!prHead || prHead !== process.env.HEAD_SHA || other.length) {
      throw new Error(`检出 ${checkout.sha} 不是当前 PR head 的合并提交`);
    }
    head = prHead;
    base = snapshot(parent);
  }
  if (base && ![...checkout.tree, ...base.tree].some(([path]) =>
    isCode(path) && checkout.tree.get(path) !== base.tree.get(path))) {
    throw new Error("这个 PR 只改了文档。把它并进相关的功能 PR，不单独合并。");
  }
  const compile = Object.fromEntries(components.map((name) => [name, checkout.keys[name] !== base?.keys[name]]));
  mkdirSync("dist", { recursive: true });
  writeJson("dist/build-inputs.json", { checkout: checkout.sha, head, keys: checkout.keys, compile });
  for (const name of components) output(`${name}_key`, checkout.keys[name]);
}

async function* pages(path, field) {
  const { GITHUB_API_URL, GITHUB_REPOSITORY, GH_TOKEN } = process.env;
  if (!GITHUB_API_URL || !GITHUB_REPOSITORY || !GH_TOKEN) throw new Error("缺少 GitHub Actions API 配置");
  for (let next = `${GITHUB_API_URL}/repos/${GITHUB_REPOSITORY}/actions/${path}`; next;) {
    const response = await fetch(next, {
      headers: { Accept: "application/vnd.github+json", Authorization: `Bearer ${GH_TOKEN}` },
      signal: AbortSignal.timeout(30_000),
    });
    if (!response.ok) throw new Error(`GitHub Actions API ${new URL(next).pathname}：HTTP ${response.status}`);
    yield* (await response.json())[field];
    next = response.headers.get("link")?.match(/<([^>]+)>;\s*rel="next"/)?.[1];
    if (next && !next.startsWith(GITHUB_API_URL + "/")) throw new Error("GitHub Actions API 分页地址不属于当前服务");
  }
}

function isFresh(value, now) {
  const age = now - Date.parse(value);
  return age >= 0 && age < lifetime;
}
const stepName = (name, key) => `Build ${name} ${key}`;

async function findSources() {
  const inputs = json("dist/build-inputs.json");
  const { keys, compile } = inputs;
  const missing = new Set(components.filter((name) => !compile[name]));
  const sources = {};
  if (missing.size) {
    const now = Date.now();
    const window = encodeURIComponent(">" + new Date(now - lifetime).toISOString());
    const query = `workflows/ci.yml/runs?status=success&created=${window}&per_page=100`;
    for await (const run of pages(query, "workflow_runs")) {
      if (run.path !== workflow || !["pull_request", "workflow_dispatch"].includes(run.event) ||
          run.head_repository?.full_name !== process.env.GITHUB_REPOSITORY || !isFresh(run.created_at, now)) continue;

      const names = new Set();
      for await (const job of pages(`runs/${run.id}/attempts/${run.run_attempt}/jobs?per_page=100`, "jobs")) {
        if (["build", "ui"].includes(job.name) && job.conclusion === "success") {
          for (const step of job.steps) if (step.conclusion === "success") names.add(step.name);
        }
      }
      const matched = [...missing].filter((name) => names.has(stepName(name, keys[name])));
      if (!matched.length) continue;
      let artifact;
      for await (const item of pages(`runs/${run.id}/artifacts?name=build&per_page=100`, "artifacts")) {
        if (item.name === "build") { artifact = item; break; }
      }
      if (!artifact || artifact.expired || !isFresh(artifact.created_at, now) || !(Date.parse(artifact.expires_at) > now)) {
        console.log(`运行 ${run.id} 的 ${matched.join("、")} 输入匹配，但 build 产物缺失或已过期，接着找`);
        continue;
      }
      if (!/^sha256:[a-f0-9]{64}$/.test(artifact.digest)) {
        throw new Error(`运行 ${run.id} 的 build 产物 ${artifact.id} 缺少有效的 SHA-256`);
      }
      for (const name of matched) {
        sources[name] = { run_id: run.id, run_attempt: run.run_attempt, artifact_id: artifact.id };
        output(`${name}_run`, run.id);
        output(`${name}_artifact`, artifact.id);
        missing.delete(name);
      }
      if (!missing.size) break;
    }
  }
  for (const name of missing) {
    compile[name] = true;
    console.log(`没有可复用的 ${name}，改为现编`);
  }
  writeJson("dist/build-inputs.json", inputs);
  writeJson("dist/build-sources.json", sources);
  for (const name of components) output(`${name}_changed`, compile[name]);
}

// 等同一次运行里的 ui 任务传完产物，不等它收尾。产物由下一步下载。
// 重跑时上一次的产物还在，所以只认这次任务开始之后建的。
// 每轮最多 2 个请求。第一分钟每秒查一次，之后每 5 秒，15 分钟最多约 460 个。GITHUB_TOKEN 每仓库每小时限 1000 个。
async function waitUi() {
  const { GITHUB_RUN_ID: id, GITHUB_RUN_ATTEMPT: attempt } = process.env;
  const start = Date.now();
  const passed = () => Date.now() - start;
  for (; passed() < 15 * 60_000; await sleep(passed() < 60_000 ? 1_000 : 5_000)) {
    for await (const job of pages(`runs/${id}/attempts/${attempt}/jobs?per_page=100`, "jobs")) {
      if (job.name !== "ui") continue;
      if (job.status === "completed") {
        if (job.conclusion === "success") return;
        throw new Error(`界面任务的结果是 ${job.conclusion}：${job.html_url}`);
      }
      if (job.status !== "in_progress") continue;
      for await (const item of pages(`runs/${id}/artifacts?name=ui&per_page=100`, "artifacts")) {
        if (Date.parse(item.created_at) >= Date.parse(job.started_at)) return;
      }
    }
  }
  throw new Error("等了 15 分钟，界面任务还没做完");
}

function validateContents(dir, manifest) {
  const { files } = manifest;
  for (const file of required) {
    if (!Object.hasOwn(files, file)) throw new Error(`build 缺少 ${file}`);
  }
  const entry = readUiEntry(readFileSync(join(dir, "ui/index.html"), "utf8"));
  for (const path of entry.files) {
    const file = "ui/" + path;
    if (!Object.hasOwn(files, file)) throw new Error(`build 缺少 ui/index.html 所需的 ${file}`);
  }
  const tests = json(join(dir, "tests.json"));
  if (!Array.isArray(tests) || !tests.length) throw new Error("build 没有测试程序");
  const seen = new Set();
  for (const item of tests) {
    if (!item || !/^[\w.-]+\.exe$/.test(item.file) || item.file === "elainahub.exe" ||
        typeof item.dir !== "string" || (item.dir && !item.dir.split("/").every((part) =>
          /^[\w.-]+$/.test(part) && part !== "." && part !== "..")) ||
        !Object.hasOwn(files, item.file) || seen.has(item.file)) {
      throw new Error(`tests.json 的测试条目无效或程序缺失：${JSON.stringify(item)}`);
    }
    seen.add(item.file);
  }
  const digest = text(join(dir, "ui/digest.txt"));
  if (!hex.test(digest) || digest !== manifest.components?.ui?.digest) {
    throw new Error("build 的 ui/digest.txt 与清单摘要不符");
  }
  if (files["Cargo.lock"] !== manifest.components?.rust?.dependencies?.cargo_lock_sha256) {
    throw new Error("build 的 Cargo.lock 摘要与解析记录不符");
  }
  return tests;
}

function manifestAt(dir) {
  const manifest = json(join(dir, bundleName));
  if (manifest?.schema !== schema || !commit.test(manifest.checkout_sha) ||
      (manifest.pr_head_sha !== null && !commit.test(manifest.pr_head_sha)) ||
      !Number.isSafeInteger(manifest.run_id) || !Number.isSafeInteger(manifest.run_attempt) ||
      !Number.isSafeInteger(manifest.sdk_abi) || !hex.test(manifest.methods_sha256) || !hex.test(manifest.dto_sha256) ||
      !manifest.files || Array.isArray(manifest.files) || typeof manifest.files !== "object" ||
      components.some((name) => !hex.test(manifest.components?.[name]?.key))) {
    throw new Error("build 清单格式无效");
  }
  return manifest;
}

function matchHashes(actual, expected) {
  for (const [file, digest] of Object.entries(expected)) {
    if (!Object.hasOwn(actual, file)) throw new Error(`build 缺少 ${file}`);
    if (actual[file] !== digest) throw new Error(`build 摘要错配：${file}，应为 ${digest}，读到 ${actual[file]}`);
  }
  for (const file of Object.keys(actual)) {
    if (!Object.hasOwn(expected, file)) throw new Error(`build 中的 ${file} 没有登记在清单里`);
  }
}

export async function verifyBundle(dir) {
  const manifest = manifestAt(dir);
  matchHashes(await fileHashes(dir, (file) => file !== bundleName), manifest.files);
  return { manifest, tests: validateContents(dir, manifest) };
}

function componentHashes(files, name) {
  return Object.fromEntries(Object.entries(files).filter(([file]) => {
    if (sharedFiles.includes(file)) return false;
    const ui = file.startsWith("ui/") || file.startsWith("tray/");
    return name === (ui ? "ui" : "rust");
  }));
}

async function assemble() {
  const plan = json("dist/build-inputs.json");
  const selections = json("dist/build-sources.json");
  const checkout = snapshot("HEAD");
  if (checkout.sha !== plan.checkout || components.some((name) => checkout.keys[name] !== plan.keys[name])) {
    throw new Error("组包时重算的 checkout 或组件输入键与编译前不符");
  }
  const runId = Number(process.env.GITHUB_RUN_ID);
  const attempt = Number(process.env.GITHUB_RUN_ATTEMPT);
  const head = plan.head;
  const now = Date.now();
  const origin = { run_id: runId, run_attempt: attempt, artifact_id: null, checkout_sha: checkout.sha,
    pr_head_sha: head, built_at: new Date(now).toISOString() };
  const dest = "dist/bundle";
  const result = {};
  const sources = new Map();
  const manifests = new Map();
  const reuse = (name) => {
    const selection = selections[name];
    if (!selection) throw new Error(`组包缺少 ${name} 的来源`);
    const dir = selections.rust?.artifact_id === selection.artifact_id ? "dist/reuse/rust" : "dist/reuse/ui";
    if (!manifests.has(dir)) manifests.set(dir, manifestAt(dir));
    const manifest = manifests.get(dir);
    const component = manifest.components[name];
    const source = component?.source;
    if (manifest.run_id !== selection.run_id || manifest.run_attempt !== selection.run_attempt ||
        source?.run_id !== selection.run_id || source.run_attempt !== selection.run_attempt ||
        source.checkout_sha !== manifest.checkout_sha || source.pr_head_sha !== manifest.pr_head_sha ||
        source.artifact_id !== null || component.key !== checkout.keys[name] || manifest.sdk_abi !== checkout.abi) {
      throw new Error(`产物 ${selection.artifact_id} 的 ${name} 来源、输入键或 SDK ABI 不匹配`);
    }
    if (!isFresh(source.built_at, now)) throw new Error(`产物 ${selection.artifact_id} 的 ${name} 已超过 7 天`);
    sources.set(name, { id: selection.artifact_id, files: componentHashes(manifest.files, name) });
    result[name] = { ...component, source: { ...source, artifact_id: selection.artifact_id } };
    return dir;
  };

  if (plan.compile.rust) {
    renameSync("dist/build", dest);
    cpSync("Cargo.lock", join(dest, "Cargo.lock"));
    result.rust = { key: checkout.keys.rust, source: origin,
      toolchain: { rustc: command("rustc", "-vV"), cargo: command("cargo", "--version"),
        runner: process.env.ImageVersion ?? process.platform },
      dependencies: {} };
  } else {
    const dir = reuse("rust");
    mkdirSync(dest);
    for (const file of readdirSync(dir)) {
      if (file === "ui" || file === "tray" || sharedFiles.includes(file)) continue;
      cpSync(join(dir, file), join(dest, file), { recursive: true });
    }
  }
  if (plan.compile.ui) {
    renameSync("dist/ui", join(dest, "ui"));
    renameSync("dist/tray", join(dest, "tray"));
    result.ui = { key: checkout.keys.ui, source: origin, digest: text(join(dest, "ui/digest.txt")),
      toolchain: { nsh: text(join(dest, "ui/nsh-version.txt")), ...json("dist/ui-build.json") },
      dependencies: { nsh_components: text(join(dest, "ui/nsh-components.txt")) } };
  } else {
    const dir = reuse("ui");
    for (const part of ["ui", "tray"]) cpSync(join(dir, part), join(dest, part), { recursive: true });
  }
  for (const file of packageFiles) cpSync(file, join(dest, file));
  writeFileSync(join(dest, "portable.txt"), "");
  const files = await fileHashes(dest);
  for (const [name, source] of sources) {
    try {
      matchHashes(componentHashes(files, name), source.files);
    } catch (error) {
      throw new Error(`产物 ${source.id} 的 ${name} 校验失败：${error.message}`, { cause: error });
    }
  }
  if (plan.compile.rust) result.rust.dependencies.cargo_lock_sha256 = files["Cargo.lock"];
  const manifest = {
    schema, checkout_sha: checkout.sha, pr_head_sha: head, run_id: runId, run_attempt: attempt,
    methods_sha256: checkout.methods, dto_sha256: checkout.dto, sdk_abi: checkout.abi,
    components: result, files,
  };
  validateContents(dest, manifest);
  writeJson(join(dest, bundleName), manifest);
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  const action = { plan, find: findSources, wait: waitUi, assemble }[process.argv[2]];
  if (!action) throw new Error("用法：node .github/scripts/artifacts.mjs <plan|find|wait|assemble>");
  await action();
}
