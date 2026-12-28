import { t } from "nsh/i18n";
import { cleanup, effect, Scroll, Text, untracked, View, windowSize } from "nsh";
import { listen } from "../api";
import * as T from "../text";
import { Button, Card, Empty, IconButton, Label, Pill, Segmented, StateMark, type StatItem, Stats, Tap } from "../ui";
import { Heat, Legend, Trend } from "./board/Chart";
import { type Bucket, buckets, days, dim, firstOf, load, metric, METRICS, phase, previous, problem, range, RANGES, refresh, speedOf, timing, toRequests, totals } from "./board/data";
import { openAccount, Quota, signedOut } from "./board/Quota";
import { Rank } from "./board/Rank";
import { PluginViews } from "./plugins/Views";

const narrow = () => windowSize().width < 760;

/** 顶栏右边：时间范围和刷新。 */
export function BoardHead() {
  return (
    <>
      <If when={!narrow()}><View><Segmented label={t("common.range")} value={range()} options={RANGES} onChange={range.set} /></View></If>
      <IconButton size="md" icon="refresh" label={t("board.refresh")} onPress={refresh} />
    </>
  );
}

/** 和上一个同样长的时段比。 */
function delta(now: number | null, before: number | null, points = false) {
  if (now === null || before === null || (!points && !before)) return "";
  const value = points ? (now - before) * 100 : ((now - before) / before) * 100;
  return `${value >= 0 ? "▲" : "▼"} ${Math.abs(value).toFixed(1)}${points ? "pt" : "%"}`;
}
const note = (text: string) => <Label size="xs" tone="muted" text={text} />;

function numbers(): StatItem[] {
  const sum = totals();
  const b = previous();
  const tokens = sum.input + sum.output;
  const cache = sum.input ? sum.cacheRead / sum.input : null;
  const ok = sum.requests ? 1 - sum.errors / sum.requests : null;
  const stats = timing();
  const failed = () => <Tap label={t("board.see_failed")} onPress={() => toRequests({ result: "error" })}><StateMark icon="bad" tone="red" text={t("board.failed_n", { n: T.count(sum.errors) })} /></Tap>;
  const line = (get: (one: Bucket) => number | null) => buckets().map((one) => get(one) ?? 0);
  const speed = speedOf(sum);
  return [
    { key: "cost", get label() { return t("common.cost"); }, icon: "cost", value: T.money(sum.cost), change: delta(sum.cost, b?.cost ?? null), spark: line((one) => one.cost), note: sum.unpriced ? <Tap label={t("common.see_unpriced")} onPress={() => toRequests({ unpriced: "1" })}><Pill text={t("common.unpriced_n", { n: sum.unpriced })} tone="yellow" /></Tap> : note(t("common.list_price")) },
    { key: "count", get label() { return t("nav.requests"); }, icon: "requests", value: T.count(sum.requests), change: delta(sum.requests, b?.requests ?? null), spark: line((one) => one.requests), note: sum.errors ? failed() : note(t("common.no_failures")) },
    { key: "tokens", label: "Token", icon: "output", value: T.tokens(tokens), change: delta(tokens, b ? b.input + b.output : null), spark: line((one) => one.input + one.output), note: note(`↑ ${T.tokens(sum.input)}  ↓ ${T.tokens(sum.output)}`) },
    { key: "cache", get label() { return t("common.cache_rate"); }, icon: "cache", value: cache === null ? "–" : T.percent(cache, 1), tone: cache === null ? "faint" : T.level.cache(cache), change: delta(cache, b?.input ? b.cacheRead / b.input : null, true), spark: line((one) => (one.input ? one.cacheRead / one.input : null)), note: note(t("board.hit", { n: T.tokens(sum.cacheRead) })) },
    { key: "ok", get label() { return t("board.success"); }, icon: "ok", value: ok === null ? "–" : T.percent(ok, 1), change: delta(ok, b?.requests ? 1 - b.errors / b.requests : null, true), spark: line((one) => (one.requests ? 1 - one.errors / one.requests : null)), note: sum.errors ? failed() : note(t("common.no_failures")) },
    { key: "first", get label() { return t("common.ttft"); }, icon: "firstToken", value: stats?.ttft_ms == null ? "–" : T.duration(stats.ttft_ms), tone: stats?.ttft_ms == null ? "faint" : T.level.first(stats.ttft_ms), spark: line(firstOf), note: note(!stats ? t("board.no_stats") : speed === null ? "–" : T.speed(speed)) },
  ];
}

export function Board() {
  effect(() => { range(); dim(); untracked(() => void load()); });
  let due: ReturnType<typeof setTimeout> | undefined;
  const stop = listen((event) => {
    if (due !== undefined || !["open", "request", "costs", "totals"].includes(event)) return;
    due = setTimeout(() => { due = undefined; void load(); }, 1000);
  });
  cleanup(() => { stop(); clearTimeout(due); });
  return (
    <If when={phase() !== "failed"} else={<Empty icon="warn" title={t("board.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={load} /></Empty>}>
      <If when={phase() === "ready"} else={<Empty icon="spin" title={t("board.loading")} />}>
        <If when={days().some((one) => one.requests)} else={<Empty icon="board" title={t("board.empty")} text={t("board.empty_hint")} />}>
          <Scroll class="min-h-0 flex-1" contentClass="gap-3">
            <View class="gap-3">
              <If when={narrow()}><Segmented label={t("common.range")} value={range()} options={RANGES} onChange={range.set} /></If>
              <If when={signedOut().length}>
                <View class="min-h-8 flex-row flex-wrap items-center gap-2">
                  <Each of={signedOut()} key={(one) => one.account.id}>{(one) => <Button size="sm" icon="warn" text={t("board.signed_out", { name: T.accountName(one().account) })} onPress={() => openAccount(one().channel, one().account.id)} />}</Each>                </View>
              </If>
              <Stats columns={windowSize().width < 1100 ? (narrow() ? 2 : 3) : 6} items={numbers()} />
              <View class={windowSize().width < 1100 ? "gap-3" : "flex-row items-stretch gap-3"}>
                <View class={windowSize().width < 1100 ? "" : "min-w-0 flex-2"}><Card title={t("board.trend")} flush actions={<Segmented label={t("board.trend_metric")} value={metric()} options={METRICS} onChange={metric.set} />}><View class="h-80"><Trend /></View></Card></View>
                <View class={windowSize().width < 1100 ? "" : "min-w-0 flex-1"}><Quota /></View>
              </View>
              <Rank />
              <PluginViews slot="overview" card stamp={totals().requests} />
              <Card title={t("board.daily", { name: METRICS.find((one) => one.value === metric())!.text })} actions={<Legend />} flush><Heat weeks={narrow() ? 20 : 53} /></Card>
              <Text class="text-xs text-muted-foreground">{t("board.hourly_note")}</Text>
            </View>
          </Scroll>
        </If>
      </If>
    </If>
  );
}
