// 语义颜色和动效的唯一出处。颜色值在 theme.json，页面只写 tone，不写颜色。
import { OffscreenCanvas } from "nsh";

/** 颜色的意思。brand 是强调色，其余只表示状态和缓存档位。 */
export type Tone =
  | "default" | "muted" | "faint" | "brand" | "red" | "yellow" | "blue" | "green"
  | "inverse" | "tip";

/** 文字颜色。 */
export const TEXT: Record<Tone, string> = {
  default: "text-foreground", muted: "text-muted-foreground", faint: "text-faint", brand: "text-brand",
  red: "text-destructive", yellow: "text-warning", blue: "text-info", green: "text-success",
  inverse: "text-primary-foreground", tip: "text-tip-foreground",
};

/** 图标颜色。 */
export const TINT: Record<Tone, string> = {
  default: "tint-foreground", muted: "tint-muted-foreground", faint: "tint-faint", brand: "tint-brand",
  red: "tint-destructive", yellow: "tint-warning", blue: "tint-info", green: "tint-success",
  inverse: "tint-primary-foreground", tip: "tint-tip-foreground",
};

/** 药丸的颜色：接口按提出方的主题色，推理强度一个紫色由浅到深，其余类别用灰，黄只给要注意的。 */
export const PILL = {
  default: { box: "bg-secondary", text: "text-secondary-foreground" },
  anthropic: { box: "bg-anthropic-soft", text: "text-anthropic" },
  openai: { box: "bg-openai-soft", text: "text-openai" },
  openaiStrong: { box: "bg-openai-strong-soft", text: "text-openai-strong" },
  google: { box: "bg-google-soft", text: "text-google" },
  effortLow: { box: "bg-effort-low-soft", text: "text-effort-low" },
  effortMedium: { box: "bg-effort-medium-soft", text: "text-effort-medium" },
  effortHigh: { box: "bg-effort-high-soft", text: "text-effort-high" },
  effortXhigh: { box: "bg-effort-xhigh-soft", text: "text-effort-xhigh" },
  effortMax: { box: "bg-effort-max-soft", text: "text-effort-max" },
  yellow: { box: "bg-notice-soft", text: "text-notice" },
  red: { box: "bg-destructive-soft", text: "text-destructive" },
};
export type PillTone = keyof typeof PILL;

/** 尺寸表。每种东西只有这一份，控件里不另写高度、圆角、左右空。 */
export const SIZE = {
  pill: "h-4.5 rounded-full px-1.75",
  /** 接口药丸一个位置的宽，和 FACES_WIDTH 一起改。 */
  pillSlot: "w-10.5 justify-center",
  /** 药丸向外挂出的距离，等于它的左右空。 */
  pillHangStart: "-ml-1.75",
  pillHangEnd: "-mr-1.75",
  button: "h-8 rounded-(--radius) px-3 gap-1.5",
  buttonSmall: "h-6.5 rounded-md px-2.5 gap-1.5",
  iconButton: "size-8 rounded-(--radius)",
  iconButtonSmall: "size-6.5 rounded-md",
  /** 输入框、下拉和筛选框。 */
  field: "h-8 rounded-(--radius) px-2.5 gap-1.75",
  fieldTall: "min-h-24 rounded-(--radius) px-2.5 py-2 gap-1.75",
  cardTitle: "min-h-11 px-4 py-1 gap-2",
};

/** 四个接口药丸占多宽：每个 42，间隔 4，减去向外挂出的 7。 */
export const FACES_WIDTH = 173;
/** List 做的表里一列的宽度，和 DataTable 一个分法：width 是内容要多宽，多出来的按份数分，和宽度无关。表头和行都用它。给了 shrink 的列放不下时能缩。 */
export const share = (width: number, grow = 1, shrink = 0) => ({ flexBasis: width, flexGrow: grow, flexShrink: shrink, minWidth: 0 });
const pen = new OffscreenCanvas(1, 1).getContext("2d");
const widths = new Map<string, number>();
/** 量一段字多宽，量过的记住。留 2 的余地。 */
export function widthOf(text: string, size: 12 | 14) {
  const key = `${size} ${text}`;
  let width = widths.get(key);
  if (width === undefined) { pen.font = `${size}px system-ui`; widths.set(key, width = Math.ceil(pen.measureText(text).width) + 2); }
  return width;
}
/** 粗估一段字多宽，列宽有余地的地方用：中日韩 14，其他 7.5。偏宽。 */
export const textWidth = (text: string) => [...text].reduce((sum, one) => sum + (one.charCodeAt(0) > 0x2e7f ? 14 : 7.5), 0);

/** 实心颜色，画进度条和小格。 */
export const SOLID: Record<"default" | "red" | "yellow" | "blue" | "green", string> = {
  default: "bg-edge", red: "bg-destructive", yellow: "bg-warning", blue: "bg-info", green: "bg-success",
};

/** 悬停底色：120 毫秒。 */
export const WASH = "transition-colors duration-[120ms] ease-out";
/** 按下：整个控件缩一点，减少动效时不缩。 */
export const PRESS = "transition duration-[120ms] ease-out active:scale-[0.97] motion-reduce:active:scale-100";
/** 横条跟着数字变：满宽的条往左平移，露出多少就是多长。宽和高 NSH 不做过渡。240 毫秒，减少动效时直接到位。 */
export const GROW = "w-full transition-transform duration-[240ms] ease-in-out motion-reduce:transition-none";
/** 键盘焦点圈，画在边框外。 */
export const RING = "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring";
/** 分段控件里的一段。 */
export const SEGMENT = "group h-full flex-row items-center justify-center gap-1.5 rounded-sm px-3";
/** 弹出层共用的外观和进出场：从触发处长出来，离开更快。 */
export const POPUP = "rounded-lg border border-border bg-popover shadow-xl transition duration-[140ms] ease-out";
export const POPUP_START = "opacity-0 scale-[0.97]";
export const POPUP_END = "opacity-0";
/** 菜单和下拉的一行。 */
export const OPTION = "group min-h-8 flex-row items-center gap-2 rounded-md px-2.5 text-sm text-popover-foreground focus:bg-accent hover:bg-accent active:bg-muted disabled:opacity-50";
