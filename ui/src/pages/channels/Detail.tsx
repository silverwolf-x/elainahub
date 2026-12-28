import { t } from "nsh/i18n";
import { Scroll, signal, View, windowSize } from "nsh";
import type { Channel } from "../../api";
import { go, setQuery } from "../../shell/routes";
import * as T from "../../text";
import { Button, Card, Icon, IconButton, Label, Mini, Protocols, SearchField, type StatItem, Stats, Tap, TextField } from "../../ui";
import { AccountDrawer } from "./Account";
import { AccountBatch, Accounts } from "./Accounts";
import { Fleet, gaugeOf, Level, PrintLine, printOf, protocolsOf, pursesOf, SIGN, usable, windowName, windowsOf, windowTone } from "./cells";
import { FacesDialog } from "./Faces";
import { redetect, redetectable } from "./List";
import { Setup } from "./Setup";
import { busy, save, today } from "./state";
import { keyOf, runOf, test, testable, testing, VERDICT } from "./test";

const narrow = () => windowSize().width < 760;
/** 4.40s 拆成数字和小字的单位。 */
const split = (text: string) => { const [, value = text, unit = ""] = /^([\d.]+)(\D+)$/.exec(text) ?? []; return { value, unit }; };

function numbers(channel: Channel): StatItem[] {
  const now = today().channel.get(String(channel.id));
  const input = now ? now.usage.input + now.usage.cache_read + now.usage.cache_write : 0;
  const rate = now && input ? now.usage.cache_read / input : null;
  const none = { value: "–", tone: "faint" as const };
  const good = usable(channel.accounts).length;
  return [
    { key: "count", label: t("channels.requests_today"), icon: "requests", value: T.count(now?.requests ?? 0), note: now?.errors ? <Mini icon="bad" tone="red" text={T.count(now.errors)} tip={t("common.failed_n", { n: now.errors })} /> : undefined },
    { key: "cost", label: t("channels.cost_today"), icon: "cost", tip: t("common.list_price"), ...(now?.cost_usd == null ? none : { sign: "$", value: T.cash(now.cost_usd) }),
      note: now?.unpriced ? <Tap label={t("common.see_unpriced")} onPress={() => { go("requests"); setQuery({ channel: String(channel.id), unpriced: "1" }); }}><Mini icon="warn" tone="yellow" text={T.count(now.unpriced)} tip={t("common.unpriced_n", { n: now.unpriced })} /></Tap> : undefined },
    { key: "rate", label: t("common.cache_rate"), icon: "cache", ...(rate == null ? none : { value: (rate * 100).toFixed(1), unit: "%", tone: T.level.cache(rate) }), note: now?.usage.cache_read ? <Mini icon="cache" text={T.tokens(now.usage.cache_read)} tip={t("common.cache_read")} /> : undefined },
    { key: "first", label: t("common.ttft"), icon: "firstToken", ...(now?.ttft_ms == null ? none : { ...split(T.duration(now.ttft_ms)), tone: T.level.first(now.ttft_ms) }), note: now?.tokens_per_s != null ? <Mini icon="speed" text={T.speed(now.tokens_per_s)} tip={t("channels.speed")} /> : undefined },
    { key: "ok", label: t("channels.usable_accounts"), icon: "account", value: String(good), unit: `/${channel.accounts.length}`, tone: good ? undefined : "red", note: channel.accounts.length ? <View class="flex-1"><Fleet accounts={channel.accounts} /></View> : undefined },
    ...windowsOf(channel.accounts).slice(0, 3).flatMap((label): StatItem[] => {
      const one = gaugeOf(channel.accounts, label);
      if (!one) return [];
      const tone = windowTone(one.used);
      return [{ key: label, label: windowName(label), icon: "quota", value: (one.used / 10).toFixed(0), unit: "%", tone, tip: one.tip, note: <><View class="flex-1"><Level value={one.used / 1000} tone={tone} /></View><If when={one.reset > Date.now()}><Mini icon="refresh" text={T.brief(one.reset - Date.now())} tip={t("channels.resets", { when: T.until(one.reset) })} /></If></> }];
    }),
    ...pursesOf(channel.accounts).slice(0, 2).map((one): StatItem => {
      const checked = Math.max(0, ...channel.accounts.map((account) => account.balance?.checked_ms ?? 0));
      return { key: one.currency, label: t("common.balance"), icon: "balance", sign: SIGN[one.currency] ?? `${one.currency} `, value: T.cash(one.left), tone: one.low ? "yellow" : undefined, note: checked ? <Mini icon="time" text={T.brief(Date.now() - checked)} tip={t("channels.checked_at", { ago: T.ago(checked) })} /> : undefined };
    }),
  ];
}

/** 指纹和接口，接在数字下面的一行。 */
function Facts(props: { channel: Channel }) {
  const editing = signal(false);
  const found = () => props.channel.discovery;
  return (
    <View class={`w-full border-t border-line ${narrow() ? "" : "flex-row"}`}>
      <View class={`min-h-12 flex-row items-center px-4 ${narrow() ? "" : "min-w-0 flex-1"}`}><PrintLine print={printOf(props.channel)} run={keyOf(props.channel.id)} hidden={props.channel.hidden} /></View>
      <View class={`min-h-12 flex-row flex-wrap items-center gap-2 px-4 ${narrow() ? "border-t border-line" : "border-l border-line"}`}>
        <Protocols compact ws={props.channel.websocket} list={protocolsOf(props.channel)} />
        <If when={protocolsOf(props.channel).includes("responses")}>
          <IconButton icon="ws" tone={props.channel.websocket ? "responses" : "faint"} label={t(props.channel.websocket ? "channels.ws_on" : "channels.ws_off")} onPress={() => void save([{ channel: props.channel.id, name: "websocket", value: !props.channel.websocket }], t(props.channel.websocket ? "channels.ws_disabled" : "channels.ws_enabled"))} />
        </If>
        <If when={found().latency_ms}>{(ms) => <Mini icon="duration" text={T.duration(ms())} tip={t("channels.latency_full", { time: T.duration(ms()) })} />}</If>
        <If when={found().checked_at_ms > 0}><Mini icon="time" text={T.brief(Date.now() - found().checked_at_ms)} tip={t("channels.detected_at", { ago: T.ago(found().checked_at_ms) })} /></If>
        <If when={redetectable(props.channel)}>
          <IconButton icon="edit" label={t("channels.edit_faces")} onPress={() => editing.set(true)} />
          <IconButton icon="refresh" busy={busy()[`detect${props.channel.id}`]} label={t("channels.rediscover_tip")} onPress={() => void redetect(props.channel)} />
        </If>
      </View>
      <FacesDialog channel={props.channel} open={editing()} onClose={() => editing.set(false)} />
    </View>
  );
}

/** 一次先画这么多，长名单不拖慢打开。 */
const LIMIT = 60;
/** 模型和别名在一处：别名是客户端用左边的名字，发给上游的是右边的。 */
function Models(props: { channel: Channel }) {
  const word = signal("");
  const all = signal(false);
  const adding = signal(false);
  const from = signal("");
  const to = signal("");
  const models = () => props.channel.discovery.models;
  const list = () => models().filter((one) => one.toLowerCase().includes(word().trim().toLowerCase()));
  const aliases = () => Object.entries(props.channel.aliases).filter((pair) => pair.some((one) => one.toLowerCase().includes(word().trim().toLowerCase())));
  const put = (next: Record<string, string>, text: string) => save([{ channel: props.channel.id, name: "aliases", value: next }], text);
  const add = async () => {
    if (!from().trim() || !to().trim()) return;
    if (await put({ ...props.channel.aliases, [from().trim()]: to().trim() }, t("channels.alias_added"))) { from.set(""); to.set(""); adding.set(false); }
  };
  const cell = () => (windowSize().width < 760 ? "100%" : windowSize().width < 1180 ? "50%" : `${100 / 3}%` as const);
  return (
    <Card title={t("channels.models_title", { n: models().length })} icon="models" actions={
      <>
        <If when={models().length > 12}><SearchField class={narrow() ? "w-28" : "w-48"} label={t("channels.find_model")} placeholder={t("channels.find_model")} value={word()} onChange={word.set} /></If>
        <Button size="sm" icon="plus" text={t("channels.add_alias")} onPress={() => adding.update((now) => !now)} />
      </>
    }>
      <If when={adding()}>
        <View class="flex-row flex-wrap items-center gap-2">
          <TextField mono class="min-w-40 flex-1" label={t("channels.alias_from")} placeholder={t("channels.alias_from")} value={from()} onChange={from.set} onSubmit={add} />
          <Label tone="muted" text="→" />
          <TextField mono class="min-w-40 flex-1" label={t("channels.alias_to")} placeholder={t("channels.alias_to")} value={to()} onChange={to.set} onSubmit={add} />
          <Button text={t("common.add")} disabled={!from().trim() || !to().trim()} onPress={add} />
        </View>
      </If>
      <If when={list().length || aliases().length} else={<Label tone="muted" text={models().length ? t("common.no_match") : redetectable(props.channel) ? t("channels.not_read") : t("channels.no_models")} />}>
        <View class="-mx-2 flex-row flex-wrap">
          <Each of={aliases()} key={(one) => one[0]}>
            {(one) => (
              <View class="h-9 min-w-0 flex-row items-center gap-1.5 px-2" style={{ width: cell() }}>
                <Label text={one()[0]} tip={one()[0]} /><Icon name="to" size="xs" tone="muted" /><Label grow tone="muted" text={one()[1]} tip={one()[1]} />
                <IconButton icon="close" label={t("channels.alias_remove", { name: one()[0] })} onPress={() => void put(Object.fromEntries(Object.entries(props.channel.aliases).filter(([name]) => name !== one()[0])), t("channels.alias_removed"))} />
              </View>
            )}
          </Each>
          <Each of={all() ? list() : list().slice(0, LIMIT)} key={(one) => one}>{(one) => <View class="h-9 px-2" style={{ width: cell() }}><Model channel={props.channel} model={one()} /></View>}</Each>
        </View>
        <If when={!all() && list().length > LIMIT}><View class="flex-row"><Button size="sm" variant="ghost" text={t("channels.more_n", { n: list().length - LIMIT })} onPress={() => all.set(true)} /></View></If>
      </If>
    </Card>
  );
}
function Model(props: { channel: Channel; model: string }) {
  const key = () => keyOf(props.channel.id, undefined, props.model);
  const got = () => runOf(key());
  return (
    <View class="h-9 min-w-0 flex-row items-center gap-1.5">
      <Label grow text={props.model} tip={props.model} />
      <If when={got()?.error} else={<If when={got()?.got}>{(one) => <Mini icon={VERDICT[one().verdict].icon} tone={VERDICT[one().verdict].tone} tip={VERDICT[one().verdict].text(one().model, one().top[0]?.[0] ?? "")} />}</If>}>{(why) => <Mini icon="bad" tone="red" tip={t("channels.test_error", { why: why() })} />}</If>
      <IconButton icon="test" disabled={!testable(props.channel)} busy={testing(key())} label={t("channels.test_model", { name: props.model })} onPress={() => void test(props.channel, undefined, props.model)} />
    </View>
  );
}

export function Detail(props: { channel: Channel }) {
  const items = () => numbers(props.channel);
  return (
    <>
      <Scroll class="min-h-0 flex-1" contentClass="gap-3 pb-20">
        <Stats columns={narrow() ? 2 : windowSize().width < 1180 ? 4 : items().length} items={items()}><Facts channel={props.channel} /></Stats>
        <Accounts channel={props.channel} />
        <Models channel={props.channel} />
        <Setup channel={props.channel} />
      </Scroll>
      <AccountBatch channel={props.channel} />
      <AccountDrawer channel={props.channel} />
    </>
  );
}
