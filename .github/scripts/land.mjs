// 编译和合并 PR。推送不会自动编，都从这里发起。
//   node .github/scripts/land.mjs --build <PR 号>                        交活：编最新提交，等结果
//   node .github/scripts/land.mjs <PR 号>@<审过的提交>… [--dry-run]     把审过的一个接一个 squash 进 dev
// 提交已经编成功就直接用，正在编就等，没编过才触发一次。
// 没编成或合不了的打印原因，接着合下一个，最后退出 1。不强推，不碰工作树。
// 发往 dev 的 PR 要有 Closes: #N（chore(release) 除外），并和 GitHub 原生关联一致。
// issue 由 GitHub 在合并时关掉，这里只核对，没关只警告。
// --dry-run 不编译、不推送、不合并，列出每个 PR 的全部问题、将要写的标题正文和要关的 issue，后面的按前面能合的已经合了来算。
import { execFileSync, spawnSync } from "node:child_process";
import { dirname, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

const args = process.argv.slice(2);
const only = args[0] === "--build" && args.length === 2 && /^\d+$/.test(args[1]) && args[1];
const dry = args.includes("--dry-run");
const targets = args.filter((arg) => arg !== "--dry-run").map((arg) => arg.match(/^(\d+)@([0-9a-f]{7,40})$/));
if (!only && (!targets.length || targets.includes(null))) {
  console.error("用法：node .github/scripts/land.mjs --build <PR 号>\n      node .github/scripts/land.mjs <PR 号>@<审过的提交，7 到 40 位>… [--dry-run]");
  process.exit(2);
}

// 只读 stdout。命令失败时抛出的错误里带着它的 stderr。
const options = { cwd: resolve(dirname(fileURLToPath(import.meta.url)), "../.."), encoding: "utf8", stdio: "pipe", maxBuffer: 1 << 26, timeout: 180_000, windowsHide: true };
const run = (cmd, args, input) => execFileSync(cmd, args, { ...options, input }).trim();
const gh = (...args) => run("gh", args);
const git = (...args) => run("git", args);
const view = (number, fields) => JSON.parse(gh("pr", "view", number, "--json", fields));
const changed = (...range) => git("diff", "--name-only", "--no-renames", "-z", ...range).split("\0").filter(Boolean);
const skip = /\s*\[(skip ci|ci skip|no ci|skip actions|actions skip)\]/gi;
const clean = (title) => title.replace(skip, "");

// 约定式提交的脚注：整行的 Closes: #N 和 Refs: #N。
const footer = /^(Closes|Refs): #(\d+)\r?$/gm;

// 合并后核对 Closes 的 issue 已由 GitHub 关掉。关闭有延迟，最多等 30 秒，之后只警告，PR 已经合了。
async function closed(issues) {
  let open = issues;
  for (const start = Date.now(); open.length; await sleep(3_000)) {
    try {
      const still = JSON.parse(gh("issue", "list", "--state", "open", "--limit", "1000", "--json", "number"));
      open = open.filter((issue) => still.some(({ number }) => number === issue));
    } catch (error) {
      console.log(`  读不到开着的 issue：${error.message}`);
    }
    if (Date.now() - start >= 30_000) break;
  }
  for (const issue of issues) console.log(open.includes(issue) ? `  警告：没确认 #${issue} 已关。查看 gh issue view ${issue}，要手动关就跑 gh issue close ${issue} --reason completed` : `  #${issue} 已关`);
}

// 返回要写进 squash 正文的脚注，写法不对的交给 stop。反引号和 HTML 注释里的是举例，不算。
function footers(body, titles, stop) {
  const text = body.replace(/<!--[\s\S]*?(?:-->|$)|(`+)[\s\S]*?\1/g, "`");
  const found = [...text.matchAll(footer)];
  const issues = (key) => new Set(found.filter(([, word]) => word === key).map(([, , issue]) => issue));
  const closes = issues("Closes");
  const refs = issues("Refs");
  for (const issue of closes) if (refs.has(issue)) stop(`#${issue} 既写了 Closes 又写了 Refs。问题解决了只留 Closes，否则只留 Refs`);
  const rest = [text.replace(footer, ""), ...titles].join("\n");
  for (const [word] of rest.matchAll(/\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s*#\d+/gi)) stop(`标题或正文里的“${word}”不是规定格式。在正文单独一行写 Closes: #编号（问题已解决）或 Refs: #编号（没解决或相关），原处删掉`);
  for (const [, issue] of text.matchAll(/部分解决\s*#(\d+)/g)) if (!refs.has(issue)) stop(`写了“部分解决 #${issue}”但没有脚注。在正文最后单独一行加 Refs: #${issue}`);
  return [...[...closes].map((issue) => `Closes: #${issue}`), ...[...refs].map((issue) => `Refs: #${issue}`)];
}

// 合并后删掉只有这个 PR 用得到的缓存：它的合并引用和它自己分支上的。长期分支和别的仓库的同名分支不碰。
// 删不掉只警告，不算合并失败。--dry-run 只列出。
function dropCaches(number, pr) {
  const own = !pr.isCrossRepository && !/^(dev|main|release\/.*)$/.test(pr.headRefName);
  for (const ref of [`refs/pull/${number}/merge`, ...(own ? [`refs/heads/${pr.headRefName}`] : [])]) {
    try {
      for (const { id, key, sizeInBytes } of JSON.parse(gh("cache", "list", "--ref", ref, "--limit", "1000", "--json", "id,key,sizeInBytes"))) {
        const name = `${ref} ${key}（${(sizeInBytes / 1e6).toFixed(1)} MB）`;
        try {
          if (!dry) gh("cache", "delete", String(id));
          console.log(`  ${dry ? "会删" : "已删"}缓存 ${name}`);
        } catch (error) {
          console.log(`  警告：缓存没删掉 ${name}：${error.message}`);
        }
      }
    } catch (error) {
      console.log(`  警告：列不出 ${ref} 的缓存，没删：${error.message}`);
    }
  }
}

let dev;

function mergeTree(head) {
  const { status, stdout, stderr, error } = spawnSync("git", ["merge-tree", "--write-tree", "--name-only", "--no-messages", "-z", head, dev], options);
  const [tree, ...conflicts] = (stdout ?? "").split("\0").filter(Boolean);
  if (status === 1) throw new Error(`和 dev 有冲突：${conflicts.join(" ")}`);
  if (status !== 0) throw error ?? new Error(`git merge-tree 退出 ${status}：${stderr}`);
  return tree;
}

// ci.yml 只认“转正式”。已经是正式的先转草稿，再转正式。
async function trigger(number, head) {
  let pr;
  // 刚推完时 GitHub 还没换到新提交，也没算好合并结果，这时触发会编错或不编。
  for (const start = Date.now(); ; await sleep(3_000)) {
    pr = view(number, "headRefOid,isDraft,mergeable");
    if (pr.headRefOid === head && pr.mergeable !== "UNKNOWN") break;
    if (Date.now() - start > 60_000) throw new Error(`等了 1 分钟，PR 的最新提交是 ${pr.headRefOid}，要编的是 ${head}，合并状态 ${pr.mergeable}`);
  }
  if (pr.mergeable === "CONFLICTING") throw new Error("和目标分支有冲突，GitHub 不会编");
  try {
    if (!pr.isDraft) gh("pr", "ready", number, "--undo");
  } finally {
    try {
      gh("pr", "ready", number);
    } catch (first) {
      console.log(`  转正式失败，再试一次：${first.message}`);
      await sleep(5_000);
      try {
        gh("pr", "ready", number);
      } catch (second) {
        throw new Error(`两次都没转回正式，PR 现在停在草稿，重跑这条命令或 gh pr ready ${number}：${second.message}`);
      }
    }
  }
  console.log(`  已触发编译 ${head}`);
}

// 返回这个提交编成功的任务。跳过和取消的不算编过。
async function built(number, head, stop) {
  let triggered = false;
  for (let start = Date.now(); ; await sleep(15_000)) {
    const { check_runs: all } = JSON.parse(gh("api", `repos/{owner}/{repo}/commits/${head}/check-runs?check_name=build&per_page=100`));
    const runs = all.filter((run) => !["skipped", "cancelled"].includes(run.conclusion)).sort((a, b) => (b.completed_at ?? "").localeCompare(a.completed_at ?? ""));
    const done = runs.find((run) => run.status === "completed");
    const pending = runs.find((run) => run.status !== "completed");
    if (done?.conclusion === "success") return done;
    if (done && !pending) return stop(`编译结果是 ${done.conclusion}：${done.html_url}`);
    if (!pending && !triggered) {
      if (git("log", "-1", "--format=%B", head).match(skip)) return stop(`最后一个提交 ${head} 带 [skip ci]，GitHub 不会编。再推一个不带的提交`);
      if (!dry) await trigger(number, head);
      triggered = true;
      start = Date.now();
    }
    if (dry) return console.log(pending ? `  正在编：${pending.html_url}` : "  还没编过，真跑时先编，成功才合");
    if (Date.now() - start > (pending ? 35 : 3) * 60_000) return stop(pending ? `35 分钟还没编完：${pending.html_url}` : "触发 3 分钟后还没有出现编译");
  }
}

async function build(number) {
  const { title, state, headRefOid: head } = view(number, "title,state,headRefOid");
  console.log(`#${number} ${title}`);
  if (state !== "OPEN") throw new Error(`状态是 ${state}`);
  git("fetch", "-q", "origin", head);
  const job = await built(number, head, (reason) => { throw new Error(reason); });
  console.log(`  ${head} 编译成功：${job.html_url}`);
}

async function land(number, reviewed) {
  let ok = true;
  const stop = (reason) => {
    if (!dry) throw new Error(reason);
    ok = false;
    console.log(`  不能合：${reason}`);
  };
  const pr = view(number, "title,body,state,isDraft,isCrossRepository,baseRefName,headRefName,headRefOid,closingIssuesReferences");
  console.log(`#${number} ${pr.title}`);
  let head = pr.headRefOid;
  if (pr.state !== "OPEN") stop(`状态是 ${pr.state}`);
  if (pr.baseRefName !== "dev") stop(`目标分支是 ${pr.baseRefName}，不是 dev`);
  if (pr.isCrossRepository) stop("分支不在本仓库");
  if (!head.startsWith(reviewed)) stop(`现在的提交是 ${head}，审过的是 ${reviewed}`);

  const linked = pr.closingIssuesReferences.map((issue) => issue.number).sort((a, b) => a - b);

  for (;;) {
    git("fetch", "-q", "origin", "dev", head);
    if (!dry || !dev) dev = git("rev-parse", "origin/dev");
    // 编之前先查，写错的不白编。
    const titles = git("log", "--reverse", "--no-merges", "--format=* %s", `${dev}..${head}`).split("\n").map(clean);
    const notes = footers(pr.body, [clean(pr.title), ...titles], stop);
    const closes = notes.filter((note) => note.startsWith("Closes")).map((note) => Number(note.split("#")[1])).sort((a, b) => a - b);
    if (!closes.length && !/^chore\(release\)/.test(pr.title)) stop("没有 Closes: #编号。先开 issue，大 issue 拆出子 issue，在正文最后单独一行写 Closes: #编号");
    if (String(closes) !== String(linked)) stop(`Closes 写的是 [${closes}]，GitHub 关联的是 [${linked}]。可能是默认分支不是 dev、编号不存在，或在侧栏多关联了 issue`);
    const tree = mergeTree(head);
    const job = await built(number, head, stop);
    // PR 编的是它和当时 dev 的合并提交，检出日志里有那个 dev。手动编的只有分支自己，从分叉点算。
    const base = (job && gh("run", "view", "--job", String(job.id), "--log").match(new RegExp(`Merge ${head} into ([0-9a-f]{40})`))?.[1]) || git("merge-base", dev, head);
    if (!dry) {
      git("fetch", "-q", "origin", "dev");
      if (git("rev-parse", "origin/dev") !== dev) {
        console.log("  等的时候 dev 又变了，重新判断");
        continue;
      }
    }
    const moved = new Set(changed(base, dev));
    const overlap = changed(`${dev}...${head}`).filter((path) => moved.has(path));
    console.log(`  ${job ? "编译时的 dev " : "分叉点"}是 ${base.slice(0, 7)}，现在是 ${dev.slice(0, 7)}，两边都改了的文件：${overlap.join(" ") || "无"}`);
    if (overlap.length && !dry) {
      head = git("commit-tree", tree, "-p", head, "-p", dev, "-m", "chore: 合并 dev");
      git("push", "-q", "origin", `${head}:refs/heads/${pr.headRefName}`);
      console.log(`  dev 已合进分支并推送 ${head}`);
      continue;
    }
    const subject = `${clean(pr.title)} (#${number})`;
    const body = [titles.join("\n"), notes.join("\n")].filter(Boolean).join("\n\n");
    if (dry) {
      if (ok) dev = git("commit-tree", tree, "-p", dev, "-m", subject);
      // 没编过的会和现在的 dev 一起编，不用先合。
      console.log(`  ${ok ? "" : "上面的问题解决后，"}${job && overlap.length ? "先合一次 dev 再编，成功才合" : "直接合"}\n\n${subject}\n\n${body}\n`);
      if (closes.length) console.log(`  合并后核对 GitHub 关掉了 ${closes.map((issue) => `#${issue}`).join(" ")}`);
      dropCaches(number, pr);
      return ok;
    }
    // 草稿合不了。编过以后又被转回草稿的，在这里转正式，会多编一次。
    if (pr.isDraft) gh("pr", "ready", number);
    run("gh", ["pr", "merge", number, "--squash", "--match-head-commit", head, "--subject", subject, "--body-file", "-"], body);
    const { state, mergeCommit } = view(number, "state,mergeCommit");
    if (state !== "MERGED") throw new Error(`gh 没有报错，但 PR 状态是 ${state}`);
    await closed(closes);
    dropCaches(number, pr);
    git("fetch", "-q", "origin", "dev");
    dev = git("rev-parse", "origin/dev");
    git("merge-base", "--is-ancestor", mergeCommit.oid, dev);
    const written = git("log", "-1", "--format=%B", mergeCommit.oid);
    if (written !== `${subject}\n\n${body}`) throw new Error(`已经合进 ${mergeCommit.oid}，但标题或正文和要写的不一样：\n${written}`);
    console.log(`  已合，标题和正文核对无误，dev 现在是 ${dev}`);
    return ok;
  }
}

let done = 0;
const jobs = only ? [[only, () => build(only)]] : targets.map(([, number, reviewed]) => [number, () => land(number, reviewed)]);
for (const [number, job] of jobs) {
  try {
    if ((await job()) !== false) done++;
  } catch (error) {
    console.log(`  #${number} ${only ? "没编成" : "没合好"}：${error.message}`);
  }
}
if (!only) console.log(`${jobs.length} 个 PR，${dry ? "能合" : "合了"} ${done} 个`);
if (done < jobs.length) process.exitCode = 1;
