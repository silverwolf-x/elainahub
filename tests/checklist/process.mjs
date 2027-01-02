// 只停自己启动的进程，按进程号连子进程一起停。
import { execFileSync, spawn } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { basename, delimiter, dirname, extname, join, resolve } from "node:path";

export const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const owned = new Set();

// 记下进程号，跑完能逐个核对有没有停掉。
export function own(child, name) {
  owned.add(child);
  console.log("启动进程 " + child.pid + " " + name);
  return child;
}

// child.tail() 是标准错误的末尾 2000 字，child.gone 在进程退出后完成。
export function start(command, args, options) {
  const child = spawn(command, args, { windowsHide: true, stdio: ["pipe", "pipe", "pipe"], ...options });
  let tail = "";
  child.stderr.on("data", (chunk) => (tail = (tail + chunk).slice(-2000)));
  child.stdin.on("error", (error) => (tail += "\n写入失败：" + error.message));
  child.tail = () => tail;
  own(child, basename(args.find((arg) => /\.[cm]?js$/.test(arg)) ?? command));
  child.gone = new Promise((done) => {
    child.once("error", (error) => { owned.delete(child); done(error.message); });
    child.once("exit", (code) => { owned.delete(child); done("退出码 " + code); });
  });
  return child;
}

export function alive(pid) {
  try { return process.kill(pid, 0); } catch (error) { return error.code !== "ESRCH"; }
}

export function stop(child) {
  if (!owned.delete(child) || !child.pid) return;
  if (process.platform !== "win32") return child.kill("SIGKILL");
  try {
    execFileSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { windowsHide: true, stdio: ["ignore", "ignore", "pipe"] });
  } catch (error) {
    // 进程刚好自己退出时也会报错，确认还在才算没停掉。
    if (alive(child.pid)) console.error("进程 " + child.pid + " 没停掉：" + error.message);
  }
}

export const stopAll = () => [...owned].forEach(stop);

// 按行切。没遇到换行只攒块，很长的一行（带图、长历史）也只拼一次。
export function splitter(onLine) {
  let held = [];
  return (chunk) => {
    const parts = String(chunk).split("\n"), rest = parts.pop();
    if (parts.length) {
      parts[0] = held.join("") + parts[0];
      held = [];
      parts.forEach(onLine);
    }
    held.push(rest);
  };
}

// 一行一个 JSON 的客户端。返回发送函数。
export function lines(child, onMessage) {
  child.stdout.setEncoding("utf8");
  child.stdout.on("data", splitter((part) => {
    let message;
    try { message = JSON.parse(part); } catch { return; } // 客户端混在里面的提示文字不是协议内容。
    onMessage(message);
  }));
  return (message) => child.stdin.write(JSON.stringify(message) + "\n");
}

// 去掉用户环境里会改变客户端去向的变量，家目录指到隔离目录。
export function cleanEnv(home, extra) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    !/^(ANTHROPIC|OPENAI|CLAUDE|GEMINI|GOOGLE|CODEX|DEEPSEEK|PI_|AWS|AZURE|OPENROUTER|MAX_THINKING|NODE_OPTIONS|live_)|_PROXY$|API_KEY|TOKEN/i.test(name)));
  return { ...env, HOME: home, USERPROFILE: home, APPDATA: home, LOCALAPPDATA: home, NO_PROXY: "127.0.0.1,localhost", ...extra };
}

// 找客户端，返回 [程序, ...参数]，找不到返回 null。Windows 的 .cmd 包装要拆开：经过 cmd 启动的进程不好停。
export function locate(name, custom) {
  const direct = (path) => /^\.[cm]?js$/.test(extname(path)) ? [process.execPath, path] : [path];
  if (custom) return existsSync(custom) ? direct(resolve(custom)) : null;
  for (const dir of process.env.PATH.split(delimiter).filter(Boolean)) {
    const exact = join(dir, process.platform === "win32" ? name + ".exe" : name);
    if (existsSync(exact)) return [exact];
    const shim = join(dir, name + ".cmd");
    if (process.platform !== "win32" || !existsSync(shim)) continue;
    const target = [...readFileSync(shim, "utf8").matchAll(/"%(?:~dp0|dp0%)\\?([^"]+\.(?:exe|[cm]?js))"\s+%\*/gi)].at(-1)?.[1];
    if (target) return direct(resolve(dirname(shim), target.replace(/^\\/, "")));
  }
  return null;
}
