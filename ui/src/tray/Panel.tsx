// 托盘面板：今天花了多少、额度还剩多少、谁在跑、哪里坏了。点一行就在浏览器里打开对应的那页。
import { cleanup, computed, type JSX, Scroll, signal, Text, View } from "nsh";
import { Button as Base } from "nsh/base";
import { t } from "nsh/i18n";
import { type Account, adminToken, type Banner, call, configure, firstOf, followHello, getUsage, listen, listRequests, locked, online, restore, type Row, say, why } from "../api";
import { paced } from "../pace";
import { cacheOf, sumOf, type Sum } from "../pages/board/data";
import { quotas } from "../pages/board/Quota";
import { brandsOf, Level, Money, pursesOf, sharedBalance, sharingSite, SIGN, siteBrand, troubled, windowName, windowTone } from "../pages/channels/cells";
import { channels, follow, groupOf, phase } from "../pages/channels/state";
import { followPlugins } from "../pages/plugins/data";
import { errorText, RESULT } from "../pages/requests/cells";
import { flying, now } from "../pages/requests/state";
import { FAILURES, channelAt, requestsAt } from "../shell/routes";
import { midnight } from "../span";
import * as T from "../text";
import { Brand, Brands, Button, complain, CopyButton, Icon, type IconName, Label, Mini, modelBrand, Tap, tip, Toaster, type Tone } from "../ui";
import { TEXT, WASH } from "../ui/tokens";

const HOUR = 3600000;
const url = process.env.ELAINAHUB_URL ?? "";
interface Shown { today: Sum; hours: { at: number; cost: number; requests: number }[]; failed: Row | undefined }
const shown = signal<Shown | null>(null);
const problem = signal("");
const banners = signal<Banner[]>([]);

/** 口令只放内存。api.ts 的 redeem 会存盘，这里不能用。 */
async function enter() {
  configure(url);
  const { token } = await call<{ token: string }>("POST", "session", { ticket: process.env.ELAINAHUB_TICKET ?? "" }, "");
  adminToken.set(token);
}

/** 今天的数从小时汇总里加，不另查请求表。O(24 小时)。 */
async function load() {
  const day = midnight();
  const last = Math.floor(Date.now() / HOUR) * HOUR;
  try {
    const [{ items }, [failed]] = await Promise.all([getUsage("hour", Math.min(day, last - 23 * HOUR)), listRequests({ ...FAILURES, since: day, origin: "external", limit: 1 })]);
    const by = new Map(items.map((one) => [Number(one.key), one]));
    const hours = Array.from({ length: 24 }, (_, i) => { const at = last - (23 - i) * HOUR; const one = by.get(at); return { at, cost: one?.cost_usd ?? 0, requests: one?.requests ?? 0 }; });
    shown.set({ today: sumOf(items, day, Infinity), hours, failed });
    problem.set("");
  } catch (error) {
    problem.set(why(error));
  }
}

/** 渠道和进行中的请求跟着推送走，合计有新请求才重取，一秒最多一次。 */
function watch() {
  const fresh = paced(load, 1000);
  fresh.later(); // 推送没连上也要有数据
  const stop = listen((event, data) => {
    follow(event, data);
    if (event === "banners") banners.set(data as Banner[]);
    else if (["open", "request", "costs", "totals"].includes(event)) fresh.later();
  });
  return () => { stop(); fresh.stop(); };
}

/** 主程序在浏览器里打开这一页，面板随后收起。 */
const open = (page: string) => void call("POST", "panel", { open: page }).catch(complain);

/** 一行，整行能点。 */
const Line = (props: { label: string; page: string; tall?: boolean; children?: JSX.Element }) => (
  <Base accessibilityLabel={props.label} onPress={() => open(props.page)} class={`w-full shrink-0 px-4 hover:bg-accent active:bg-muted ${props.tall ? "gap-0.5 py-1.5" : "h-8 flex-row items-center gap-2"} ${WASH} focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring`}>{props.children}</Base>
);
/** 一段：小标题，右边是没画出来的还有几个。 */
const Part = (props: { icon: IconName; title: string; tone?: Tone; rest: number; page: string; children?: JSX.Element }) => (
  <View class="shrink-0 border-t border-line py-1.5">
    <View class="h-6 flex-row items-center gap-1.5 px-4">
      <Icon name={props.icon} size="sm" tone={props.tone ?? "muted"} /><Label size="xs" tone={props.tone ?? "muted"} grow text={props.title} />
      <If when={props.rest > 0}><Tap label={props.title} onPress={() => open(props.page)}><Label size="xs" tone="muted" text={`+${props.rest}`} /></Tap></If>
    </View>
    {props.children}
  </View>
);

/** 今天的四个数，点了看今天的请求：费用和首字延迟从高到低。 */
function Numbers(props: { sum: Sum }) {
  const list = (): { key: string; icon: IconName; label: string; value: string; sign?: string; unit?: string; tone?: Tone; tip: string; sort?: string }[] => {
    const { sum } = props;
    const cache = cacheOf(sum);
    const first = firstOf(sum);
    return [
      { key: "cost", icon: "cost", label: t("common.today"), sign: "$", value: T.cash(sum.cost), tip: t("common.see_costly"), sort: "cost" },
      { key: "count", icon: "requests", label: t("nav.requests"), value: T.count(sum.requests), tip: t("common.see_today") },
      { key: "cache", icon: "cache", label: t("common.cache_rate"), tip: t("common.see_today"), ...(cache === null ? { value: "–" } : { value: (cache * 100).toFixed(1), unit: "%", tone: T.level.cache(cache) as Tone }) },
      { key: "first", icon: "firstToken", label: t("common.ttft"), tip: t("common.see_slow"), sort: "ttft", ...(first === null ? { value: "–" } : { value: (first / 1000).toFixed(1), unit: " s", tone: T.level.first(first) as Tone }) },
    ];
  };
  return (
    <View class="shrink-0 flex-row justify-between px-4 pb-2">
      <Each of={list()} key={(one) => one.key}>
        {(one) => (
          <Base role="link" accessibilityLabel={`${one().label} ${one().value}`} tooltip={tip(one().tip)} onPress={() => open(requestsAt({ range: "today", sort: one().sort ?? "" }))} class={`gap-0.5 rounded-sm hover:opacity-70 active:opacity-50 ${WASH} focus-visible:outline-2 focus-visible:-outline-offset-1 focus-visible:outline-ring`}>
            <View class="h-4 flex-row items-center gap-1"><Icon name={one().icon} size="sm" tone="muted" /><Label size="xs" tone="muted" text={one().label} /></View>
            <Text class={`text-base font-semibold tabular-nums ${TEXT[one().tone ?? "default"]}`}><If when={one().sign}><Text class="font-normal text-muted-foreground">{one().sign}</Text></If>{one().value}<If when={one().unit}><Text class="font-normal text-muted-foreground">{one().unit}</Text></If></Text>
          </Base>
        )}
      </Each>
    </View>
  );
}

/** 最近 24 小时，一根一小时，最右边是现在，点了看那一小时。24 根不占 Tab，同样的事点上面的数字也能做。 */
function Hours(props: { list: Shown["hours"] }) {
  const top = () => Math.max(1e-9, ...props.list.map((one) => one.cost));
  return (
    <View role="group" accessibilityLabel={t("panel.hours")} class="h-11 shrink-0 flex-row items-end gap-0.75 px-4">
      <Each of={props.list} key={(one) => one.at}>
        {(one, i) => (
          <Base role="link" focusable={false} accessibilityLabel={`${T.clock(one().at).slice(0, 5)} ${T.money(one().cost)}`} onPress={() => open(requestsAt({ range: "", since: String(one().at), until: String(one().at + HOUR) }))} tooltip={tip(`${T.clock(one().at).slice(0, 5)}  ${T.money(one().cost)}\n${t("panel.requests_n", { n: T.count(one().requests) })}`)} class={`h-full min-w-0 flex-1 justify-end hover:opacity-70 active:opacity-50 ${WASH}`}>
            <View class={`w-full rounded-t-sm ${one().cost ? "bg-series-1" : "bg-track"} ${i() === 23 ? "" : "opacity-45"}`} style={{ height: one().cost ? `${Math.max(5, (one().cost / top()) * 100)}%` : 2 }} />
          </Base>
        )}
      </Each>
    </View>
  );
}

function Trouble() {
  const list = computed(() => troubled(channels()));
  return (
    <If when={list().length}>
      <Part icon="warn" tone="red" title={t("panel.attention")} rest={list().length - 2} page="channels">
        <Each of={list().slice(0, 2)} key={(one) => one.id}>
          {(one) => <Line label={`${one().channel.name} ${one().mark.text}`} page={channelAt(one().id)}><Brands names={brandsOf(one().channel)} /><Label grow text={one().channel.name} /><Mini icon={one().mark.icon} tone={one().mark.tone} text={one().mark.text} tip={one().mark.tip} /></Line>}
        </Each>
      </Part>
    </If>
  );
}

function Quota() {
  const cooling = computed(() => channels().filter((one) => one.enabled).flatMap((one) => one.accounts).filter((one): one is Account & { status: { until_ms: number } } => one.enabled && one.status.state === "cooling"));
  return (
    <If when={quotas().length || cooling().length}>
      <Part icon="quota" title={t("common.quota")} rest={quotas().length - 3} page="board">
        <Each of={quotas().slice(0, 3)} key={(one) => one.id}>
          {(one) => (
            <Line tall label={one().channel.name} page={channelAt(one().id)}>
              <View class="flex-row items-center gap-2"><Brands names={brandsOf(one().channel)} /><Label grow text={one().channel.name} /><If when={one().channel.accounts.length > 1}><Mini icon="account" text={String(one().channel.accounts.length)} tip={t("channels.accounts_n", { n: one().channel.accounts.length })} /></If></View>
              <View class="h-4 flex-row items-center gap-3 pl-6.5">
                <Each of={one().windows.slice(0, 3)} key={(window) => window.label}>
                  {(window) => {
                    const tone = () => windowTone(window().now.used);
                    return (
                      <View tooltip={tip(window().now.tip)} class="flex-row items-center gap-1">
                        <Label size="xs" tone={tone() === "default" ? "muted" : tone()} text={windowName(window().label)} />
                        <View class="w-5"><Level value={window().now.used / 1000} tone={tone()} /></View>
                        <Label size="xs" tone={tone() === "default" ? "muted" : tone()} text={T.percent(window().now.used / 1000)} />
                        <If when={window().now.reset > Date.now() && (one().windows.length < 3 || tone() !== "default")}><Mini icon="refresh" text={T.brief(window().now.reset - Date.now())} tip={t("channels.resets", { when: T.until(window().now.reset) })} /></If>
                      </View>
                    );
                  }}
                </Each>
              </View>
            </Line>
          )}
        </Each>
        <If when={cooling().length}>
          <Line label={t("panel.cooling", { n: cooling().length })} page="channels"><Icon name="time" size="sm" tone="yellow" /><Label size="xs" tone="yellow" grow text={t("panel.cooling", { n: cooling().length })} /><Label size="xs" tone="muted" text={t("panel.soonest", { time: T.brief(Math.min(...cooling().map((one) => one.status.until_ms)) - Date.now()) })} /></Line>
        </If>
      </Part>
    </If>
  );
}

function Balance() {
  /** 快没钱的在前，然后剩得少的在前。站点共用的余额一个站点一行。 */
  const list = computed(() => {
    const told = new Set<number>();
    return channels().filter((one) => one.enabled).flatMap((channel) => {
      const id = sharingSite(channel.id);
      if (id === undefined) return pursesOf(channel.accounts).map((purse) => ({ id: channel.id, name: channel.name, brands: brandsOf(channel), purse }));
      if (told.has(id)) return [];
      told.add(id);
      const site = groupOf().get(channel.id)!.site;
      return pursesOf(sharedBalance(id)!).map((purse) => ({ id, name: site.name, brands: [siteBrand(site.kind)], purse }));
    }).sort((a, b) => Number(b.purse.low) - Number(a.purse.low) || a.purse.left - b.purse.left);
  });
  return (
    <If when={list().length}>
      <Part icon="balance" title={t("common.balance")} rest={list().length - 2} page="channels">
        <Each of={list().slice(0, 2)} key={(one) => `${one.id} ${one.purse.currency}`}>
          {(one) => <Line label={one().name} page={channelAt(one().id)}><Brands names={one().brands} /><Label grow text={one().name} /><Money strong sign={SIGN[one().purse.currency] ?? `${one().purse.currency} `} value={one().purse.left} tone={one().purse.low ? "yellow" : undefined} /></Line>}
        </Each>
      </Part>
    </If>
  );
}

/** 固定在底部按钮上面，内容再多也看得见。闲着只占一行，来了请求往上长，上面的不跳。 */
function Running() {
  const list = computed(() => [...flying().values()].filter((one) => !one.ended).sort((a, b) => b.since - a.since));
  return (
    <Part icon={list().length ? "spin" : "ok"} title={list().length ? `${t("requests.running")} ${list().length}` : t("panel.idle")} rest={list().length - 2} page="requests">
      <Each of={list().slice(0, 2)} key={(one) => one.row.id}>
        {(one) => <Line label={t("common.see_of", { name: one().row.model })} page={requestsAt({ model: one().row.model, channel: one().row.channel_id ? String(one().row.channel_id) : "" })}><Brand name={modelBrand(one().row.model)} /><View class="min-w-0 shrink"><Label text={one().row.model} tip={one().row.model} /></View><View class="ml-auto min-w-10 shrink-1000 flex-row justify-end"><Label size="xs" tone="muted" text={one().row.channel} tip={one().row.channel} /></View><Text class="w-11 text-right text-xs tabular-nums text-foreground">{`${Math.max(0, Math.floor((now() - one().since) / 1000))} s`}</Text></Line>}
      </Each>
    </Part>
  );
}

const Failed = (props: { row: Row }) => (
  <View class="shrink-0 border-t border-line py-1">
    <Line label={t("panel.last_failed")} page={`requests/${props.row.id}`}><Icon name={RESULT[props.row.result].icon} size="sm" tone={RESULT[props.row.result].tone} label={t("panel.last_failed")} /><View class="min-w-10 shrink-1000"><Label size="xs" tone={RESULT[props.row.result].tone} text={errorText(props.row.error) || RESULT[props.row.result].text} tip={errorText(props.row.error)} /></View><View class="ml-auto min-w-0 shrink"><Label size="xs" tone="muted" text={props.row.channel} tip={props.row.channel} /></View><Text class="shrink-0 text-xs tabular-nums text-muted-foreground">{T.ago(props.row.time_ms)}</Text></Line>
  </View>
);

/** 第一把能用的客户端密钥，按下时才取。 */
async function key() {
  const { clients } = await call<{ clients: { id: string; enabled: boolean; usable: boolean }[] }>("GET", "state");
  const client = clients.find((one) => one.enabled && one.usable);
  if (!client) throw new Error(t("panel.no_key"));
  return (await call<{ key: string }>("GET", `clients/${encodeURIComponent(client.id)}/key`)).key;
}

export function Panel() {
  let stop = () => {};
  let unfollow = () => {};
  // 先用上次存的语言，再跟着配置走。
  restore().catch((error) => console.warn("language", error)).then(enter).then(() => { stop = watch(); const words = followPlugins(), language = followHello(); unfollow = () => { words(); language(); }; }).catch((error) => problem.set(why(error)));
  cleanup(() => { stop(); unfollow(); });
  const banner = () => { const found = banners().find((one) => one.level === "error"); return found && say(found.say); };
  const trouble = () => problem() || (locked() ? t("panel.locked") : !online() ? t("panel.offline") : banner()) || "";
  return (
    <View class="flex-1 bg-card">
      <View class="h-12 shrink-0 flex-row items-center gap-2 px-4">
        <View class="size-6 items-center justify-center rounded-(--radius) bg-primary"><Text class="font-semibold text-primary-foreground">e</Text></View>
        <Text class="text-base font-semibold text-foreground">elainahub</Text>
        <If when={shown() || trouble()}><View class="ml-1 flex-row items-center gap-1.5"><View class={`size-1.5 rounded-full ${trouble() ? "bg-destructive" : "bg-success"}`} /><Label size="xs" tone={trouble() ? "red" : "muted"} text={trouble() ? t("panel.trouble") : t("panel.ok")} /></View></If>
      </View>
      <If when={trouble()}><View class="px-4 pb-2"><Label size="xs" tone="red" wrap text={trouble()} /></View></If>
      <If when={shown()} else={<View class="flex-1 px-4"><Label tone="muted" text={problem() ? "" : t("panel.loading")} /></View>}>
        {(data) => (
          <>
            <Numbers sum={data().today} />
            <Hours list={data().hours} />
            <Scroll class="mt-3 min-h-0 flex-1">
              <If when={phase() === "ready" && !channels().length}><Part icon="channels" title={t("nav.channels")} rest={0} page="channels"><Line label={t("channels.add")} page="channels/new"><Icon name="plus" size="sm" tone="brand" /><Label tone="brand" text={t("channels.add")} /></Line></Part></If>
              <Trouble />
              <If when={data().failed}>{(row) => <Failed row={row()} />}</If>
              <Quota /><Balance />
            </Scroll>
            <Running />
          </>
        )}
      </If>
      <View class="shrink-0 flex-row items-center gap-1 border-t border-border py-2.5 pl-4 pr-3">
        <Button text={t("panel.open_admin")} icon="external" variant="primary" onPress={() => open("")} />
        <View class="flex-1" />
        <Label size="xs" tone="muted" mono text={url.replace("http://", "")} />
        <CopyButton text={url} label={t("panel.copy_address")} />
        <CopyButton icon="key" text={key} label={t("panel.copy_key")} />
      </View>
      <Toaster />
    </View>
  );
}
