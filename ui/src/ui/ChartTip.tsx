import type { JSX } from "nsh";
import { Button as Base } from "nsh/base";
import { detailTip } from "./Tip";
import { PRESS, RING } from "./tokens";

/** 图上能点的一块：悬停出提示框，里面的数字和表里同一种写法。width 是占一行的几成。 */
export function ChartPress(props: { label: string; tip: () => JSX.Element; onPress: () => void; class?: string; width?: number; children?: JSX.Element }) {
  return (
    <Base accessibilityLabel={props.label} tooltip={detailTip(props.tip, 80)} onPress={() => props.onPress()} class={`hover:bg-accent ${PRESS} ${RING} ${props.class ?? ""}`} style={props.width === undefined ? {} : { width: `${props.width * 100}%` }}>
      {props.children}
    </Base>
  );
}
