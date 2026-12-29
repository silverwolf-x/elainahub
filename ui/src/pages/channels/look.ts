import { signal } from "nsh";
import { go } from "../../shell/routes";

// ---- 站点详情页现在怎么看。放在外面：列表里点“n 个失败”要带着条件进来
export type Kind = "ok" | "wait" | "bad" | "off" | "check";
export const tab = signal<"groups" | "models">("groups");
export const word = signal("");
export const only = signal<Kind | null>(null);
/** 只看请求这个模型时用到的，别的渠道也算在内。 */
export const model = signal<string | null>(null);
export const opened = signal<ReadonlySet<number>>(new Set());
/** 有搜索或状态筛选时看不到全部先后，不能挪。 */
export const partial = () => !!word().trim() || !!only();
export function reset() { tab.set("groups"); word.set(""); only.set(null); model.set(null); opened.set(new Set()); }
/** 带着条件进一个站点。 */
export function enter(site: number, how: { word?: string; only?: Kind } = {}) {
  reset();
  word.set(how.word ?? "");
  only.set(how.only ?? null);
  go("channels", String(site));
}
