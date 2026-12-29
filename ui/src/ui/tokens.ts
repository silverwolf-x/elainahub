// 语义颜色和动效的唯一出处。颜色值在 theme.json，页面只写 tone，不写颜色。

/** 颜色的意思。brand 是强调色，其余只表示状态、缓存档位和接口。 */
export type Tone =
  | "default" | "muted" | "faint" | "brand" | "red" | "yellow" | "blue" | "green" | "purple"
  | "chat" | "responses" | "messages" | "gemini" | "inverse" | "tip";

/** 文字颜色。 */
export const TEXT: Record<Tone, string> = {
  default: "text-foreground", muted: "text-muted-foreground", faint: "text-faint", brand: "text-brand",
  red: "text-destructive", yellow: "text-warning", blue: "text-info", green: "text-success", purple: "text-special",
  chat: "text-chat", responses: "text-responses", messages: "text-messages", gemini: "text-gemini",
  inverse: "text-primary-foreground", tip: "text-tip-foreground",
};

/** 图标颜色。 */
export const TINT: Record<Tone, string> = {
  default: "tint-foreground", muted: "tint-muted-foreground", faint: "tint-faint", brand: "tint-brand",
  red: "tint-destructive", yellow: "tint-warning", blue: "tint-info", green: "tint-success", purple: "tint-special",
  chat: "tint-chat", responses: "tint-responses", messages: "tint-messages", gemini: "tint-gemini",
  inverse: "tint-primary-foreground", tip: "tint-tip-foreground",
};

/** 药丸的颜色：接口四色、推理强度由冷到暖五档，WS 紫、流式蓝，其余类别用灰，黄只给要注意的。 */
export const PILL = {
  default: { box: "bg-secondary", text: "text-secondary-foreground" },
  chat: { box: "bg-chat-soft", text: "text-chat" },
  responses: { box: "bg-responses-soft", text: "text-responses" },
  messages: { box: "bg-messages-soft", text: "text-messages" },
  gemini: { box: "bg-gemini-soft", text: "text-gemini" },
  effortLow: { box: "bg-effort-low-soft", text: "text-effort-low" },
  effortMid: { box: "bg-effort-mid-soft", text: "text-effort-mid" },
  effortHigh: { box: "bg-effort-high-soft", text: "text-effort-high" },
  effortXhigh: { box: "bg-effort-xhigh-soft", text: "text-effort-xhigh" },
  effortMax: { box: "bg-effort-max-soft", text: "text-effort-max" },
  yellow: { box: "bg-warning-soft", text: "text-warning" },
  red: { box: "bg-destructive-soft", text: "text-destructive" },
  purple: { box: "bg-special-soft", text: "text-special" },
  blue: { box: "bg-info-soft", text: "text-info" },
};
export type PillTone = keyof typeof PILL;

/** 尺寸表。每种东西只有这一份，控件里不另写高度、圆角、左右空。 */
export const SIZE = {
  pill: "h-4.5 rounded-full px-1.75",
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

/** List 做的表里一列的宽度，和 DataTable 一个分法：width 是内容要多宽，多出来的按份数分，和宽度无关。表头和行都用它。给了 shrink 的列放不下时能缩。 */
export const share = (width: number, grow = 1, shrink = 0) => ({ flexBasis: width, flexGrow: grow, flexShrink: shrink, minWidth: 0 });
/** 估一段字多宽（NSH 没有给应用用的测量函数）：中日韩 14，其他 7.5。偏宽。 */
export const textWidth = (text: string) => [...text].reduce((sum, one) => sum + (one.charCodeAt(0) > 0x2e7f ? 14 : 7.5), 0);

/** 实心颜色，画进度条和小格。 */
export const SOLID: Record<"default" | "red" | "yellow" | "blue" | "green", string> = {
  default: "bg-edge", red: "bg-destructive", yellow: "bg-warning", blue: "bg-info", green: "bg-success",
};

/** 悬停底色：120 毫秒。 */
export const WASH = "transition-colors duration-[120ms] ease-out";
/** 按下：整个控件缩一点，减少动效时不缩。 */
export const PRESS = "transition duration-[120ms] ease-out active:scale-[0.97] motion-reduce:active:scale-100";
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
