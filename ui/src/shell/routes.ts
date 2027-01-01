import { batch, computed, type Signal, signal, UrlScheme, windowSize } from "nsh";
import { createNavStack } from "nsh/base";
import type { IconName } from "../ui";
import { shutAll } from "../ui/opener";

export const PAGES: { id: PageId; icon: IconName }[] = [
  { id: "board", icon: "board" },
  { id: "requests", icon: "requests" },
  { id: "channels", icon: "channels" },
  { id: "models", icon: "models" },
  { id: "plugins", icon: "plugins" },
  { id: "settings", icon: "settings" },
];
export type PageId = "board" | "requests" | "channels" | "models" | "plugins" | "settings";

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
/** 地址里带来的登录：#t=口令，或托盘给的一次性 #o=票。rest 是登录后去的那页。 */
function carried(address: string) {
  const [, kind, value, rest] = /#(?:(t)=(.+)|)$/.exec(address) ?? /#(o)=([0-9a-f]+)(\/.*)?$/.exec(address) ?? [];
  return kind ? { kind: kind as "t" | "o", value: decode(value), rest } : undefined;
}
/** 地址里的页、后面的参数和条件：#/requests/12?model=a 是 requests、["12"] 和 { model: "a" }。不认识的页当看板。 */
export function read(address: string) {
  const given = carried(address);
  const [path, search = ""] = ((given ? given.rest : address.split("#")[1]) ?? "").split("?");
  const [id, ...args] = path.replace(/^\//, "").split("/").map(decode);
  if (id === "channels" && args[0] && args[0] !== "new") args[0] = numberOf(args[0]);
  const query = Object.fromEntries(search.split("&").filter(Boolean).map((pair) => {
    const key = decode(pair.split("=")[0]);
    const value = decode(pair.split("=").slice(1).join("="));
    return [key, value && CODED.includes(key) ? numberOf(value) : value];
  }));
  return { page: PAGES.find((one) => one.id === id)?.id ?? "board" as PageId, args, query: query as Record<string, string> };
}
function decode(part: string) {
  try { return decodeURIComponent(part); } catch { return part; } // 手打的坏地址按原样用
}
export const link = (page: PageId, ...args: string[]) => "#/" + [page, ...args.map((arg, at) => (page === "channels" && at === 0 ? codeOf(arg) : arg))].map(encodeURIComponent).join("/");

// ---- 内容区是一叠页，下面的页不卸载，返回时滚动位置和焦点都还在。返回按钮、Esc、浏览器后退都是去掉最上面那页
/** 叠着的一页，值是它的地址。换筛选、换设置的一节只改地址，还是同一页。 */
export type Spot = Signal<string>;
const hash = (url: string | null | undefined) => "#" + (url?.split("#").slice(1).join("#") ?? "");
/** 直接打开一个地址时，下面该垫着哪些页，返回才有地方去。 */
function pile(address: string) {
  const { page, args: [first, second] } = read(address);
  if (page !== "channels" || !first || carried(address)) return [address];
  return [link(page), ...(second && (first !== "new" || windowSize().width < 760) ? [link(page, first)] : []), address];
}
export const stack = createNavStack<Spot>(pile(hash(UrlScheme.url())).map((one) => signal(one)));
const top = () => stack.routes().at(-1)!;
/** 最上面那页的。 */
export const route = computed(() => read(top()()));
/** 返回会到的那页，没有就是在最下面一页。 */
export const below = computed(() => { const under = stack.routes().at(-2); return under && read(under()); });
export const back = () => stack.pop();
/** 地址栏跟着最上面那页走。退回来以后也要写：直接打开的渠道，下面那页在历史里还没有自己的地址。 */
export const follow = () => { if (hash(UrlScheme.url()) !== top()()) UrlScheme.setUrl(top()()); };
/** 每个地址滚到过哪。侧栏切换和浏览器前进后退接着看，换条件、排序或新开渠道从头看。 */
const offsets = new Map<string, Signal<number>>();
function savedOffset(address: string) {
  let offset = offsets.get(address);
  if (!offset) offsets.set(address, offset = signal(0));
  return offset;
}
export const offsetOf = (spot: Spot) => ({ from: () => savedOffset(spot())(), save: (y: number) => savedOffset(spot()).set(y) });
/** 从头打开一个地址。 */
function open(address: string) {
  const [root, ...more] = pile(address);
  batch(() => {
    stack.popToRoot();
    top().set(root);
    UrlScheme.setUrl(root);
  });
  // 等下面那页的历史写好再往上叠，它才有自己的地址。
  if (more.length) setTimeout(() => more.forEach(put));
}
/** 叠一页上去。页和地址一起变：有人一看到新页就换走时，后写的才是他的地址。 */
const put = (address: string) => batch(() => {
  offsets.get(address)?.set(0);
  stack.push(signal(address));
  UrlScheme.setUrl(address, { history: "push" });
});
/** 最上面那页换个地址。叠在别的页上面时不另留历史，浏览器后退才和返回按钮一样，一步回到下面那页。 */
function turn(address: string, history: "push" | "replace" = "push") {
  offsets.get(address)?.set(0);
  top().set(address);
  UrlScheme.setUrl(address, { history: stack.routes().length > 1 ? "replace" : history });
}
// 侧栏各页之间的前进后退，或者用户改了地址栏。
UrlScheme.on("change", ({ url }) => {
  const address = hash(url);
  if (address === top()()) return;
  if (stack.routes().length > 1 || pile(address).length > 1) { shutAll(); return open(address); }
  top().set(address);
  UrlScheme.setUrl(address, { history: "push" }); // 地址栏本来就是它，不会多一条。盖着的对话框跟着关，会退一条历史，写了才留得住新地址。
});
// 前进到已经去掉的那一页。
UrlScheme.on("open", ({ url }) => { if (hash(url) !== top()()) stack.push(signal(hash(url))); });

const adding = (spot: Spot) => { const { page, args } = read(spot()); return page === "channels" && args[0] === "new"; };
/** 去一页。已经叠着的就退回到它；一个渠道、添加渠道叠上去；切侧栏时换掉整叠，保留滚动位置。 */
export const go = (page: PageId, ...args: string[]) => clean(() => {
  const address = link(page, ...args);
  const now = stack.routes();
  const at = now.findIndex((spot) => spot() === address);
  if (at >= 0) {
    if (at < now.length - 1) stack.pop(now.length - 1 - at);
    return follow();
  }
  if (page !== "channels" || !args[0]) {
    batch(() => {
      if (args.length) offsets.get(address)?.set(0);
      stack.popToRoot();
      now[0].set(address);
      UrlScheme.setUrl(address, { history: "push" });
    });
  } else if (adding(top()) && args[0] === "new" && windowSize().width >= 760) turn(address); // 左右两栏同时看得见，换一家还是这一页
  else if (adding(top()) && args[0] !== "new") {
    // 加完了，添加的页不留在下面。
    batch(() => {
      offsets.get(address)?.set(0);
      stack.setRoutes([...now.filter((spot) => !adding(spot)), signal(address)]);
      UrlScheme.setUrl(address);
    });
  } else put(address);
});
/** 条件写成 ?a=1&b=2，空的不写。括号这几个字也转义，托盘传的地址只收转义过的。 */
function search(query: Record<string, string>) {
  const text = Object.entries(query).filter(([, value]) => value).map(([key, value]) => [key, CODED.includes(key) ? codeOf(value) : value].map((part) => encodeURIComponent(part).replace(/[!'()*~]/g, (one) => "%" + one.charCodeAt(0).toString(16))).join("=")).join("&");
  return text && "?" + text;
}
/** 筛好的请求页的地址，不带 #/。不给时间就看全部。 */
export const requestsAt = (query: Record<string, string> = {}) => "requests" + search({ range: "all", ...query });
/** 去请求页并筛好，返回一次就回到原来那页。已经在请求页就只换条件。 */
export function toRequests(query: Record<string, string> = {}) {
  clean(() => (route().page === "requests" ? turn : put)("#/" + requestsAt(query)));
}
/** 只看失败的，不含取消，条数和各处的失败数一致。 */
export const FAILURES = { result: "error" };
/** 只换这一页的条件，页名后面的参数不给就留着。push 留一条历史，浏览器后退能回来；边打字边改的用 replace。 */
export function setQuery(query: Record<string, string>, history: "push" | "replace" = "push", args = route().args.filter(Boolean)) {
  const address = link(route().page, ...args) + search(query);
  clean(() => turn(address, history));
}
/** 现在这一页和筛选，不带 #/。交给网关打开浏览器用，只留它收的字符。 */
export const here = () => (link(route().page, ...route().args.filter(Boolean)).slice(2) + search(route().query)).replace(/[!'()*~]/g, (one) => "%" + one.charCodeAt(0).toString(16));
export const login = computed(() => carried(top()()));
/** 登录办完，把口令从地址和历史里去掉。办完之前留着：中途页面重新加载，还能接着登录。 */
export function dropLogin() {
  const found = login();
  if (found) open(found.rest ? "#" + found.rest : link("board"));
}
/** 还带着口令就先去掉，等那条历史换好再走，不能把口令留在后面。 */
const clean = (then: () => void) => { if (!login()) return then(); dropLogin(); setTimeout(then); };
