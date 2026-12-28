import { Text, View } from "nsh";
import { Toggle } from "nsh/base";
import { BRANDS } from "./brands";
import { BrandMark, type BrandName, Icon, type IconName } from "./Icon";
import { tip } from "./Tip";
import { PILL, type PillTone, PRESS, RING, SIZE, TEXT, type Tone } from "./tokens";

export interface PillSpec { text: string; tone?: PillTone; tip?: string }

/** 药丸，全站只有这一种，只表示类别。状态用 StateMark，数量用图标加数字。按内容定宽。 */
export function Pill(props: PillSpec) {
  const look = () => PILL[props.tone ?? "default"];
  return (
    <View testID="pill" tooltip={tip(props.tip)} class={`shrink-0 flex-row items-center self-start ${SIZE.pill} ${look().box}`}>
      <Text class={`truncate text-xs font-medium ${look().text}`}>{props.text}</Text>
    </View>
  );
}

/** 筛选条里的一个开关：按下就筛，再按取消。 */
export function FilterChip(props: { text: string; on: boolean; icon?: IconName; count?: number; onChange: (on: boolean) => void }) {
  return (
    <Toggle pressed={props.on} accessibilityLabel={props.text} onChange={({ pressed }) => props.onChange(pressed)}
      class={`shrink-0 flex-row items-center ${SIZE.field} border border-border bg-card hover:border-edge hover:bg-accent aria-pressed:border-brand aria-pressed:bg-brand-soft ${PRESS} ${RING}`}>
      <If when={props.icon}>{(name) => <Icon name={name()} size="sm" tone={props.on ? "brand" : "muted"} />}</If>
      <Text class={`text-sm ${props.on ? "text-brand" : "text-foreground"}`}>{props.text}</Text>
      <If when={props.count !== undefined}><Text class="text-xs tabular-nums text-muted-foreground">{String(props.count)}</Text></If>
    </Toggle>
  );
}

/** 带图标的状态文字，不带底色。 */
export function StateMark(props: { text: string; icon: IconName; tone: Tone; tip?: string }) {
  return (
    <View tooltip={tip(props.tip)} class="shrink-0 flex-row items-center gap-1">
      <Icon name={props.icon} size="sm" tone={props.tone} />
      <Text class={`truncate text-sm font-semibold ${TEXT[props.tone]}`}>{props.text}</Text>
    </View>
  );
}

export type Protocol = "chat" | "responses" | "messages" | "gemini";
const FACES: { id: Protocol; text: string; short: string; full: string }[] = [
  { id: "chat", text: "Chat", short: "Chat", full: "Chat Completions" },
  { id: "responses", text: "Responses", short: "Resp", full: "Responses" },
  { id: "messages", text: "Messages", short: "Msg", full: "Messages" },
  { id: "gemini", text: "Gemini", short: "Gem", full: "Gemini" },
];

/** 接口药丸。表格的 pills 直接用 protocolPill。 */
export const protocolPill = (id: Protocol): PillSpec => ({ text: FACES.find((one) => one.id === id)?.full ?? id, tone: id });
export function ProtocolPill(props: { protocol: Protocol }) {
  const spec = () => protocolPill(props.protocol);
  return <Pill text={spec().text} tone={spec().tone} />;
}

/** 四种接口各占一个固定位置，没有的空着，上下行才对得齐。 */
export function Protocols(props: { list: Protocol[]; compact?: boolean }) {
  const width = (id: Protocol) => (props.compact ? "w-11" : { chat: "w-11", responses: "w-20.5", messages: "w-19.5", gemini: "w-15" }[id]);
  return (
    <View accessibilityLabel="接口" class="flex-row items-center gap-1">
      <Each of={FACES} key={(one) => one.id}>
        {(one) => (
          <View class={width(one().id)}>
            <If when={props.list.includes(one().id)}><Pill text={props.compact ? one().short : one().text} tone={one().id} tip={one().full} /></If>
          </View>
        )}
      </Each>
    </View>
  );
}

const STREAM = { stream: "流式", sync: "非流式", ws: "WS" };
/** 流式、非流式，或接口列里的 WS。 */
export function StreamPill(props: { kind: keyof typeof STREAM }) {
  return <Pill text={STREAM[props.kind]} tip={props.kind === "ws" ? "WebSocket" : undefined} />;
}

const EFFORT: Record<string, PillTone> = { medium: "effortMid", high: "effortHigh", xhigh: "effortXhigh", max: "effortMax" };
/** 思考强度的药丸：由浅到深，字重都一样。表格的 pills 直接用它。 */
export const effortPill = (effort: string): PillSpec => ({ text: effort, tone: EFFORT[effort], tip: "思考强度" });

/** 请求的结果：进行中、取消、状态码。 */
export function StatusMark(props: { state: "run" | "done" | "error" | "cancel"; code: number; error?: string }) {
  const look = () => {
    if (props.state === "run") return { text: "进行中", icon: "spin", tone: "blue" } as const;
    if (props.state === "cancel") return { text: "取消", icon: "cancel", tone: "yellow", tip: "客户端断开" } as const;
    if (props.state === "error" || props.code >= 400) return { text: props.code ? String(props.code) : "失败", icon: "bad", tone: "red", tip: props.error || "失败" } as const;
    return { text: String(props.code), icon: "ok", tone: "green", tip: "成功" } as const;
  };
  return <StateMark text={look().text} icon={look().icon} tone={look().tone} tip={(look() as { tip?: string }).tip} />;
}

const CLIENTS: Record<string, BrandName> = {
  "codex-tui": "codex", codex_exec: "codex", "codex-cli": "codex", "claude-cli": "claudecode", "claude-code": "claudecode",
  "cherry-studio": "cherrystudio", "open-webui": "openwebui",
};
const TILE = {
  sm: { box: "size-4 rounded-sm", mark: "size-3", text: "text-xs" },
  md: { box: "size-4.5 rounded-sm", mark: "size-3.25", text: "text-xs" },
  lg: { box: "size-8.5 rounded-lg", mark: "size-5.75", text: "text-base" },
};

/** 品牌方块。认不出的用名字的第一个字，中转站用站点图标。 */
export function Brand(props: { name: string; title?: string; size?: keyof typeof TILE }) {
  const size = () => TILE[props.size ?? "md"];
  const known = () => (Object.hasOwn(BRANDS, props.name) ? (props.name as BrandName) : undefined);
  const label = () => props.title ?? (known() ? BRANDS[known()!].title : props.name === "site" ? "站点" : props.name);
  return (
    <View role="image" accessibilityLabel={label()} tooltip={tip(label())} class={`shrink-0 items-center justify-center border border-border bg-card ${size().box}`}>
      <If when={known()} else={
        <If when={props.name === "site"} else={<Text class={`font-semibold text-muted-foreground ${size().text}`}>{(label() || "?").slice(0, 1)}</Text>}>
          <Icon name="site" size="sm" />
        </If>
      }>
        {(name) => <BrandMark name={name()} class={size().mark} />}
      </If>
    </View>
  );
}

/** 客户端图标加名字。 */
export function Client(props: { name: string }) {
  return (
    <View class="min-w-0 flex-row items-center gap-1.25">
      <Brand name={CLIENTS[props.name] ?? props.name} title={props.name} size="sm" />
      <Text class="truncate min-w-0 shrink text-xs text-muted-foreground">{props.name}</Text>
    </View>
  );
}
