import { t } from "nsh/i18n";
import { cleanup, effect, Text, untracked, View, windowSize } from "nsh";
import { listen, paceOf } from "../api";
import { paced } from "../pace";
import { Jump } from "../shell/Jump";
import { FAILURES, go, toRequests } from "../shell/routes";
import { RANGES } from "../span";
import * as T from "../text";
import { Brands, Button, Card, Empty, Icon, IconButton, Label, Mini, Page, PressArea, Segmented, statColumns, type StatItem, Stats } from "../ui";
import { Heat, Legend, Trend } from "./board/Chart";
import { type Bucket, buckets, cacheOf, days, dim, firstOf, forget, load, metric, METRICS, okRate, openDay, phase, previous, problem, range, tokensOf, totals } from "./board/data";
import { Quota } from "./board/Quota";
import { Rank } from "./board/Rank";
import { brandsOf, troubled } from "./channels/cells";
import { channels, follow, load as loadChannels, loadPrints } from "./channels/state";
import { PluginViews } from "./plugins/Views";

const narrow = () => windowSize().width < 760;

/** 顶栏右边：时间范围和刷新。 */
export function BoardHead() {
  return (
    <>
      <If when={!narrow()}><View><Segmented label={t("common.range")} value={range()} options={RANGES} onChange={range.set} /></View></If>
      <IconButton size="md" icon="refresh" label={t("board.refresh")} onPress={() => { forget(); void load(); void loadChannels(); }} />
    </>
  );
}

/** 和上一个同样长的时段比，差得太少不写。 */
function delta(now: number | null, before: number | null, points = false) {
  if (now === null || before === null || (!points && !before)) return "";
  const value = points ? (now - before) * 100 : ((now - before) / before) * 100;
  return Math.abs(value) < 0.05 ? "" : `${value > 0 ? "▲" : "▼"}${Math.abs(value).toFixed(1)}${points ? "pt" : "%"}`;
}
const NONE = { value: "–", tone: "faint" as const };
const rateText = (rate: number | null) => (rate === null ? NONE : { value: (rate * 100).toFixed(1), unit: "%" });

function numbers(): StatItem[] {
  const sum = totals();
  const b = previous();
  const all = T.parts("tokens", tokensOf(sum));
  const cache = cacheOf(sum);
  const first = firstOf(sum);
  const pace = paceOf(sum);
  const running = channels().reduce((n, one) => n + one.accounts.reduce((m, account) => m + account.inflight, 0), 0);
  // 没请求的那几格没有值，跳过，不画成 0。最后一格还没过完，画上去总像在跌，也不画。
  const line = (get: (one: Bucket) => number | null) => buckets().slice(0, -1).filter((one) => one.requests).map(get).filter((value) => value !== null);
  const see = (hint: string, sort = "") => ({ hint, press: () => toRequests({ range: range(), sort }) });
  return [
    { key: "cost", ...see(t("common.see_costly"), "cost"), label: t("common.cost"), icon: "cost", tip: t("common.list_price"), sign: "$", value: T.cash(sum.cost), change: delta(sum.cost, b && b.cost), spark: line((one) => one.cost),
      note: <If when={sum.unpriced}><Jump label={t("common.see_unpriced")} query={{ range: range(), unpriced: "1" }}><Mini icon="warn" tone="yellow" text={T.count(sum.unpriced)} tip={t("common.see_unpriced")} /></Jump></If> },
    { key: "count", ...see(t("common.see_requests")), label: t("nav.requests"), icon: "requests", value: T.count(sum.requests), change: delta(sum.requests, b && b.requests), spark: line((one) => one.requests),
      note: <If when={running} else={<Mini icon="ok" text={t("board.idle")} tip={t("board.idle_note")} />}><Mini icon="spin" tone="blue" text={T.count(running)} tip={t("board.running", { n: running })} /></If> },
    { key: "tokens", ...see(t("common.see_requests")), label: t("common.tokens"), icon: "tokens", value: all.int + all.frac, unit: all.unit, change: delta(tokensOf(sum), b && tokensOf(b)), spark: line(tokensOf),
      note: <><Mini icon="input" text={T.tokens(sum.input)} tip={t("common.input")} /><Mini icon="output" text={T.tokens(sum.output)} tip={t("common.output")} /></> },
    { key: "cache", ...see(t("common.see_requests")), label: t("common.cache_rate"), icon: "cache", ...rateText(cache), ...(cache === null ? {} : { tone: T.level.cache(cache) }), change: delta(cache, b && cacheOf(b), true), spark: line(cacheOf), note: <Mini icon="cache" text={T.tokens(sum.cacheRead)} tip={t("common.cache_read")} /> },
    { key: "ok", ...see(t("common.see_requests")), label: t("board.success"), icon: "ok", ...rateText(okRate(sum)), change: delta(okRate(sum), b && okRate(b), true), spark: line(okRate),
      note: sum.errors ? <Jump label={t("board.see_failed")} query={{ range: range(), ...FAILURES }}><Mini icon="bad" tone="red" text={T.count(sum.errors)} tip={t("board.see_failed")} /></Jump> : <Mini icon="ok" text="0" tip={t("common.no_failures")} /> },
    { key: "first", ...see(t("common.see_slow"), "ttft"), label: t("common.ttft"), icon: "firstToken", ...(first === null ? NONE : { value: (first / 1000).toFixed(1), unit: " s", tone: T.level.first(first) }), change: delta(first, b && firstOf(b)), spark: line(firstOf), note: pace === null ? undefined : <Mini icon="speed" tone={T.level.speed(pace)} text={T.speed(pace)} tip={t("channels.speed")} /> },
  ];
}

/** 要处理的渠道，一行画得下几个就几个，其余的去渠道页看。 */
function Todo() {
  const list = () => troubled(channels());
  const room = () => (narrow() ? 2 : windowSize().width < 1100 ? 3 : 5);
  return (
    <If when={list().length}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Mini icon="warn" tone="red" text={T.count(list().length)} tip={t("board.todo", { n: list().length })} />
        <Each of={list().slice(0, room())} key={(one) => one.id}>
          {(one) => (
            <PressArea accessibilityLabel={`${one().channel.name} ${one().mark.text}`} onPress={() => go("channels", String(one().id))} class="h-7 flex-row items-center gap-1.5 rounded-full border border-border bg-card pl-1.5 pr-2.5 hover:border-edge hover:bg-accent active:bg-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring">
              <Brands names={brandsOf(one().channel)} size="sm" /><View class="max-w-36"><Label size="xs" text={one().channel.name} /></View><Mini icon={one().mark.icon} tone={one().mark.tone} text={one().mark.text} tip={one().mark.tip} />
            </PressArea>
          )}
        </Each>
        <If when={list().length > room()}><Button size="sm" variant="ghost" text={`+${list().length - room()}`} tip={t("nav.channels")} onPress={() => go("channels")} /></If>
      </View>
    </If>
  );
}

export function Board() {
  void loadChannels();
  void loadPrints();
  effect(() => { range(); dim(); untracked(() => void load()); });
  const fresh = paced(load, 2000);
  const stop = listen((event, data) => {
    follow(event, data);
    if (event === "costs") forget(); // 以前没价格的刚算出来
    if (["open", "request", "costs", "totals"].includes(event)) fresh.later();
  });
  cleanup(() => { stop(); fresh.stop(); });
  return (
    <If when={phase() !== "failed"} else={<Empty icon="warn" title={t("board.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={load} /></Empty>}>
      <If when={phase() === "ready"} else={<Empty icon="spin" title={t("board.loading")} />}>
        <If when={days().some((one) => one.requests)} else={<Empty icon="board" title={t("board.empty")} />}>
          <Page>
            <View class="gap-3">
              <If when={narrow()}><Segmented label={t("common.range")} value={range()} options={RANGES} onChange={range.set} /></If>
              <Todo />
              <Stats columns={statColumns()} items={numbers()} />
              <View class={windowSize().width < 1100 ? "gap-3" : "flex-row items-stretch gap-3"}>
                <View class={windowSize().width < 1100 ? "" : "min-w-0 flex-3"}><Card title={t("board.trend")} icon="board" flush actions={<Segmented label={t("board.trend_metric")} value={metric()} options={METRICS} onChange={metric.set} />}><View class="h-81"><Trend /></View></Card></View>
                <View class={windowSize().width < 1100 ? "" : "min-w-0 flex-2"}><Quota /></View>
              </View>
              <Rank />
              <PluginViews slot="overview" card stamp={totals().requests} />
              <Card title={t("board.daily", { name: METRICS.find((one) => one.value === metric())!.text })} actions={<Legend />} flush><Heat weeks={narrow() ? 20 : 53} days={days()} by={metric()} onDay={openDay} /></Card>
              <Text class="text-xs text-muted-foreground">{t("board.hourly_note")}</Text>
            </View>
          </Page>
        </If>
      </If>
    </If>
  );
}
