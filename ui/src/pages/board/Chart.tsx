import { t } from "nsh/i18n";
import { computed, type JSX, Text, View, windowSize } from "nsh";
import { Jump } from "../../shell/Jump";
import { Amount, ChartPress, Empty } from "../../ui";
import { GROW } from "../../ui/tokens";
import { midnight } from "../../span";
import * as T from "../../text";
import { type Bucket, buckets, type Metric, metric, openDay, range, show, tokensOf, valueOf } from "./data";

function Tip(props: { row: Bucket; by: Metric }) {
  return (
    <>
      <Text class="text-xs font-semibold text-popover-foreground">{props.row.label}</Text>
      <TipLine name={t("common.cost")}><Amount kind="money" value={props.row.cost} /></TipLine>
      <TipLine name={t("nav.requests")}><Amount kind="count" value={props.row.requests} /></TipLine>
      <TipLine name={t("common.tokens")}><Amount kind="tokens" value={tokensOf(props.row)} /></TipLine>
      <Each of={[...props.row.parts].sort((a, b) => valueOf(b[1], props.by) - valueOf(a[1], props.by)).slice(0, 6)} key={(one) => one[0]}>{(one) => <TipLine name={one()[0]}><Text class="text-xs tabular-nums text-popover-foreground">{show(valueOf(one()[1], props.by), props.by)}</Text></TipLine>}</Each>
    </>
  );
}
/** 提示框里的一行：左边名字，右边数。 */
export function TipLine(props: { name: string; children?: JSX.Element }) {
  return <View class="flex-row items-center justify-between gap-4"><Text class="text-xs text-muted-foreground">{props.name}</Text>{props.children}</View>;
}

/** 花费最多的 5 个模型各一色，剩下的并成“其他”。排行里的条用同一套。 */
const LAYERS = ["bg-series-1", "bg-series-2", "bg-series-3", "bg-series-4", "bg-series-5", "bg-series-rest"];
const REST = LAYERS.length - 1;
const leaders = computed(() => {
  const sum = new Map<string, number>();
  for (const one of buckets()) for (const [name, part] of one.parts) sum.set(name, (sum.get(name) ?? 0) + valueOf(part, metric()));
  return [...sum].filter((one) => one[1] > 0).sort((a, b) => b[1] - a[1]).slice(0, REST);
});
export const colorOf = (model: string) => LAYERS[leaders().findIndex((one) => one[0] === model)] ?? LAYERS[REST];
/** 从上到下：其他在顶上，最多的在底下。没有的不画，免得多出一条缝。 */
function layers(row: Bucket) {
  const list = leaders().map(([name], at) => { const part = row.parts.get(name); return { at, value: part ? valueOf(part, metric()) : 0 }; });
  const rest = Math.max(0, list.reduce((left, one) => left - one.value, valueOf(row, metric())));
  return [{ at: REST, value: rest > valueOf(row, metric()) * 1e-9 ? rest : 0 }, ...list.reverse()].filter((one) => one.value > 0);
}
/** 刻度一格多少：1、2、2.5、5 的整十倍里，四格装得下 peak 的最小一个。 */
function stepOf(peak: number) {
  const base = 10 ** Math.floor(Math.log10(peak / 4));
  const step = [1, 2, 2.5, 5, 10].map((k) => k * base).find((one) => one * 4 >= peak)!;
  return metric() === "cost" ? step : Math.max(1, Math.ceil(step));
}
/** 刻度上不写没用的零。 */
const tick = (value: number, step: number) => (metric() === "cost" ? (step % 1 ? `$${value.toFixed(step < 0.1 ? 3 : 2)}` : `$${T.count(value)}`) : metric() === "count" ? T.count(value) : T.tokens(value).replace(/\.0(?=[KMB]$)/, ""));

/** 趋势柱，按模型分层。画面 O(柱数)。 */
export function Trend() {
  const step = computed(() => stepOf(Math.max(1e-3, ...buckets().map((one) => valueOf(one, metric())))));
  // 手机上只放得下 4 个日期。
  const every = () => Math.max(1, Math.ceil(buckets().length / (windowSize().width < 760 ? 4 : 7)));
  const legend = computed(() => {
    const all = buckets().reduce((sum, one) => sum + valueOf(one, metric()), 0);
    const list = leaders().map(([name, value], at) => ({ name, at, value, share: value / all }));
    const rest = all - list.reduce((sum, one) => sum + one.value, 0);
    return rest > all * 1e-9 ? [...list, { name: t("common.other"), at: REST, value: rest, share: rest / all }] : list;
  });
  // 名字要写得全：左右两栏时趋势卡窄，也只排两列。
  const columns = () => { const { width } = windowSize(); return width < 480 ? 1 : width < 760 || (width >= 1100 && width < 1400) ? 2 : 3; };
  return (
    <If when={buckets().some((one) => valueOf(one, metric()) > 0)} else={<Empty icon="board" title={metric() === "cost" ? t("board.no_cost") : t("common.no_requests_in_range")} />}>
    <View class="min-h-0 flex-1 px-4 pb-3 pt-5">
      <View class="min-h-0 flex-1 flex-row gap-2">
        <View class="w-12 items-end justify-between">
          <Each of={[4, 3, 2, 1, 0]} key={(k) => k}>{(k) => <View class="h-0 justify-center overflow-visible"><Text class="text-xs tabular-nums text-muted-foreground">{tick(step() * k(), step())}</Text></View>}</Each>
        </View>
        <View class="min-w-0 flex-1">
          <View class="absolute inset-0 justify-between"><Each of={[4, 3, 2, 1, 0]} key={(k) => k}>{(k) => <View class={`h-px ${k() ? "bg-line" : "bg-border"}`} />}</Each></View>
          <View class="min-h-0 flex-1 flex-row justify-start">
            <Each of={buckets()} key={(one) => one.at}>
              {(one) => (
                <ChartPress class="h-full min-w-0 max-w-16 flex-1 items-center justify-end" label={`${one().label} ${show(valueOf(one(), metric()), metric())}`} tip={() => <Tip row={one()} by={metric()} />} onPress={() => openDay(midnight(one().at))}>
                  <View class={`w-2/3 max-w-8 gap-px overflow-hidden rounded-t-sm ${GROW}`} style={{ height: `${(valueOf(one(), metric()) / (step() * 4)) * 100}%` }}>
                    <Each of={layers(one())} key={(part) => part.at}>{(part) => <View class={`w-full ${LAYERS[part().at]}`} style={{ flexGrow: part().value, flexBasis: 0 }} />}</Each>
                  </View>
                </ChartPress>
              )}
            </Each>
          </View>
        </View>
      </View>
      <View class="ml-14 mt-1 h-5 flex-row">
        <Each of={buckets()} key={(one) => one.at}>{(one, at) => <View class="min-w-0 max-w-16 flex-1 items-center overflow-visible"><Text class="text-xs tabular-nums text-muted-foreground">{(buckets().length - 1 - at()) % every() === 0 ? one().label : ""}</Text></View>}</Each>
      </View>
      <View class="-mx-2 mt-2 flex-row flex-wrap gap-y-0.5">
        <Each of={legend()} key={(one) => one.name}>
          {(one) => {
            const inside = () => <><View class={`size-2 shrink-0 rounded-sm ${LAYERS[one().at]}`} /><Text class="truncate min-w-0 flex-1 text-xs text-foreground">{one().name}</Text><Text class="text-xs tabular-nums text-foreground">{show(one().value, metric())}</Text><Text class="w-8 text-right text-xs tabular-nums text-muted-foreground">{one().share < 0.01 ? "<1%" : T.percent(one().share)}</Text></>;
            return (
              <View class="px-2" style={{ width: `${100 / columns()}%` }}>
                <If when={one().at !== REST} else={<View class="h-5 flex-row items-center gap-1.5">{inside()}</View>}><Jump label={t("common.see_of", { name: one().name })} query={{ range: range(), model: one().name }} class="h-5 flex-row items-center gap-1.5">{inside()}</Jump></If>
              </View>
            );
          }}
        </Each>
      </View>
    </View>
    </If>
  );
}

/** 品牌色只表示用量多少，不和模型的颜色混。 */
const SHADE = ["bg-track", "bg-brand opacity-25", "bg-brand opacity-50", "bg-brand opacity-75", "bg-brand"];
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

/** 一天一格，一列一周，周一在上，铺满给它的宽度。看板和托盘面板共用。 */
export function Heat(props: { weeks: number; days: Bucket[]; by: Metric; onDay: (at: number) => void; class?: string }) {
  /** 有用量的日子从少到多排好，四等分，一档一个深浅。按峰值的比例分的话，有一天特别多，其余就全是最浅的。O(天数 log 天数)。 */
  const cuts = computed(() => { const used = props.days.map((one) => valueOf(one, props.by)).filter((value) => value > 0).sort((a, b) => a - b); return [0.25, 0.5, 0.75].map((part) => used[Math.floor(used.length * part)]); });
  const weeks = () => {
    const first = props.days[0];
    if (!first) return [];
    const cells: (Bucket | null)[] = [...Array<null>((new Date(first.at).getDay() + 6) % 7).fill(null), ...props.days];
    // 不足一周的地方补空位，最后一列和别的列一样高。
    const out = Array.from({ length: Math.ceil(cells.length / 7) }, (_, i) => ({ id: i, list: Array.from({ length: 7 }, (_, d) => ({ d, cell: cells[i * 7 + d] ?? null })) }));
    return out.slice(-props.weeks);
  };
  const shade = (one: Bucket) => { const value = valueOf(one, props.by); return SHADE[value > 0 ? 1 + cuts().filter((cut) => value >= cut).length : 0]; };
  return (
    <View class={`flex-row gap-0.75 ${props.class ?? "p-4"}`}>
      <Each of={weeks()} key={(week) => week.id}>
        {(week) => (
          <View class="min-w-0 flex-1 gap-0.75">
            <Each of={week().list} key={(one) => one.cell?.at ?? -one.d - 1}>
              {(one) => (
                <If when={one().cell} else={<View class="w-full aspect-square rounded-sm border border-line" />}>
                  {(cell) => (
                    <ChartPress class="w-full rounded-sm" label={`${cell().label} ${show(valueOf(cell(), props.by), props.by)}`} tip={() => <Tip row={cell()} by={props.by} />} onPress={() => props.onDay(cell().at)}>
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
