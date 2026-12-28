import { type JSX, View } from "nsh";
import { Button as Base, Tooltip } from "nsh/base";
import { PRESS, RING } from "./tokens";

/** 图上能点的一块：悬停出提示框，里面的数字和表里同一种写法。 */
export function ChartPress(props: { label: string; tip: () => JSX.Element; onPress: () => void; class?: string; children?: JSX.Element }) {
  const box = () => (
    <Tooltip delay={80} class="rounded-lg border border-border bg-popover px-2.5 py-2 shadow-lg">
      <View class="min-w-40 gap-0.5">{props.tip()}</View>
    </Tooltip>
  );
  return (
    <Base accessibilityLabel={props.label} tooltip={box()} onPress={() => props.onPress()} class={`hover:bg-accent ${PRESS} ${RING} ${props.class ?? ""}`}>
      {props.children}
    </Base>
  );
}
