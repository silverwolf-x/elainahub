import { computed, signal, UrlScheme } from "nsh";
import type { IconName } from "../ui";

export const PAGES: { id: PageId; title: string; icon: IconName }[] = [
  { id: "board", title: "看板", icon: "board" },
  { id: "requests", title: "请求", icon: "requests" },
  { id: "channels", title: "渠道", icon: "channels" },
  { id: "models", title: "模型", icon: "models" },
  { id: "plugins", title: "插件", icon: "plugins" },
  { id: "settings", title: "设置", icon: "settings" },
];
export type PageId = "board" | "requests" | "channels" | "models" | "plugins" | "settings";

const address = signal(UrlScheme.url() ?? "");
UrlScheme.on("change", ({ url }) => address.set(url));

/** 现在的页、后面的参数和条件：#/requests/12?model=a 是 requests、["12"] 和 { model: "a" }。不认识的页当看板。 */
export const route = computed(() => {
  const [path, search = ""] = (address().split("#")[1] ?? "").split("?");
  const [id, ...args] = path.replace(/^\//, "").split("/").map(decode);
  const query = Object.fromEntries(search.split("&").filter(Boolean).map((pair) => [decode(pair.split("=")[0]), decode(pair.split("=").slice(1).join("="))]));
  return { page: PAGES.find((one) => one.id === id)?.id ?? "board" as PageId, args, query: query as Record<string, string> };
});
function decode(part: string) {
  try { return decodeURIComponent(part); } catch { return part; } // 手打的坏地址按原样用
}
export const link = (page: PageId, ...args: string[]) => "#/" + [page, ...args].map(encodeURIComponent).join("/");
export function go(page: PageId, ...args: string[]) {
  UrlScheme.setUrl(link(page, ...args), { history: "push" });
  address.set(UrlScheme.url() ?? "");
}
/** 只换这一页的条件。push 留一条历史，浏览器后退能回来；边打字边改的用 replace。 */
export function setQuery(query: Record<string, string>, history: "push" | "replace" = "push") {
  const search = Object.entries(query).filter(([, value]) => value).map((pair) => pair.map(encodeURIComponent).join("=")).join("&");
  UrlScheme.setUrl(link(route().page, ...route().args.filter(Boolean)) + (search && "?" + search), { history });
  address.set(UrlScheme.url() ?? "");
}
/** 地址里带来的登录：#t=口令，或托盘给的一次性 #o=票。 */
export const login = computed(() => {
  const [, kind, value, rest] = /#(?:(t)=(.+)|)$/.exec(address()) ?? /#(o)=([0-9a-f]+)(\/.*)?$/.exec(address()) ?? [];
  return kind ? { kind: kind as "t" | "o", value: decode(value), rest } : undefined;
});
/** 取走，并从地址和历史里去掉，免得留下口令。 */
export function takeLogin() {
  const found = login();
  if (!found) return undefined;
  UrlScheme.setUrl(found.rest ? "#" + found.rest : link("board"));
  address.set(UrlScheme.url() ?? "");
  return found;
}
