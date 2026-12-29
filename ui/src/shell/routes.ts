import { computed, signal, UrlScheme } from "nsh";
import type { IconName } from "../ui";

export const PAGES: { id: PageId; icon: IconName }[] = [
  { id: "board", icon: "board" },
  { id: "requests", icon: "requests" },
  { id: "channels", icon: "channels" },
  { id: "models", icon: "models" },
  { id: "plugins", icon: "plugins" },
  { id: "settings", icon: "settings" },
];
export type PageId = "board" | "requests" | "channels" | "models" | "plugins" | "settings";

const address = signal(UrlScheme.url() ?? "");
UrlScheme.on("change", ({ url }) => address.set(url));
/** 换地址。还带着口令的那一条历史只能换掉，不能留在后面。 */
function move(url: string, history: "push" | "replace" = "push") {
  UrlScheme.setUrl(url, { history: login() ? "replace" : history });
  address.set(UrlScheme.url() ?? "");
}
/** 地址里带来的登录：#t=口令，或托盘给的一次性 #o=票。 */
export const login = computed(() => {
  const [, kind, value, rest] = /#(?:(t)=(.+)|)$/.exec(address()) ?? /#(o)=([0-9a-f]+)(\/.*)?$/.exec(address()) ?? [];
  return kind ? { kind: kind as "t" | "o", value: decode(value), rest } : undefined;
});

/** 渠道和账号的编号在地址里写成至少 6 位的三十六进制，页面和接口里仍是十进制数字。只在这个文件里换算。 */
const CODED = ["channel", "account"];
const codeOf = (id: string) => (/^\d+$/.test(id) ? Number(id).toString(36).padStart(6, "0") : id);
/** 认不出的短码换成一个不会发出去的编号，页面按“没有这个渠道”处理。 */
function numberOf(code: string) {
  const id = /^[0-9a-z]{6,7}$/.test(code) ? parseInt(code, 36) : Infinity;
  return String(Math.min(id, 4294967295));
}

/** 一个渠道的页，不带 #/，给托盘用。 */
export const channelAt = (id: number) => `channels/${codeOf(String(id))}`;
/** 现在的页、后面的参数和条件：#/requests/12?model=a 是 requests、["12"] 和 { model: "a" }。不认识的页当看板。 */
export const route = computed(() => {
  const given = login();
  const [path, search = ""] = ((given ? given.rest : address().split("#")[1]) ?? "").split("?");
  const [id, ...args] = path.replace(/^\//, "").split("/").map(decode);
  if (id === "channels" && args[0] && args[0] !== "new") args[0] = numberOf(args[0]);
  const query = Object.fromEntries(search.split("&").filter(Boolean).map((pair) => {
    const key = decode(pair.split("=")[0]);
    const value = decode(pair.split("=").slice(1).join("="));
    return [key, value && CODED.includes(key) ? numberOf(value) : value];
  }));
  return { page: PAGES.find((one) => one.id === id)?.id ?? "board" as PageId, args, query: query as Record<string, string> };
});
function decode(part: string) {
  try { return decodeURIComponent(part); } catch { return part; } // 手打的坏地址按原样用
}
export const link = (page: PageId, ...args: string[]) => "#/" + [page, ...args.map((arg, at) => (page === "channels" && at === 0 ? codeOf(arg) : arg))].map(encodeURIComponent).join("/");
export function go(page: PageId, ...args: string[]) {
  move(link(page, ...args));
}
/** 条件写成 ?a=1&b=2，空的不写。括号这几个字也转义，托盘传的地址只收转义过的。 */
function search(query: Record<string, string>) {
  const text = Object.entries(query).filter(([, value]) => value).map(([key, value]) => [key, CODED.includes(key) ? codeOf(value) : value].map((part) => encodeURIComponent(part).replace(/[!'()*~]/g, (one) => "%" + one.charCodeAt(0).toString(16))).join("=")).join("&");
  return text && "?" + text;
}
/** 筛好的请求页的地址，不带 #/。不给时间就看全部。 */
export const requestsAt = (query: Record<string, string> = {}) => "requests" + search({ range: "all", ...query });
/** 去请求页并筛好。只留一条历史，后退一次就回到原来那页。 */
export function toRequests(query: Record<string, string> = {}) {
  move("#/" + requestsAt(query));
}
/** 只看没成功的，条数和各处的失败数一致。 */
export const FAILURES = { result: "error" };
/** 只换这一页的条件，页名后面的参数不给就留着。push 留一条历史，浏览器后退能回来；边打字边改的用 replace。 */
export function setQuery(query: Record<string, string>, history: "push" | "replace" = "push", args = route().args.filter(Boolean)) {
  move(link(route().page, ...args) + search(query), history);
}
/** 现在这一页和筛选，不带 #/。交给网关打开浏览器用，只留它收的字符。 */
export const here = () => (link(route().page, ...route().args.filter(Boolean)).slice(2) + search(route().query)).replace(/[!'()*~]/g, (one) => "%" + one.charCodeAt(0).toString(16));
/** 等换过的地址写进浏览器历史。提示条和对话框自己会压一条历史，要等这个再出，不然旧地址留在下面，它们一关就退回去。
 * 界面框架不说什么时候写完，它在下一两轮任务里写，100 毫秒够用。 */
export const moved = () => new Promise<void>((done) => setTimeout(done, 100));
/** 登录办完，把口令从地址和历史里去掉。办完之前留着：中途页面重新加载，还能接着登录。 */
export function dropLogin() {
  const found = login();
  if (found) move(found.rest ? "#" + found.rest : link("board"));
}
