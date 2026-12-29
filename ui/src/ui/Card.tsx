import { t } from "nsh/i18n";
import { Canvas, type JSX, Text, token, View } from "nsh";
import { Icon, type IconName } from "./Icon";
import { SIZE, SOLID } from "./tokens";

/** 一块内容。note 是跟着标题的一句小字，actions 在最右边。 */
export function Card(props: { title?: string; note?: string; icon?: IconName; actions?: JSX.Element; flush?: boolean; class?: string; children?: JSX.Element }) {
  return (
    <View class={`overflow-hidden rounded-lg border border-border bg-card ${props.class ?? ""}`}>
      <If when={props.title}>
        <View class={`flex-row flex-wrap content-center items-center border-b border-line ${SIZE.cardTitle}`}>
          <If when={props.icon}>{(name) => <Icon name={name()} tone="muted" />}</If>
          <Text role="header" accessibilityLevel={2} class={`truncate min-w-0 ${props.note ? "shrink-0" : "flex-1"} text-sm font-semibold text-card-foreground`}>{props.title}</Text>
          <If when={props.note}><Text class="truncate min-w-0 flex-1 text-xs text-muted-foreground">{props.note}</Text></If>
          {props.actions}
        </View>
      </If>
      <View class={props.flush ? "min-h-0 flex-1" : "grow gap-3 p-4"}>{props.children}</View>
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
  const list = () => props.recent.slice(-12);
  return (
    <Canvas class="h-3.5 w-17.5" role="image" accessibilityLabel={t("ui.recent", { n: list().length, failed: list().filter((ok) => !ok).length })} draw={(cx, { height }) => {
      const blank = 12 - list().length;
      for (let at = 0; at < 12; at++) {
        cx.fillStyle = token(at < blank ? "track" : list()[at - blank] ? "dot-ok" : "dot-bad");
        cx.fillRect(at * 6, 0, 4, height);
      }
    }} />
  );
}
