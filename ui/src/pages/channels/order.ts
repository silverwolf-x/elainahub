import { announce, signal } from "nsh";
import { t } from "nsh/i18n";
import type { Site } from "../../api";
import * as T from "../../text";
import { moveTo } from "../../ui";
import { arrange, byId, channels, groupOf, groupsIn, nameOf, segs, tally } from "./state";

export const order = () => channels().map((one) => one.id);
/** 一批要挪的，照使用的先后。whole 是整段走，站点里面的先后没变，不用改成手动。 */
export interface Load { ids: number[]; whole: boolean }
/** 总顺序里第 slot 个前面（从 0 数），去掉要挪的这些以后是第几位（从 1 数）。 */
export function placeAt(ids: readonly number[], slot: number) {
  const moving = new Set(ids);
  return order().slice(0, slot).filter((id) => !moving.has(id)).length + 1;
}
const called = ({ ids, whole }: Load) => {
  const site = groupOf().get(ids[0])?.site;
  return whole && site ? (ids.length > 1 ? t("channels.groups_of", { name: site.name, n: ids.length }) : site.name) : ids.length > 1 ? tally(ids) : nameOf(byId().get(ids[0])!);
};
/** 放到第 n 位。拖过分组的站点在同一次里改成手动排序。O(渠道数)。 */
export function place(load: Load, n: number) {
  const now = order();
  const next = moveTo(now, load.ids, n);
  if (next.every((id, i) => id === now[i])) return;
  const moving = new Set(load.ids);
  const touched = new Map(load.whole ? [] : load.ids.flatMap((id): [number, Site][] => { const site = groupOf().get(id)?.site; return site ? [[site.id, site]] : []; }));
  // 全部分组一起挪的站点，里面的先后也没变。
  const hand = [...touched.values()].filter((site) => site.order === "ratio" && !groupsIn(site.id).every((one) => moving.has(one.id)));
  const said = { name: called(load), n: next.indexOf(load.ids[0]) + 1 };
  const text = hand.length ? t("channels.moved_manual", { ...said, sites: T.list(hand.map((one) => one.name)) }) : t("channels.moved_to", said);
  arrange(next, text, new Map(hand.map((site) => [site.id, "manual" as const])));
  announce(text);
}
const first = (site: Site) => order().indexOf(groupsIn(site.id)[0].id);
/** 放到本站点最前面的那个分组前面。 */
export const toSiteTop = (id: number, site: Site) => place({ ids: [id], whole: false }, placeAt([id], first(site)));
export const scattered = (site: Site) => segs().filter((one) => one.site?.id === site.id).length > 1;
/** 散开的分组收到 from 那里。 */
export function gather(site: Site, from = first(site)) {
  const ids = groupsIn(site.id).map((one) => one.id);
  place({ ids, whole: true }, placeAt(ids, from));
}
/** 正在问“移到第几位”的那些。 */
export const placing = signal<Load | null>(null);
