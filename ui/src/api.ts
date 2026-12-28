import { signal, Storage, UrlScheme } from "nsh";

/** 服务器说不行，或者连不上。message 可以直接给人看。 */
export class Failure extends Error {
  constructor(message: string, readonly code: string, readonly status: number) { super(message); }
}

const KEY = "admin-token";
let base = "";
/** 管理口令。空着就要登录。 */
export const adminToken = signal("");
export const locked = signal(false);

export function signIn(token: string) {
  adminToken.set(token);
  locked.set(false);
  return Storage.setItem(KEY, token);
}
/** 开机时读回上次的口令。 */
export async function restore() {
  const token = await Storage.getItem(KEY);
  if (token && !adminToken()) adminToken.set(token);
}
/** 托盘不在网页里，由它给地址。 */
export function configure(address: string) { base = address; }
const address = (path: string) => new URL("/api/" + path, base || (UrlScheme.url() ?? "")).href;

function explain(error: unknown) {
  if (error instanceof Error && error.name === "TimeoutError") return new Failure("等太久了，没有回应。请重试。", "timeout", 0);
  return new Failure("连不上 elainahub。请确认程序还在运行，然后重试。", "network", 0);
}

/** 调用 /api 下的一个接口。失败抛 Failure。 */
export async function call<T>(method: "GET" | "POST" | "PATCH" | "DELETE", path: string, body?: unknown): Promise<T> {
  // x-elaina-admin 是本机管理接口认的口令头，不会发给上游。
  const headers: Record<string, string> = { "x-elaina-admin": adminToken() };
  if (body !== undefined) headers["content-type"] = "application/json";
  let status = 0;
  let text = "";
  try {
    const response = await fetch(address(path), { method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(method === "GET" ? 15000 : 180000) });
    status = response.status;
    text = await response.text();
  } catch (error) {
    throw explain(error);
  }
  let data: any = null;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    throw new Failure(`看不懂服务器的回应（${status}）。`, "bad_json", status);
  }
  if (status >= 200 && status < 300) return data as T;
  if (status === 403 && data?.error?.code === "forbidden") locked.set(true);
  throw new Failure(data?.error?.message_zh ?? `请求失败（${status}）`, data?.error?.code ?? "http", status);
}

const escape = (part: string) => part.replaceAll("~", "~0").replaceAll("/", "~1");
/** 设置项的路径，例如 pointer("clients", id)。 */
export const pointer = (...at: string[]) => at.map((part) => "/" + escape(part)).join("");
/** 改设置。revision 过期时抛 code 为 conflict 的 Failure，刷新后重试。 */
export const configureServer = (revision: number, set: Record<string, unknown>) =>
  call<{ revision: number; restart_required: boolean }>("PATCH", "config", { revision, set });
