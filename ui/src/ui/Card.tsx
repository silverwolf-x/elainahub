import { type JSX, Text, View } from "nsh";
import { Icon, type IconName } from "./Icon";
import { SIZE, SOLID } from "./tokens";

/** 一块内容。actions 在标题右边。 */
export function Card(props: { title?: string; icon?: IconName; actions?: JSX.Element; flush?: boolean; class?: string; children?: JSX.Element }) {
  return (
    <View class={`overflow-hidden rounded-lg border border-border bg-card ${props.class ?? ""}`}>
      <If when={props.title}>
        <View class={`flex-row flex-wrap content-center items-center border-b border-line ${SIZE.cardTitle}`}>
          <If when={props.icon}>{(name) => <Icon name={name()} tone="muted" />}</If>
          <Text role="header" accessibilityLevel={2} class="truncate min-w-0 flex-1 text-sm font-semibold text-card-foreground">{props.title}</Text>
          {props.actions}
        </View>
      </If>
      <View class={props.flush ? "min-h-0 flex-1" : "gap-3 p-4"}>{props.children}</View>
    </View>
  );
}

/** 一个大数字和它的名字。 */
export function Stat(props: { label: string; value: string; icon?: IconName; note?: string }) {
  return (
    <View class="min-w-36 flex-1 gap-0.5 rounded-lg border border-border bg-card px-4 py-3">
      <View class="flex-row items-center gap-1.5">
        <If when={props.icon}>{(name) => <Icon name={name()} size="sm" tone="muted" />}</If>
        <Text class="text-xs text-muted-foreground">{props.label}</Text>
      </View>
      <Text class="truncate text-xl font-semibold tabular-nums text-foreground">{props.value}</Text>
      <If when={props.note}><Text class="text-xs text-muted-foreground">{props.note}</Text></If>
    </View>
  );
}

/** 没有内容时：图标、一句话、能做什么。 */
export function Empty(props: { icon?: IconName; title: string; text?: string; children?: JSX.Element }) {
  return (
    <View class="items-center gap-2 px-6 py-14">
      <View class="size-11 items-center justify-center rounded-lg bg-muted"><Icon name={props.icon ?? "search"} tone="muted" /></View>
      <Text class="text-center text-sm font-semibold text-foreground">{props.title}</Text>
      <If when={props.text}><Text class="max-w-96 text-center text-sm text-muted-foreground">{props.text}</Text></If>
      {props.children}
    </View>
  );
}

/** 用了多少，0 到 1。 */
export function Bar(props: { value: number; label: string; tone?: keyof typeof SOLID }) {
  const share = () => Math.max(0, Math.min(1, props.value));
  return (
    <View role="progressbar" accessibilityLabel={props.label} accessibilityValue={{ min: 0, max: 100, now: Math.round(share() * 100) }} class="h-1 min-w-0 flex-1 overflow-hidden rounded-full bg-track">
      <View class={`h-full rounded-full ${SOLID[props.tone ?? "default"]}`} style={{ width: `${share() * 100}%` }} />
    </View>
  );
}

/** 最近十二次的成败，不足的留空格，总是十二格。 */
export function Dots(props: { recent: boolean[] }) {
  const cells = () => Array.from({ length: 12 }, (_, at) => props.recent.slice(-12)[at - 12 + Math.min(12, props.recent.length)]);
  return (
    <View role="image" accessibilityLabel={`最近 ${Math.min(12, props.recent.length)} 次，失败 ${props.recent.slice(-12).filter((ok) => !ok).length} 次`} class="flex-row gap-0.5">
      <Each of={cells()} key={(_, at) => at}>
        {(ok) => <View class={`h-3.5 w-1 rounded-full ${ok() === undefined ? "bg-track" : ok() ? "bg-dot-ok" : "bg-dot-bad"}`} />}
      </Each>
    </View>
  );
}
