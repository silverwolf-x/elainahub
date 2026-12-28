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

/** 现在的页和它后面的参数：#/requests/12 是 requests 和 ["12"]。不认识的页当看板。 */
export const route = computed(() => {
  const hash = address().split("#")[1] ?? "";
  const [id, ...args] = hash.replace(/^\//, "").split("/").map(decode);
  return { page: PAGES.find((one) => one.id === id)?.id ?? "board" as PageId, args };
});
function decode(part: string) {
  try { return decodeURIComponent(part); } catch { return part; } // 手打的坏地址按原样用
}
export const link = (page: PageId, ...args: string[]) => "#/" + [page, ...args].map(encodeURIComponent).join("/");
export function go(page: PageId, ...args: string[]) {
  UrlScheme.setUrl(link(page, ...args), { history: "push" });
  address.set(UrlScheme.url() ?? "");
}
/** 地址里带来的口令：#t=口令。取走后从地址里去掉。 */
export function takeToken() {
  const found = /#t=(.+)$/.exec(address());
  if (!found) return undefined;
  UrlScheme.setUrl(link("board"));
  address.set(UrlScheme.url() ?? "");
  return decode(found[1]);
}
