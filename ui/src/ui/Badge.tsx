import { t } from "nsh/i18n";
import { computed, Text, View } from "nsh";
import { Button as Base, Toggle } from "nsh/base";
import { BRANDS } from "./brands";
import { BrandMark, type BrandName, Icon, type IconName } from "./Icon";
import { tip } from "./Tip";
import { PILL, type PillTone, PRESS, RING, SIZE, TEXT, textWidth, type Tone } from "./tokens";

export interface PillSpec { text: string; tone?: PillTone; tip?: string }

/** 药丸，全站只有这一种，只表示类别。状态用 StateMark，数量用图标加数字。按内容定宽。 */
export function Pill(props: PillSpec) {
  const look = () => PILL[props.tone ?? "default"];
  return (
    <View testID="pill" tooltip={tip(props.tip)} class={`shrink-0 flex-row items-center self-start ${SIZE.pill} ${look().box}`}>
      <Text class={`truncate text-xs ${look().text}`}>{props.text}</Text>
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

/** 正在用的一个条件，点一下去掉。 */
export function FilterTag(props: { name: string; value: string; onRemove: () => void }) {
  const text = () => t("common.pair", { name: props.name, value: props.value });
  return (
    <Base accessibilityLabel={t("ui.clear_of", { name: text() })} tooltip={tip(t("ui.clear_of", { name: text() }))} onPress={() => props.onRemove()}
      class={`max-w-full flex-row items-center border border-brand-line bg-brand-soft hover:border-brand ${SIZE.buttonSmall} ${PRESS} ${RING}`}>
      <Text class="truncate min-w-0 shrink text-xs text-brand">{text()}</Text><Icon name="close" size="xs" tone="brand" />
    </Base>
  );
}

/** 带图标的状态文字，不带底色。 */
export function StateMark(props: { text: string; icon: IconName; tone: Tone; tip?: string; shrink?: boolean }) {
  return (
    <View tooltip={tip(props.tip)} class={`${props.shrink ? "min-w-0 shrink" : "shrink-0"} flex-row items-center gap-1`}>
      <Icon name={props.icon} size="sm" tone={props.tone} />
      <Text class={`min-w-0 truncate text-sm font-semibold ${TEXT[props.tone]}`}>{props.text}</Text>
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
const VENDOR: Record<Protocol, PillTone> = { chat: "openai", responses: "openai", messages: "anthropic", gemini: "google" };
export const protocolPill = (id: Protocol): PillSpec => ({ text: FACES.find((one) => one.id === id)?.full ?? id, tone: VENDOR[id] });
export function ProtocolPill(props: { protocol: Protocol; brief?: boolean }) {
  const spec = () => protocolPill(props.protocol);
  const brief = () => (props.brief ? FACES.find((one) => one.id === props.protocol)?.text : undefined);
  return <Pill text={brief() ?? spec().text} tip={brief() && spec().text} tone={spec().tone} />;
}

/** 一排接口药丸多宽：每个是字加左右各 7，间隔 4。 */
export const protocolsWidth = (list: Protocol[], ws?: boolean, compact?: boolean) =>
  [...FACES.filter((one) => list.includes(one.id)).map((one) => (compact ? one.short : one.text)), ...(ws && list.includes("responses") ? ["WS"] : [])].reduce((sum, text) => sum + textWidth(text) + 18, 0);
/** 有哪几种接口就从左往右排哪几种。ws 是 Responses 走 WebSocket，写成旁边的一个 WS 药丸。 */
export function Protocols(props: { list: Protocol[]; ws?: boolean; compact?: boolean }) {
  return (
    <View accessibilityLabel={t("ui.protocols")} class="flex-row items-center gap-1">
      <Each of={FACES.filter((one) => props.list.includes(one.id))} key={(one) => one.id}>
        {(one) => (
          <View class="flex-row items-center gap-1">
            <Pill text={props.compact ? one().short : one().text} tone={VENDOR[one().id]} tip={one().full} />
            <If when={props.ws && one().id === "responses"}><Pill {...transportPill("ws")} /></If>
          </View>
        )}
      </Each>
    </View>
  );
}

export type Transport = "ws" | "stream" | "sync";
/** 传输方式的药丸，三选一。WS 只指网关到上游这一段。 */
export const transportPill = (kind: Transport): PillSpec => (kind === "ws" ? { text: "WS", tone: "openai", tip: t("ui.over_ws") } : kind === "stream" ? { text: t("ui.stream") } : { text: t("ui.sync") });

const EFFORT: Record<string, PillTone> = { minimal: "effortLow", low: "effortLow", medium: "effortMedium", high: "effortHigh", xhigh: "effortXhigh", max: "effortMax" };
/** 推理强度的药丸：一个紫色，越高越深；none 和认不出的是灰。表格的 pills 直接用它。 */
export const effortPill = (effort: string): PillSpec => ({ text: effort, tone: EFFORT[effort], tip: t("ui.effort") });

const CLIENTS: Record<string, BrandName> = {
  "codex-tui": "codex", codex_exec: "codex", "codex-cli": "codex", "claude-cli": "claudecode", "claude-code": "claudecode",
  "cherry-studio": "cherrystudio", "open-webui": "openwebui",
};
const TILE = {
  sm: { box: "size-4 rounded-sm", mark: "size-3", text: "text-xs", icon: "xs" },
  md: { box: "size-4.5 rounded-sm", mark: "size-3.25", text: "text-xs", icon: "sm" },
  lg: { box: "size-8.5 rounded-lg", mark: "size-5.75", text: "text-base", icon: "lg" },
} as const;
/** 不是哪家公司的两种渠道。 */
const GLYPH = new Map<string, IconName>([["site", "site"], ["custom", "address"]]);

export const isBrand = (name: string): name is BrandName => Object.hasOwn(BRANDS, name);
export const brandTitle = (name: string) => (isBrand(name) ? BRANDS[name].title : name === "site" ? t("ui.site") : name);

const FAMILY: [RegExp, BrandName][] = [[/claude/, "anthropic"], [/gpt|^o\d|codex/, "openai"], [/gemini/, "gemini"], [/deepseek/, "deepseek"], [/kimi|moonshot/, "kimi"], [/glm|zhipu/, "zhipu"], [/qwen/, "qwen"], [/grok/, "xai"], [/minimax/, "minimax"], [/doubao/, "doubao"]];
/** 模型是哪家的，认不出就原样还回来。 */
export const modelBrand = (model: string): string => { const name = model.toLowerCase(); return FAMILY.find(([test]) => test.test(name))?.[1] ?? model; };
/** 这些模型是哪几家的，模型多的在前，一样多的照 FAMILY 的次序，认不出的不算。O(模型数)。 */
export function modelBrands(models: string[]) {
  const count = new Map<string, number>(FAMILY.map(([, name]) => [name, 0]));
  for (const name of models.map(modelBrand)) if (count.has(name)) count.set(name, count.get(name)! + 1);
  return [...count].filter(([, n]) => n).sort((a, b) => b[1] - a[1]).map(([name]) => name);
}

/** 品牌方块。认不出的用名字的第一个字，中转站和自定义渠道画图标。plain 是外面已经写了名字，自己不再说。 */
export function Brand(props: { name: string; title?: string; size?: keyof typeof TILE; plain?: boolean }) {
  const size = () => TILE[props.size ?? "md"];
  const known = () => (isBrand(props.name) ? props.name : undefined);
  const label = () => props.title ?? brandTitle(props.name);
  return (
    <View role={props.plain ? undefined : "image"} accessibilityLabel={props.plain ? undefined : label()} tooltip={tip(props.plain ? undefined : label())} class={`shrink-0 items-center justify-center border border-border bg-card ${size().box}`}>
      <If when={known()} else={
        <If when={GLYPH.get(props.name)} else={<Text class={`font-semibold text-muted-foreground ${size().text}`}>{(label() || "?").slice(0, 1)}</Text>}>
          {(name) => <Icon name={name()} size={size().icon} tone="muted" />}
        </If>
      }>
        {(name) => <BrandMark name={name()} class={size().mark} />}
      </If>
    </View>
  );
}

/** 可能混着几家的图标：最多并排两个，其余写 +N，悬停和读屏有全部名字。 */
export function Brands(props: { names: string[]; size?: "sm" | "md" }) {
  const names = computed(() => props.names);
  const all = () => names().map(brandTitle).join(", ");
  return (
    <If when={names().length > 1} else={<Brand name={names()[0] ?? "site"} size={props.size} />}>
      <View role="image" accessibilityLabel={all()} tooltip={tip(all())} class="shrink-0 flex-row items-center gap-0.5">
        <Each of={names().slice(0, 2)} key={(name) => name}>{(name) => <Brand plain name={name()} size={props.size} />}</Each>
        <If when={names().length > 2}><Text class="text-xs tabular-nums text-muted-foreground">{`+${names().length - 2}`}</Text></If>
      </View>
    </If>
  );
}

/** 名字要上下对齐的表里分两处放：名字前只放第一家，悬停和读屏有全部名字。 */
export const BrandLead = (props: { names: string[] }) => <Brand name={props.names[0] ?? "site"} title={props.names.map(brandTitle).join(", ") || undefined} />;
/** 其余几家放在名字后面，放不下就从后往前省。开头那个空格子占住第一行，放不下的图标都折到看不见的下一行，不会剩半个。 */
export function BrandRest(props: { names: string[] }) {
  const rest = computed(() => props.names.slice(1));
  return (
    <If when={rest().length}>
      <View tooltip={tip(props.names.map(brandTitle).join(", "))} class="-ml-1 h-4.5 min-w-0 shrink-1000 flex-row flex-wrap gap-x-1 overflow-hidden">
        <View class="h-4.5 w-0" />
        <Each of={rest()} key={(name) => name}>{(name) => <Brand plain name={name()} />}</Each>
      </View>
    </If>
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
