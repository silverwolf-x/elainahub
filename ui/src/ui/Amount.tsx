import { t } from "nsh/i18n";
import { Text, View } from "nsh";
import { type AmountKind, parts } from "../text";
import { TEXT, type Tone } from "./tokens";

/** 靠右的数字，符号和单位淡一点。小数位数和单位的宽度固定，同一列的小数点就在一条竖线上。没有值画一条短线，不写 0。 */
export function Amount(props: { kind: AmountKind; value: number | null | undefined; digits?: number; tone?: Tone; strong?: boolean; flush?: boolean }) {
  const now = () => (props.value == null ? null : parts(props.kind, props.value, props.digits));
  const label = () => { const n = now(); return n ? n.sign + n.int + n.frac + n.unit : t("ui.no_data"); };
  return (
    <View role="image" accessibilityLabel={label()} class="shrink-0 flex-row items-baseline justify-end">
      <Text class={`text-right text-sm tabular-nums ${props.strong ? "font-semibold" : ""} ${TEXT[now() ? props.tone ?? "default" : "faint"]}`}>
        <If when={now()?.sign}><Text class="font-normal text-muted-foreground">{now()!.sign}</Text></If>{now() ? now()!.int + now()!.frac : "–"}
      </Text>
      <If when={now()?.unit}><Text class={`text-sm text-muted-foreground ${props.kind === "tokens" ? (props.flush ? "" : "w-3.5") : "pl-0.5 text-right"}`}>{now()?.unit ?? ""}</Text></If>
    </View>
  );
}
