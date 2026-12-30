// 取回一次 ci 运行编好的 build 产物并校验。test-local.mjs 和 live.mjs 共用。
import { execFileSync } from "node:child_process";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { verifyBundle } from "./artifacts.mjs";

export const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

// 只读 stdout。命令失败时抛出的错误里带着它的 stderr。
export const out = (cmd, ...args) =>
  execFileSync(cmd, args, { cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 1 << 26, timeout: 180_000, windowsHide: true });

// arg 是 PR 号或运行号。下载到 dir，返回运行号、清单和测试程序列表。
export async function downloadBuild(arg, dir) {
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

  out("gh", "run", "download", id, "-n", "build", "-D", dir);
  const { manifest, tests } = await verifyBundle(dir);
  const sha = manifest.pr_head_sha ?? manifest.checkout_sha;
  if (manifest.run_id !== workflow.id || manifest.run_attempt !== workflow.run_attempt || sha !== workflow.head_sha) {
    throw new Error(`产物 ${build.id} 的运行或提交与清单不符`);
  }
  return { id, manifest, tests };
}
