import { t } from "nsh/i18n";
import { computed, type JSX, Text, View, windowSize } from "nsh";
import { Amount, ChartPress, Empty } from "../../ui";
import { type Bucket, buckets, days, metric, openDay, show, valueOf } from "./data";

function Tip(props: { row: Bucket }) {
  return (
    <>
      <Text class="text-xs font-semibold text-popover-foreground">{props.row.label}</Text>
      <Line name={t("common.cost")}><Amount kind="money" int={4} value={props.row.cost} /></Line>
      <Line name={t("nav.requests")}><Amount kind="count" int={4} value={props.row.requests} /></Line>
      <Line name={t("common.tokens")}><Amount kind="tokens" int={4} value={props.row.input + props.row.output} /></Line>
      <Each of={[...(props.row.parts ?? [])].sort((a, b) => valueOf(b[1], metric()) - valueOf(a[1], metric())).slice(0, 6)} key={(one) => one[0]}>{(one) => <Line name={one()[0]}><Text class="text-xs tabular-nums text-popover-foreground">{show(valueOf(one()[1], metric()), metric())}</Text></Line>}</Each>
    </>
  );
}
function Line(props: { name: string; children?: JSX.Element }) {
  return <View class="flex-row items-center justify-between gap-4"><Text class="text-xs text-muted-foreground">{props.name}</Text>{props.children}</View>;
}

/** 前 4 个模型各一色，剩下的并成“其他”。 */
const LAYERS = ["bg-info", "bg-success", "bg-special", "bg-primary", "bg-faint"];
const leaders = computed(() => {
  const sum = new Map<string, number>();
  for (const one of buckets()) for (const [name, part] of one.parts ?? []) sum.set(name, (sum.get(name) ?? 0) + valueOf(part, metric()));
  return [...sum].filter((one) => one[1] > 0).sort((a, b) => b[1] - a[1]).slice(0, 4).map((one) => one[0]);
});
/** 从上到下：其他在顶上，花得最多的在底下。 */
function layers(row: Bucket) {
  const list = leaders().map((name, at) => { const part = row.parts?.get(name); return { at, value: part ? valueOf(part, metric()) : 0 }; });
  const rest = Math.max(0, list.reduce((left, one) => left - one.value, valueOf(row, metric())));
  return [{ at: LAYERS.length - 1, value: rest }, ...list.reverse()];
}

/** 趋势柱，按模型分层。画面 O(柱数)。 */
export function Trend() {
  const peak = () => Math.max(1e-9, ...buckets().map((one) => valueOf(one, metric())));
  // 手机上只放得下 4 个日期。
  const every = () => Math.max(1, Math.ceil(buckets().length / (windowSize().width < 760 ? 4 : 7)));
  return (
    <If when={buckets().some((one) => valueOf(one, metric()) > 0)} else={<Empty icon="board" title={metric() === "cost" ? t("board.no_cost") : t("common.no_requests_in_range")} />}>
    <View class="min-h-60 flex-1 gap-1 p-4">
      <View class="flex-1 flex-row gap-2">
        <View class="w-16 items-end justify-between">
          <Each of={[1, 0.5, 0]} key={(k) => k}>{(k) => <Text class="text-xs tabular-nums text-muted-foreground">{show(peak() * k(), metric())}</Text>}</Each>
        </View>
        <View class="min-w-0 flex-1 flex-row gap-0.5 border-b border-border">
          <Each of={buckets()} key={(one) => one.label}>
            {(one) => (
              <ChartPress class="min-w-0 flex-1 justify-end px-px" label={`${one().label} ${show(valueOf(one(), metric()), metric())}`} tip={() => <Tip row={one()} />} onPress={() => openDay(new Date(one().at).setHours(0, 0, 0, 0))}>
                <Each of={layers(one())} key={(part) => part.at}>{(part) => <View class={`w-full ${LAYERS[part().at]}`} style={{ height: `${(part().value / peak()) * 100}%` }} />}</Each>
              </ChartPress>
            )}
          </Each>
        </View>
      </View>
      <View class="ml-18 h-4.5 flex-row gap-0.5">
        <Each of={buckets()} key={(one) => one.label}>{(one, at) => <View class="min-w-0 flex-1 items-end overflow-visible"><Text class="text-xs text-muted-foreground">{(buckets().length - 1 - at()) % every() === 0 ? one().label : ""}</Text></View>}</Each>
      </View>
      <View class="ml-18 flex-row flex-wrap gap-x-3">
        <Each of={[...leaders().map((name, at) => ({ name, at })), { name: t("plugins.group_other"), at: LAYERS.length - 1 }]} key={(one) => one.name}>{(one) => <View class="flex-row items-center gap-1"><View class={`size-2 rounded-sm ${LAYERS[one().at]}`} /><Text class="text-xs text-muted-foreground">{one().name}</Text></View>}</Each>
      </View>
    </View>
    </If>
  );
}

const SHADE = ["bg-track", "bg-info opacity-25", "bg-info opacity-50", "bg-info opacity-75", "bg-info"];
/** 深浅代表多少。 */
export function Legend() {
  return (
    <View class="flex-row items-center gap-1">
      <Text class="text-xs text-muted-foreground">{t("board.less")}</Text>
      <Each of={SHADE} key={(one) => one}>{(one) => <View class={`size-3.25 rounded-sm ${one()}`} />}</Each>
      <Text class="text-xs text-muted-foreground">{t("board.more")}</Text>
    </View>
  );
}

/** 最近一年，一列一周，周一在上，铺满卡片。 */
export function Heat(props: { weeks: number }) {
  const peak = () => Math.max(1e-9, ...days().map((one) => valueOf(one, metric())));
  const weeks = () => {
    const first = days()[0];
    if (!first) return [];
    const cells: (Bucket | null)[] = [...Array<null>((new Date(first.at).getDay() + 6) % 7).fill(null), ...days()];
    // 不足一周的地方补空位，最后一列和别的列一样高。
    const out = Array.from({ length: Math.ceil(cells.length / 7) }, (_, i) => ({ id: i, list: Array.from({ length: 7 }, (_, d) => ({ d, cell: cells[i * 7 + d] ?? null })) }));
    return out.slice(-props.weeks);
  };
  const shade = (one: Bucket) => SHADE[valueOf(one, metric()) > 0 ? Math.ceil((valueOf(one, metric()) / peak()) * 4) : 0];
  return (
    <View class="flex-row gap-0.75 p-4">
      <Each of={weeks()} key={(week) => week.id}>
        {(week) => (
          <View class="min-w-0 flex-1 gap-0.75">
            <Each of={week().list} key={(one) => one.cell?.at ?? -one.d - 1}>
              {(one) => (
                <If when={one().cell} else={<View class="w-full aspect-square rounded-sm border border-line" />}>
                  {(cell) => (
                    <ChartPress class="w-full rounded-sm" label={`${cell().label} ${show(valueOf(cell(), metric()), metric())}`} tip={() => <Tip row={cell()} />} onPress={() => openDay(cell().at)}>
                      <View class={`w-full aspect-square rounded-sm ${shade(cell())}`} />
                    </ChartPress>
                  )}
                </If>
              )}
            </Each>
          </View>
        )}
      </Each>
    </View>
  );
}
