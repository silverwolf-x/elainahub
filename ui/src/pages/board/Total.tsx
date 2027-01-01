import { t } from "nsh/i18n";
import { computed, type JSX, Text, View, windowSize } from "nsh";
import { paceOf } from "../../api";
import { Jump } from "../../shell/Jump";
import { FAILURES, toRequests } from "../../shell/routes";
import { RANGES } from "../../span";
import * as T from "../../text";
import { Card, ChartPress, Mini, Spark, type Tone } from "../../ui";
import { TEXT } from "../../ui/tokens";
import { CostBreakdown } from "../requests/Cost";
import { TipLine } from "./Chart";
import { type Bucket, buckets, cacheOf, calm, firstOf, okRate, previous, range, type Sum, tokensOf, totalRange, totals } from "./data";

/** 一个数：现在多少、上一时段多少、怎么变的，点了去看哪些请求。 */
interface Fact { name: string; text: string; unit?: string; tone?: Tone; before: string; change: string; line: number[]; hint: string; sort?: string }
/** 和上一个同样长的时段比，差得太少不写。 */
function delta(now: number | null, before: number | null, points: boolean) {
  if (now === null || before === null || (!points && !before)) return "";
  const value = points ? (now - before) * 100 : ((now - before) / before) * 100;
  return Math.abs(value) < 0.05 ? "" : `${value > 0 ? "▲" : "▼"}${Math.abs(value).toFixed(1)}${points ? "pt" : "%"}`;
}
const facts = computed(() => {
  // 没请求的那几格没有值，跳过，不画成 0。最后一格还没过完，画上去总像在跌，也不画。
  const past = buckets().slice(0, -1).filter((one) => one.requests);
  const fact = (name: string, get: (sum: Sum | Bucket) => number | null, show: (value: number) => string, rest: Partial<Fact> = {}): Fact => {
    const now = get(totals()), old = previous();
    const before = old && get(old);
    return { name, text: now === null ? "–" : show(now), tone: now === null ? "faint" : "default", before: before === null ? "" : show(before) + (rest.unit ?? ""), change: delta(now, before, rest.unit === "%"), line: past.map(get).filter((value) => value !== null), hint: t("common.see_requests"), ...rest, ...(now === null ? { unit: "", tone: "faint" as const } : {}) };
  };
  const rate = (value: number) => (value * 100).toFixed(1);
  const cache = cacheOf(totals()), first = firstOf(totals());
  // 升级时明细已清理的小时分不出取消，成功率只是估计，不写成精确的。
  const rough = (one: Fact, now: Sum, old: Sum | null): Fact => ({ ...one, text: now.unknown && one.text !== "–" ? "≈" + one.text : one.text, before: old?.unknown && one.before ? "≈" + one.before : one.before, hint: now.unknown ? t("board.success_rough", { n: T.count(now.unknown) }) + "\n" + one.hint : one.hint });
  return {
    tokens: fact(t("board.total_tokens"), tokensOf, T.count),
    cost: fact(t("common.cost"), (sum) => sum.cost_known ? sum.cost : null, T.money, { hint: `${t("common.cost_note")}\n${t("common.see_costly")}`, sort: "cost" }),
    count: fact(t("nav.requests"), (sum) => sum.requests, T.count),
    ok: rough(fact(t("board.success"), okRate, rate, { unit: "%", hint: t("board.success_note") + "\n" + t("common.see_requests") }), totals(), previous()),
    first: fact(t("common.ttft"), firstOf, (ms) => (ms / 1000).toFixed(1), { unit: " s", tone: calm(T.level.first(first)), hint: t("common.see_slow"), sort: "ttft" }),
    cache: fact(t("common.cache_rate"), cacheOf, rate, { unit: "%", tone: calm(T.level.cache(cache)) }),
  };
});

/** 一个能点的数。悬停出上一时段和走势，点了去请求页。 */
function See(props: { of: keyof ReturnType<typeof facts>; class?: string; children?: JSX.Element }) {
  const fact = () => facts()[props.of];
  return (
    <ChartPress class={`-mx-2 rounded-md px-2 py-1 ${props.class ?? ""}`} label={`${fact().name} ${fact().text}${fact().unit ?? ""}\n${fact().hint}`} onPress={() => toRequests({ range: range(), sort: fact().sort ?? "" })}
      tip={() => (
        <>
          <Text class="text-xs font-semibold text-popover-foreground">{fact().name}</Text>
          <TipLine name={RANGES.find((one) => one.value === range())!.text}><Text class="text-xs tabular-nums text-popover-foreground">{fact().text + (fact().unit ?? "")}</Text></TipLine>
          <If when={fact().before}><TipLine name={t("board.before")}><Text class="text-xs tabular-nums text-popover-foreground">{`${fact().before} ${fact().change}`}</Text></TipLine></If>
          <If when={fact().line.length > 1}><View class="w-48 py-1"><Spark values={fact().line} /></View></If>
          <Text class="text-xs text-muted-foreground">{fact().hint}</Text>
        </>
      )}>
      {props.children}
    </ChartPress>
  );
}
const Change = (props: { of: keyof ReturnType<typeof facts> }) => <Text class="text-xs tabular-nums text-muted-foreground">{facts()[props.of].change}</Text>;
/** 名字、数、环比和旁边的小数字，三行。 */
function Metric(props: { of: "count" | "ok" | "first" | "cache"; children?: JSX.Element }) {
  const fact = () => facts()[props.of];
  return (
    <See of={props.of} class="gap-0.5">
      <Text class="text-xs text-muted-foreground">{fact().name}</Text>
      <Text class={`text-xl font-semibold tabular-nums ${TEXT[fact().tone ?? "default"]}`}>{fact().text}<If when={fact().unit}><Text class="text-sm font-normal text-muted-foreground">{fact().unit}</Text></If></Text>
      <View class="h-4.5 flex-row items-center gap-2"><Change of={props.of} />{props.children}</View>
    </See>
  );
}

const MIX = { input: "bg-mix-input", read: "bg-mix-read", write: "bg-mix-write", output: "bg-mix-output" };
/** Token 由哪四种组成，没有的不列。 */
const parts = computed(() => {
  const sum = totals(), all = tokensOf(sum);
  return ([["input", t("board.uncached"), sum.input - sum.cacheRead - sum.cacheWrite], ["read", t("common.cache_read"), sum.cacheRead], ["write", t("common.cache_write"), sum.cacheWrite], ["output", t("common.output"), sum.output]] as const)
    .filter((one) => one[2] > 0).map(([key, name, value]) => ({ key, name, value, share: value / all }));
});
type Part = ReturnType<typeof parts>[number];
const shareOf = (one: Part) => (one.share < 0.01 ? "<1%" : T.percent(one.share));
function Piece(props: { part: Part; class?: string; width?: number; children?: JSX.Element }) {
  return (
    <ChartPress class={props.class} width={props.width} label={`${props.part.name} ${T.count(props.part.value)} ${shareOf(props.part)}`} onPress={() => toRequests({ range: range() })}
      tip={() => <><Text class="text-xs font-semibold text-popover-foreground">{props.part.name}</Text><TipLine name={t("common.tokens")}><Text class="text-xs tabular-nums text-popover-foreground">{T.count(props.part.value)}</Text></TipLine><TipLine name={t("board.portion")}><Text class="text-xs tabular-nums text-popover-foreground">{T.percent(props.part.share, 2)}</Text></TipLine></>}>
      {props.children}
    </ChartPress>
  );
}
function Mix() {
  // 左右两栏、窗口又不宽时，四项一排放不下，排成两行两列。
  const paired = () => windowSize().width >= 1100 && windowSize().width < 1400;
  return (
    <If when={parts().length} else={<Text class="text-xs text-muted-foreground">{t("common.no_requests_in_range")}</Text>}>
      <View class="gap-2">
        <View class="h-2.5 flex-row gap-0.5 overflow-hidden rounded-full">
          <Each of={parts()} key={(one) => one.key}>{(one) => <Piece part={one()} class="h-full min-w-1 shrink" width={one().share}><View class={`h-full w-full ${MIX[one().key]}`} /></Piece>}</Each>
        </View>
        <View class="flex-row items-center justify-between gap-6">
          <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-x-4 gap-y-0.5">
          <Each of={parts()} key={(one) => one.key}>
            {(one) => <Piece part={one()} class={`flex-row items-center gap-1.5 rounded-sm py-0.5 ${paired() ? "w-5/12" : ""}`}><View class={`size-2 rounded-sm ${MIX[one().key]}`} /><Text class="text-xs text-muted-foreground">{one().name}</Text><Text class="text-xs font-semibold tabular-nums text-foreground">{T.tokens(one().value)}</Text><Text class="text-xs tabular-nums text-muted-foreground">{shareOf(one())}</Text></Piece>}
          </Each>
          </View>
          <View class="shrink-0"><Metric of="cache" /></View>
        </View>
      </View>
    </If>
  );
}

/** 所选时间段用了多少：Token 最大，费用紧跟，右边是请求数、成功率和首字，底下是 Token 构成。 */
export function Total() {
  // 左右排得下大数字和三个小数字时才并排。
  const beside = () => windowSize().width >= 1240 || (windowSize().width >= 760 && windowSize().width < 1100);
  const short = () => { const text = T.tokens(tokensOf(totals())); return /[KMB]$/.test(text) ? `≈ ${text}` : ""; };
  const pace = () => paceOf(totals());
  return (
    <Card class="grow">
      <View class="grow justify-between gap-3">
        <View class={beside() ? "flex-row items-end justify-between gap-6" : "gap-2"}>
          <View class="min-w-0 items-start">
            <See of="tokens">
              <View class="flex-row items-center gap-2"><Text class="text-sm font-semibold text-foreground">{facts().tokens.name}</Text><Change of="tokens" /></View>
              <View class="flex-row items-baseline gap-2"><Text class={`${windowSize().width < 480 ? "text-3xl" : "text-4xl"} font-semibold tabular-nums text-foreground`}>{facts().tokens.text}</Text><Text class="text-base tabular-nums text-muted-foreground">{short()}</Text></View>
            </See>
            <View class="flex-row items-center gap-3">
              <See of="cost" class="flex-row items-baseline gap-2"><Text class="text-xl font-semibold tabular-nums text-foreground">{facts().cost.text}</Text><Change of="cost" /></See>
            </View>
          </View>
          <View class="shrink-0 flex-row gap-5">
            <Metric of="count" />
            <Metric of="ok"><If when={totals().errors}><Jump label={t("board.see_failed")} query={{ range: range(), ...FAILURES }}><Mini icon="bad" tone="red" text={T.count(totals().errors)} tip={t("board.see_failed")} /></Jump></If></Metric>
            <Metric of="first"><If when={pace() !== null}><Mini icon="speed" tone={calm(T.level.speed(pace()))} text={T.speed(pace()!)} tip={t("channels.speed")} /></If></Metric>
          </View>
        </View>
        <CostBreakdown counts={totals().cost_counts} listed={totals().cost_listed} onPick={(state) => {
          const { from, to } = totalRange();
          toRequests({ range: range(), since: String(from), until: String(to), cost_state: state });
        }} />
        <Mix />
      </View>
    </Card>
  );
}
