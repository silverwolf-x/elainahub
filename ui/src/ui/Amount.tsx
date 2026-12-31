import { t } from "nsh/i18n";
import { Text, View } from "nsh";
import { type AmountKind, parts } from "../text";
import { TEXT, type Tone } from "./tokens";

/** 靠右的数字，符号和单位淡一点。右边缘贴着格子的边；小数位数固定，单位一样的小数点在一条竖线上。没有值画一条短线，不写 0。 */
export function Amount(props: { kind: AmountKind; value: number | null | undefined; digits?: number; tone?: Tone; strong?: boolean; approx?: boolean; unitWidth?: number }) {
  const now = () => (props.value == null ? null : parts(props.kind, props.value, props.digits));
  const label = () => {
    const n = now();
    if (!n) return t("ui.no_data");
    const value = n.sign + n.int + n.frac + n.unit;
    return props.approx ? t("ui.about", { value }) : value;
  };
  return (
    <View role="image" accessibilityLabel={label()} class="shrink-0 flex-row items-baseline justify-end">
      <Text class={`text-right text-sm tabular-nums ${props.strong ? "font-semibold" : ""} ${TEXT[now() ? props.tone ?? "default" : "faint"]}`}>
        <If when={now() && props.approx}><Text class="font-normal text-muted-foreground">≈</Text></If><If when={now()?.sign}><Text class="font-normal text-muted-foreground">{now()!.sign}</Text></If>{now() ? now()!.int + now()!.frac : "–"}
      </Text>
      <If when={now() && (now()!.unit || props.unitWidth)}><Text style={{ width: props.unitWidth }} class={`text-sm text-muted-foreground ${props.kind === "tokens" ? "" : "pl-0.5"}`}>{now()?.unit ?? ""}</Text></If>
    </View>
  );
}
