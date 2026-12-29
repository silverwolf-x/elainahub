import { t } from "nsh/i18n";
import { cleanup, computed, signal, Text, View } from "nsh";
import { online } from "../../api";
import { Jump } from "../../shell/Jump";
import * as T from "../../text";
import { Area, Brand, Card, Label, Mini, modelBrand } from "../../ui";
import { flying, now } from "../requests/state";
import { minutes } from "./data";

const MINUTE = 60000;
/** 画多少分钟，和“当前”是最近几分钟的平均。 */
const SPAN = 30, RECENT = 5;
const OWN = ["probe", "hidden", "test"];
/** 几秒，过了一分钟写到分。 */
const passed = (ms: number) => (ms < MINUTE ? `${Math.max(0, Math.floor(ms / 1000))}s` : T.duration(ms));

/** 现在忙不忙：几个在跑、每分钟完成多少 Token、哪些模型在跑。单条请求在请求页看。 */
export function Now() {
  const tick = signal(0);
  const timer = setInterval(() => tick.update((n) => n + 1), 10_000);
  cleanup(() => clearInterval(timer));
  /** 每分钟完成的 Token。没过完的这一分钟不画，画上去总像在跌。O(SPAN)。 */
  const flow = computed(() => {
    tick();
    const last = Math.floor(Date.now() / MINUTE) * MINUTE;
    const values = Array.from({ length: SPAN }, (_, i) => minutes().get(last - (SPAN - i) * MINUTE) ?? 0);
    return { values, rate: values.slice(-RECENT).reduce((sum, one) => sum + one, 0) / RECENT, peak: Math.max(...values) };
  });
  const running = computed(() => [...flying().values()].filter((one) => !one.ended && !OWN.includes(one.row.origin)));
  /** 按模型归并，个数多的在前，一样多的先列跑得久的。 */
  const models = computed(() => {
    const out = new Map<string, { model: string; n: number; since: number }>();
    for (const { row, since } of running()) { const one = out.get(row.model); if (one) { one.n++; one.since = Math.min(one.since, since); } else out.set(row.model, { model: row.model, n: 1, since }); }
    return [...out.values()].sort((a, b) => b.n - a.n || a.since - b.since);
  });
  /** 最多四行：正好四个就都列，再多列三个，剩下的写个数。 */
  const listed = () => (models().length > 4 ? 3 : 4);
  const rate = () => T.parts("tokens", flow().rate);
  return (
    <Card class="grow">
      <View class="grow gap-2">
        <View class="h-5 flex-row items-center justify-between gap-3">
          <Text class="text-sm font-semibold text-foreground">{t("board.now")}</Text>
          <If when={online()} else={<Mini icon="warn" tone="yellow" text={t("requests.offline")} tip={t("requests.offline")} />}>
            <Jump label={t("common.see_requests")} query={{ range: "today" }}>
              <If when={running().length} else={<Mini icon="ok" text={t("board.idle")} tip={t("common.see_requests")} />}><Mini icon="spin" text={t("board.running", { n: running().length })} tip={t("common.see_requests")} /></If>
            </Jump>
          </If>
        </View>
        <View class="min-h-19 grow flex-row items-stretch gap-4">
          <View class="w-32 shrink-0">
            <Text class="text-2xl font-semibold tabular-nums text-foreground">{rate().int + rate().frac}<Text class="text-base font-normal text-muted-foreground">{rate().unit}</Text></Text>
            <Text class="text-xs text-foreground">{t("board.per_minute")}</Text>
            <Text class="text-xs text-muted-foreground">{t("board.recent_avg", { n: RECENT })}</Text>
          </View>
          <View class="min-w-0 flex-1">
            <Area values={flow().values} label={t("board.flow", { n: SPAN, peak: T.tokens(flow().peak) })} />
            <View class="h-4 flex-row justify-between"><Text class="text-xs text-muted-foreground">{t("board.minutes_ago", { n: SPAN })}</Text><Text class="text-xs tabular-nums text-muted-foreground">{t("board.flow_peak", { peak: T.tokens(flow().peak) })}</Text></View>
          </View>
        </View>
        <If when={online() && models().length}>
          <View>
            <Each of={models().slice(0, listed())} key={(one) => one.model}>
              {(one) => (
                <Jump label={t("common.see_of", { name: one().model })} query={{ range: "today", model: one().model }} class="h-6 flex-row items-center gap-2">
                  <Brand plain name={modelBrand(one().model)} size="sm" /><Label size="xs" grow text={one().model} />
                  <If when={one().n > 1}><Text class="text-xs font-semibold tabular-nums text-foreground">{`×${one().n}`}</Text></If>
                  <Text class="w-20 text-right text-xs tabular-nums text-muted-foreground">{one().n > 1 ? t("board.longest", { time: passed(now() - one().since) }) : passed(now() - one().since)}</Text>
                </Jump>
              )}
            </Each>
            <If when={models().length > listed()}><Text class="text-xs text-muted-foreground">{t("board.more_models", { n: models().length - listed() })}</Text></If>
          </View>
        </If>
      </View>
    </Card>
  );
}
