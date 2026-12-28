import { t } from "nsh/i18n";
import { Text, View } from "nsh";
import { type AmountKind, parts } from "../text";
import { TEXT, type Tone } from "./tokens";

/** 14 号字里一个数字的宽，小数点约 3 点。 */
export const CELL = 7.6;
const FRAC: Record<AmountKind, number> = { money: 2, price: 4, tokens: 1, count: 0, time: 2, percent: 1, ratio: 2, speed: 0 };

/** 一组数里整数部分最多几个字，交给 Amount 的 int，同一列就对得齐。 */
export function widest(kind: AmountKind, values: (number | null | undefined)[], digits?: number) {
  let most = 1;
  for (const value of values) if (value != null) most = Math.max(most, parts(kind, value, digits).int.length);
  return most;
}

/** 竖着对齐的数字：符号、整数、小数、单位各占固定宽度。没有值画一条短线，不写 0。 */
export function Amount(props: { kind: AmountKind; value: number | null | undefined; int?: number; digits?: number; tone?: Tone; strong?: boolean }) {
  const digits = () => props.digits ?? FRAC[props.kind];
  const now = () => (props.value == null ? null : parts(props.kind, props.value, digits()));
  const signed = () => props.kind === "money" || props.kind === "price" || props.kind === "ratio";
  const suffixed = () => props.kind === "tokens" || props.kind === "time" || props.kind === "percent";
  const ink = () => `text-sm tabular-nums ${props.strong ? "font-semibold" : ""} ${TEXT[props.tone ?? "default"]}`;
  const label = () => { const n = now(); return n ? n.sign + n.int + n.frac + n.unit : t("ui.no_data"); };
  return (
    <View role="image" accessibilityLabel={label()} class="shrink-0 flex-row items-center justify-end">
      <If when={signed()}><Text class="truncate w-4 text-right text-sm text-muted-foreground">{now()?.sign ?? ""}</Text></If>
      <Text class={`truncate text-right ${ink()}`} style={{ width: Math.ceil(Math.max(props.int ?? 1, now()?.int.length ?? 1) * CELL) + 1 }}>{now()?.int ?? "–"}</Text>
      <If when={digits() > 0}><Text class={`truncate ${ink()}`} style={{ width: Math.ceil(digits() * CELL + 4) }}>{now()?.frac ?? ""}</Text></If>
      <If when={suffixed()}><Text class="truncate w-3.5 text-sm text-muted-foreground">{now()?.unit ?? ""}</Text></If>
      <If when={props.kind === "speed"}><Text class="truncate w-6.5 pl-0.5 text-xs text-muted-foreground">{now()?.unit ?? ""}</Text></If>
    </View>
  );
}
