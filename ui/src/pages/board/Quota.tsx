import { t } from "nsh/i18n";
import { computed, Scroll, Text, View, windowSize } from "nsh";
import * as T from "../../text";
import { go } from "../../shell/routes";
import { Brands, Button, Card, Empty, Label, Mini, PressArea, tip } from "../../ui";
import { balances, brandsOf, gaugeOf, Level, Money, SIGN, usable, windowName, windowsOf, windowTone } from "../channels/cells";
import { channels, load, phase, problem } from "../channels/state";

/** 一行一个渠道，用得最多的在前。算法和渠道页一样：各账号已用的平均。 */
export const quotas = computed(() => channels().filter((one) => one.enabled).flatMap((channel) => {
  const windows = windowsOf(channel.accounts).flatMap((label) => { const now = gaugeOf(channel.accounts, label); return now ? [{ label, now }] : []; });
  return windows.length ? [{ id: channel.id, channel, windows, peak: Math.max(...windows.map((one) => one.now.used)) }] : [];
}).sort((a, b) => b.peak - a.peak));

type Gauge = (ReturnType<typeof quotas>)[number]["windows"][number]["now"];
/** 比匀速快了一成以上、又多用了四分之一以上，才值得说。 */
const fast = (now: Gauge) => now.even !== null && now.used - now.even >= 100 && now.used >= now.even * 1.25;
const paceText = (now: Gauge) => (now.even === null ? "" : [t("board.pace", { even: T.percent(now.even / 1000), used: T.percent(now.used / 1000) }), fast(now) ? t("board.pace_fast", { gap: Math.round((now.used - now.even) / 10) }) : ""].filter(Boolean).join("\n"));
const ROW = "w-full border-b border-line px-4 hover:bg-accent active:bg-muted focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";

/** 一个窗口：名字、几时重置、用了多少的条、百分比。竖线是匀速用的话现在该到哪。 */
function Window(props: { label: string; now: Gauge }) {
  const tone = () => windowTone(props.now.used);
  return (
    <View tooltip={tip([props.now.tip, paceText(props.now)].filter(Boolean).join("\n"))} class="h-5 flex-row items-center gap-2 pl-6">
      <Text class="truncate w-14 text-xs text-muted-foreground">{windowName(props.label)}</Text>
      <Text class="w-7 text-right text-xs tabular-nums text-muted-foreground">{props.now.reset > Date.now() ? T.brief(props.now.reset - Date.now()) : "–"}</Text>
      <View class="h-3 min-w-0 flex-1 justify-center">
        <Level value={props.now.used / 1000} tone={tone()} />
        <If when={props.now.even !== null}><View class="absolute inset-y-0 w-0.5 rounded-full bg-foreground" style={{ left: `${props.now.even! / 10}%` }} /></If>
      </View>
      <Text class={`w-9 text-right text-xs font-semibold tabular-nums ${{ red: "text-destructive", yellow: "text-warning", default: "text-foreground" }[tone()]}`}>{T.percent(props.now.used / 1000)}</Text>
    </View>
  );
}

/** 还剩多少：上面是订阅账号的额度，下面是按量付费的余额。只看，操作都在渠道页。 */
export function Quota() {
  const hasty = (windows: { label: string; now: Gauge }[]) => windows.slice(0, 3).filter((one) => fast(one.now));
  return (
    <Card title={quotas().length || !balances().length ? t("common.quota") : t("common.balance")} icon="quota" flush actions={<Label size="xs" tone="muted" text={quotas().length || !balances().length ? t("board.used") : t("board.left")} />}>
      <Scroll class={windowSize().width < 1100 ? "max-h-81" : "h-81"}>
        <If when={phase() !== "failed"} else={<Empty icon="warn" title={t("channels.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" onPress={load} /></Empty>}>
        <If when={phase() === "ready"} else={<View class="gap-4 p-4"><Each of={[1, 2, 3]} key={(one) => one}>{() => <View class="h-10 rounded-md bg-muted" />}</Each></View>}>
        <If when={quotas().length || balances().length} else={<Empty icon="account" title={t("board.no_accounts")}><Button text={t("channels.add")} onPress={() => go("channels", "new")} /></Empty>}>
          <Each of={quotas()} key={(one) => one.id}>
            {(one) => (
              <PressArea accessibilityLabel={one().channel.name} onPress={() => go("channels", String(one().id))} class={`${ROW} py-2`}>
                <View class="h-5 flex-row items-center gap-2">
                  <Brands names={brandsOf(one().channel)} size="sm" /><Label strong text={one().channel.name} tip={one().channel.name} />
                  <If when={one().channel.accounts.length === 1} else={<Mini icon="account" text={`${usable(one().channel.accounts).length}/${one().channel.accounts.length}`} tip={t("channels.accounts_of", { usable: usable(one().channel.accounts).length, total: one().channel.accounts.length })} />}><Label size="xs" tone="muted" text={T.accountName(one().channel.accounts[0])} /></If>
                  <View class="flex-1" />
                  <If when={hasty(one().windows)[0]}>{(window) => <Mini icon="speed" tone="yellow" text={t("board.fast", { name: windowName(window().label) })} tip={paceText(window().now)} />}</If>
                </View>
                <Each of={one().windows.slice(0, 3)} key={(window) => window.label}>{(window) => <Window label={window().label} now={window().now} />}</Each>
              </PressArea>
            )}
          </Each>
          <If when={quotas().length && balances().length}><View class="h-8 flex-row items-center justify-between border-b border-line bg-head px-4"><Label size="xs" strong text={t("common.balance")} /><Label size="xs" tone="muted" text={t("board.left")} /></View></If>
          <Each of={balances()} key={(one) => `${one.id} ${one.purse.currency}`}>
            {(one) => (
              <PressArea accessibilityLabel={one().name} onPress={() => go("channels", String(one().id))} class={`${ROW} h-9 flex-row items-center gap-2`}>
                <Brands names={one().brands} size="sm" /><Label grow text={one().name} />
                <If when={one().purse.low}><Mini icon="warn" tone="yellow" text={t("channels.mark_low")} tip={t("channels.mark_low")} /></If>
                <Money strong sign={SIGN[one().purse.currency] ?? `${one().purse.currency} `} value={one().purse.left} tone={one().purse.low ? "yellow" : undefined} />
              </PressArea>
            )}
          </Each>
        </If></If></If>
      </Scroll>
    </Card>
  );
}
