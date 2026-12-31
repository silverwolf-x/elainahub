// 时间范围。看板、请求页、渠道页和托盘面板用同一份，“今天”在哪儿都是同一段。
import { t } from "nsh/i18n";

export type Range = "today" | "week" | "month" | "all";
export const RANGES = [{ value: "today" as const, get text() { return t("common.today"); } }, { value: "week" as const, get text() { return t("common.week"); } }, { value: "month" as const, get text() { return t("common.month"); } }, { value: "all" as const, get text() { return t("common.all"); } }];
const DAYS: Record<Range, number> = { today: 1, week: 7, month: 30, all: 0 };

export const HOUR = 3600000;
export const midnight = (at = Date.now()) => new Date(at).setHours(0, 0, 0, 0);
/** 用日历加减，夏令时那天也落在零点。 */
export const shift = (at: number, days: number) => { const day = new Date(at); day.setDate(day.getDate() + days); return day.getTime(); };
/** 从哪一刻到哪一刻（不含），都是本地零点；prev 是前面同样长的一段从哪开始。“全部”从 0 起，没有前一段。 */
export function span(range: Range) {
  const to = shift(midnight(), 1);
  const days = DAYS[range];
  return days ? { from: shift(to, -days), to, prev: shift(to, -2 * days) } : { from: 0, to, prev: null };
}
