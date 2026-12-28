// 请求页的列宽和窄控件的宽度。页面不自己写尺寸。
import { SIZE } from "./tokens";

export const REQUEST_COLUMN = { time: 92, session: 72, channel: 108, model: 128, effort: 60, protocol: 116, tokens: 150, rate: 60, cost: 82, dur: 142, head: 28 };
/** 放在格子里、不走 pills 的药丸，也向外挂出左右空。 */
export const PILL_HANG = SIZE.pillHangStart;
export const REQUEST_SIZE = {
  search: "w-40",
  searchNarrow: "w-full",
  filter: "min-w-30 max-w-40 flex-1",
  filterNarrow: "w-[31%]",
  /** 客户端只露图标。 */
  clientIcon: "w-4 shrink-0 overflow-hidden",
  /** 用时格左半：定宽，右半的首字和流式药丸才不会被大数字挤歪。 */
  timed: "w-17 shrink-0",
};
