import { cleanup, effect, Scroll, Text, untracked, View, windowSize } from "nsh";
import { listen } from "../api";
import * as T from "../text";
import { Button, Card, Empty, IconButton, Label, Pill, Segmented, StateMark, Tap } from "../ui";
import { type Card as Stat, Cards } from "./board/Cards";
import { Heat, Legend, Trend } from "./board/Chart";
import { type Bucket, buckets, day, days, dim, firstOf, load, metric, METRICS, phase, previous, problem, range, RANGES, refresh, speedOf, timing, toRequests, totals } from "./board/data";
import { openAccount, Quota, signedOut } from "./board/Quota";
import { Rank } from "./board/Rank";

const narrow = () => windowSize().width < 760;

/** 顶栏右边：时间范围和刷新。 */
export function BoardHead() {
  return (
    <>
      <If when={!narrow()}><View><Segmented label="时间范围" value={range()} options={RANGES} onChange={(value) => { day.set(null); range.set(value); }} /></View></If>
      <IconButton size="md" icon="refresh" label="刷新" onPress={refresh} />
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

function numbers(): Stat[] {
  const t = totals();
  const b = previous();
  const tokens = t.input + t.output;
  const cache = t.input ? t.cacheRead / t.input : null;
  const ok = t.requests ? 1 - t.errors / t.requests : null;
  const stats = timing();
  const failed = () => <Tap label="看失败的请求" onPress={() => toRequests({ result: "error" })}><StateMark icon="bad" tone="red" text={`${T.count(t.errors)} 失败`} /></Tap>;
  const line = (get: (one: Bucket) => number | null) => buckets().map((one) => get(one) ?? 0);
  const speed = speedOf(t);
  return [
    { key: "cost", label: "花费", icon: "cost", value: T.money(t.cost), change: delta(t.cost, b?.cost ?? null), spark: line((one) => one.cost), note: t.unpriced ? <Pill text={`${t.unpriced} 无价格`} tone="yellow" /> : note("官方价") },
    { key: "count", label: "请求", icon: "requests", value: T.count(t.requests), change: delta(t.requests, b?.requests ?? null), spark: line((one) => one.requests), note: t.errors ? failed() : note("没有失败") },
    { key: "tokens", label: "Token", icon: "output", value: T.tokens(tokens), change: delta(tokens, b ? b.input + b.output : null), spark: line((one) => one.input + one.output), note: note(`↑ ${T.tokens(t.input)}  ↓ ${T.tokens(t.output)}`) },
    { key: "cache", label: "缓存率", icon: "cache", value: cache === null ? "–" : T.percent(cache, 1), tone: cache === null ? "faint" : T.level.cache(cache), change: delta(cache, b?.input ? b.cacheRead / b.input : null, true), spark: line((one) => (one.input ? one.cacheRead / one.input : null)), note: note(`${T.tokens(t.cacheRead)} 命中`) },
    { key: "ok", label: "成功率", icon: "ok", value: ok === null ? "–" : T.percent(ok, 1), change: delta(ok, b?.requests ? 1 - b.errors / b.requests : null, true), spark: line((one) => (one.requests ? 1 - one.errors / one.requests : null)), note: t.errors ? failed() : note("没有失败") },
    { key: "first", label: "首字", icon: "firstToken", value: stats?.ttft_ms == null ? "–" : T.duration(stats.ttft_ms), tone: stats?.ttft_ms == null ? "faint" : T.level.first(stats.ttft_ms), spark: line(firstOf), note: note(!stats ? "网关没给统计" : speed === null ? "–" : T.speed(speed)) },
  ];
}

export function Board() {
  effect(() => { range(); day(); dim(); untracked(() => void load()); });
  let due: ReturnType<typeof setTimeout> | undefined;
  const stop = listen((event) => {
    if (due !== undefined || !["open", "request", "costs", "totals"].includes(event)) return;
    due = setTimeout(() => { due = undefined; void load(); }, 1000);
  });
  cleanup(() => { stop(); clearTimeout(due); });
  return (
    <If when={phase() !== "failed"} else={<Empty icon="warn" title="读不到统计" text={problem()}><Button text="重试" icon="retry" variant="primary" onPress={load} /></Empty>}>
      <If when={phase() === "ready"} else={<Empty icon="spin" title="正在读取统计" />}>
        <If when={days().some((one) => one.requests)} else={<Empty icon="board" title="还没有请求" text="客户端发来的请求会算在这里。" />}>
          <Scroll class="min-h-0 flex-1" contentClass="gap-3">
            <View class="gap-3">
              <If when={narrow()}><Segmented label="时间范围" value={range()} options={RANGES} onChange={(value) => { day.set(null); range.set(value); }} /></If>
              <If when={signedOut().length || day()}>
                <View class="min-h-8 flex-row flex-wrap items-center gap-2">
                  <Each of={signedOut()} key={(one) => one.account.id}>{(one) => <Button size="sm" icon="warn" text={`${one().account.label || one().channelName} 登录过期`} onPress={() => openAccount(one().channel, one().account.id)} />}</Each>
                  <View class="flex-1" />
                  <If when={day()}>{(at) => <Button size="sm" icon="close" text={`只看 ${T.date(at())}`} onPress={() => day.set(null)} />}</If>
                </View>
              </If>
              <Cards columns={windowSize().width < 1100 ? (narrow() ? 2 : 3) : 6} items={numbers()} />
              <View class={windowSize().width < 1100 ? "gap-3" : "flex-row items-stretch gap-3"}>
                <View class={windowSize().width < 1100 ? "" : "min-w-0 flex-2"}><Card title="趋势" flush actions={<Segmented label="趋势指标" value={metric()} options={METRICS} onChange={metric.set} />}><View class="h-80"><Trend /></View></Card></View>
                <View class={windowSize().width < 1100 ? "" : "min-w-0 flex-1"}><Quota /></View>
              </View>
              <Rank />
              <Card title={`每日${METRICS.find((one) => one.value === metric())!.text}`} actions={<Legend />} flush><Heat weeks={narrow() ? 20 : 53} /></Card>
              <Text class="text-xs text-muted-foreground">按小时汇总计算，时间范围从当天零点起。</Text>
            </View>
          </Scroll>
        </If>
      </If>
    </If>
  );
}
