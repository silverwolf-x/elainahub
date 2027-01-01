import { t } from "nsh/i18n";
import { cleanup, effect, type JSX, Text, untracked, View, windowSize } from "nsh";
import { listen } from "../api";
import { paced } from "../pace";
import { go } from "../shell/routes";
import { RANGES } from "../span";
import * as T from "../text";
import { Brands, Button, Card, Empty, IconButton, Label, Mini, Page, PressArea, Segmented } from "../ui";
import { SIZE } from "../ui/tokens";
import { Heat, Legend, Trend } from "./board/Chart";
import { days, dim, forget, load, metric, METRICS, openDay, phase, problem, range, show, stale, totals, valueOf, year } from "./board/data";
import { Now } from "./board/Now";
import { Quota } from "./board/Quota";
import { Rank } from "./board/Rank";
import { Total } from "./board/Total";
import { brandsOf, troubled } from "./channels/cells";
import { showTroubled } from "./channels/List";
import { channels, follow, load as loadChannels, loadPrints } from "./channels/state";
import { PluginViews } from "./plugins/Views";

const narrow = () => windowSize().width < 760;
/** 左右两栏排不下，改成上下。 */
const stacked = () => windowSize().width < 1100;

/** 顶栏右边：时间范围和刷新。 */
export function BoardHead() {
  return (
    <>
      <If when={!narrow()}><View><Segmented label={t("common.range")} value={range()} options={RANGES} onChange={range.set} /></View></If>
      <IconButton size="md" icon="refresh" label={t("board.refresh")} onPress={() => { forget(); void load(); void loadChannels(); }} />
    </>
  );
}

/** 要处理的渠道，一行画得下几个就几个，其余的去渠道页看。 */
function Todo() {
  const list = () => troubled(channels());
  const room = () => (narrow() ? 2 : stacked() ? 3 : 5);
  return (
    <If when={list().length}>
      <View class="flex-row flex-wrap items-center gap-2">
        <Mini icon="warn" tone="red" text={T.count(list().length)} tip={t("board.todo", { n: list().length })} />
        <Each of={list().slice(0, room())} key={(one) => one.id}>
          {(one) => (
            <PressArea accessibilityLabel={`${one().channel.name} ${one().mark.text}`} onPress={() => go("channels", String(one().id))} class={`${SIZE.buttonSmall} flex-row items-center border border-border bg-card hover:border-edge hover:bg-accent active:bg-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring`}>
              <Brands names={brandsOf(one().channel)} size="sm" /><View class="max-w-36"><Label size="xs" text={one().channel.name} /></View><Mini icon={one().mark.icon} tone={one().mark.tone} text={one().mark.text} tip={one().mark.tip} />
            </PressArea>
          )}
        </Each>
        <If when={list().length > room()}><Button size="sm" variant="ghost" text={`+${list().length - room()}`} tip={t("channels.tab_fix")} onPress={() => { showTroubled(); go("channels"); }} /></If>
      </View>
    </If>
  );
}

/** 刷新没成：手上的数停在几点，为什么。取到了就消失。 */
const Stale = () => (
  <If when={stale()}>
    {(one) => <View class="flex-row items-center gap-2"><Mini icon="warn" tone="yellow" tip={one().why} /><View class="min-w-0 shrink"><Label size="xs" tone="yellow" text={t("board.stale", { time: T.clock(one().at).slice(0, 5), why: one().why })} tip={one().why} /></View><Button size="sm" text={t("common.retry")} onPress={load} /></View>}
  </If>
);

/** 左三右二，两排的缝对齐。 */
const Pair = (props: { left: JSX.Element; right: JSX.Element }) => (
  <View class={stacked() ? "gap-3" : "flex-row items-stretch gap-3"}>
    <View class={stacked() ? "" : "min-w-0 flex-3"}>{props.left}</View>
    <View class={stacked() ? "gap-3" : "min-w-0 flex-2 gap-3"}>{props.right}</View>
  </View>
);

/** 每日方块图和近一年的三个数。窄屏标题旁放不下，挪到下面。 */
function Daily() {
  const name = () => METRICS.find((one) => one.value === metric())!.text;
  const Facts = () => (
    <View class="flex-row flex-wrap items-center gap-x-4">
      <Label size="xs" tone="muted" text={t("board.active_days", { n: year().active })} />
      <Label size="xs" tone="muted" text={t("board.streak", { n: year().streak })} />
      <If when={year().peak}>{(peak) => <View class="-mx-2"><Button size="sm" variant="ghost" text={t("board.peak", { value: show(valueOf(peak(), metric()), metric()), date: peak().label })} tip={t("common.see_requests")} onPress={() => openDay(peak().at)} /></View>}</If>
    </View>
  );
  return (
    <Card title={t("board.daily", { name: name() })} note={t("board.year_note")} flush actions={<If when={!narrow()}><View class="flex-row items-center gap-4"><Facts /><Legend /></View></If>}>
      <If when={narrow()}><View class="gap-1 px-4 pt-3"><Facts /><Legend /></View></If>
      <Heat weeks={narrow() ? 20 : 53} />
    </Card>
  );
}

/** 第一次取数时先画出版式，数来了不跳。 */
function Skeleton() {
  const block = (height: string) => <View class={`gap-3 rounded-lg border border-border bg-card p-4 ${height}`}><View class="h-4 w-24 rounded-sm bg-muted" /><View class="min-h-0 flex-1 rounded-md bg-muted" /></View>;
  return <View accessibilityLabel={t("board.loading")} class="gap-3"><Pair left={block("h-59")} right={block("h-59")} /><Pair left={block("h-92")} right={block("h-92")} />{block("h-60")}</View>;
}

export function Board() {
  void loadChannels();
  void loadPrints();
  effect(() => { range(); dim(); untracked(() => void load()); });
  const fresh = paced(load, 2000);
  const stop = listen((event, data) => {
    follow(event, data);
    if (event === "costs" || event === "config") forget(); // 以前没价格的刚算出来，或成功率的算法改了
    if (["open", "request", "costs", "totals", "config"].includes(event)) fresh.later();
  });
  cleanup(() => { stop(); fresh.stop(); });
  return (
    <If when={phase() !== "failed"} else={<Empty icon="warn" title={t("board.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={load} /></Empty>}>
      <Page>
        <View class="gap-3">
          <If when={narrow()}><Segmented label={t("common.range")} value={range()} options={RANGES} onChange={range.set} /></If>
          <Stale />
          <Todo />
          <If when={phase() === "ready"} else={<Skeleton />}>
            <If when={days().some((one) => one.requests)} else={<Pair left={<Card class="grow"><View class="grow justify-center"><Empty icon="board" title={t("board.empty")} /></View></Card>} right={<><Now /><Quota /></>} />}>
              <Pair left={<Total />} right={<Now />} />
              <Pair left={<Card title={t("board.trend")} icon="board" flush actions={<Segmented label={t("board.trend_metric")} value={metric()} options={METRICS} onChange={metric.set} />}><View class={windowSize().width < 480 ? "h-100" : "h-81"}><Trend /></View></Card>} right={<Quota />} />
              <Rank />
              <PluginViews slot="overview" card stamp={totals().requests} />
              <Daily />
              <Text class="text-xs text-muted-foreground">{t("board.hourly_note")}</Text>
            </If>
          </If>
        </View>
      </Page>
    </If>
  );
}
