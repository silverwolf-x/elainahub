import { t } from "nsh/i18n";
import { cleanup, computed, effect, signal, untracked, View, windowSize } from "nsh";
import { firstOf, getState, getValues, listen, online, rateOf } from "../api";
import * as T from "../text";
import { route, setQuery } from "../shell/routes";
import { RANGES } from "../span";
import { Bar, Button, Client, ColumnPicker, complain, createLayout, DataTable, Empty, FilterTag, Icon, IconButton, Label, Mini, type Option, Pager, Popup, RangePicker, SearchField, Segmented, Select, StateMark, statColumns, type StatItem, Stats, Switch, Tap, transportPill } from "../ui";
import { Cached, card, columns, protocolName, RESULT, short } from "./requests/cells";
import { Detail } from "./requests/Detail";
import { active, all, at, auto, busy, change, clear, custom, filtered, inside, type Kind, KINDS, leaveSession, mark, merged, newest, open, opened, own, phase, pick, pickCustom, pickRange, problem, query, range, refresh, reload, resize, rows, session, showNew, showOwn, size, SIZES, sort, sortBy, sum, toggle, top, totals, turnTo, waiting } from "./requests/state";

const narrow = () => windowSize().width < 760;
const layout = createLayout("requests");
const NAMES: Record<Kind, string> = { get model() { return t("common.model"); }, get channel() { return t("common.channel"); }, get account() { return t("common.account"); }, get client() { return t("requests.client"); }, get effort() { return t("requests.effort"); }, get protocol() { return t("common.api"); }, get transport() { return t("requests.transport"); }, get status() { return t("requests.status"); }, get result() { return t("requests.result"); }, get class() { return t("requests.class"); }, get key() { return t("common.key"); }, get unpriced() { return t("common.price"); } };
/** 筛选栏里的按钮，按这个顺序排。result 那个按钮叫“状态”，结果和状态码都在里面。没有按钮的条件筛上后显示成标签。 */
const PICKS = ["channel", "model", "account", "result", "protocol", "transport", "effort", "key", "client"] as const;
const TAGS = ["class", "unpriced"] as const;
const FIXED: Partial<Record<Kind, Option[]>> = {
  effort: [...["none", "minimal", "low", "medium", "high", "xhigh", "max"].map((value) => ({ value, text: value })), { value: "unset", get text() { return t("requests.unset"); } }],
  protocol: (["chat", "responses", "messages", "gemini"] as const).map((value) => ({ value, text: protocolName(value) })),
  class: [{ value: "compaction", get text() { return t("requests.compaction"); } }],
  unpriced: [{ value: "1", get text() { return t("common.unpriced"); } }],
  transport: (["ws", "stream", "sync"] as const).map((value) => ({ value, get text() { return transportPill(value).text; } })),
  status: ["200", "400", "401", "402", "403", "404", "408", "429", "500", "502", "503", "504", "529"].map((value) => ({ value, text: value })),
  result: [{ value: "ok", get text() { return t("requests.ok"); } }, { value: "error", get text() { return t("requests.not_ok"); } }, ...(["empty", "canceled", "incomplete"] as const).map((value) => ({ value, get text() { return RESULT[value].text; } }))],
};
/** 能选的模型、渠道、账号、客户端和密钥。进页面时取一次。 */
const known = signal<Partial<Record<Kind, Option[]>>>({});
async function learnOptions() {
  try {
    const [models, clients, state] = await Promise.all([getValues("model"), getValues("client"), getState()]);
    const plain = (list: string[]) => list.map((value) => ({ value, text: value }));
    known.set({
      model: plain(models), client: plain(clients), key: plain(state.clients.map((one) => one.id)),
      channel: state.channels.map((one) => ({ value: String(one.id), text: one.name })),
      account: state.channels.flatMap((channel) => channel.accounts.map((one) => ({ value: String(one.id), text: T.accountName(one), group: channel.name }))),
    });
  } catch (error) {
    complain(error);
  }
}
/** 正在筛的那个可能已经删了，名字从手上的请求里找。 */
function gone(kind: Kind, value: string) {
  const row = all()[0];
  if (kind === "channel") return row?.channel || t("common.deleted_channel");
  return kind === "account" ? row?.account || t("common.deleted_account") : value;
}
const options = (kind: Kind): Option[] => {
  const list = FIXED[kind] ?? known()[kind] ?? [];
  const now = query()[kind];
  return now && !list.some((one) => one.value === now) ? [...list, { value: now, text: gone(kind, now) }] : list;
};
const nameOf = (kind: Kind) => options(kind).find((one) => one.value === query()[kind])?.text ?? query()[kind];

/** 顶栏右边：断线提示、新请求、时间范围。 */
export function RequestsHead() {
  return (
    <>
      <If when={!online()}><StateMark icon="warn" tone="red" text={narrow() ? t("requests.offline_short") : t("requests.offline")} /></If>
      <If when={waiting() > 0}><Button size="sm" variant="primary" icon="up" text={t("requests.new_n", { n: waiting() })} onPress={showNew} /></If>
      <If when={!narrow()}><View><Range /></View></If>
    </>
  );
}
/** 选中的那段时间写全要 160 宽，顶栏放不下时写在页面最上面。 */
const tight = () => windowSize().width < 1100;
const stretch = () => { const one = custom(); return one ? T.stretch(one.since, one.until) : ""; };
const Range = () => <Segmented label={t("common.range")} value={range()} options={RANGES} onChange={pickRange}><RangePicker value={custom()} text={(!tight() && stretch()) || t("ui.custom")} onChange={pickCustom} /></Segmented>;

function numbers(): StatItem[] {
  const now = totals();
  const none = { value: "–", tone: "faint" as const };
  const tokens = (n: number) => { const got = T.parts("tokens", n); return { value: got.int + got.frac, unit: got.unit }; };
  const seconds = (ms: number | null) => (ms === null ? none : { value: (ms / 1000).toFixed(1), unit: " s" });
  const usage = now?.usage;
  const rate = usage ? rateOf(usage) : null;
  const first = now && firstOf(now);
  return [
    { key: "count", label: session() ? t("requests.turns") : t("nav.requests"), icon: "requests", ...(now ? { value: T.count(now.count) } : none), note: now?.failed ? <Tap label={t("requests.only_failed")} onPress={() => toggle("result", "error")}><Mini icon="bad" tone="red" text={T.count(now.failed)} tip={t("common.failed_n", { n: now.failed })} /></Tap> : undefined },
    { key: "cost", label: t("common.cost"), icon: "cost", tip: t("common.list_price"), ...(now?.cost_usd == null ? none : { sign: "$", value: T.cash(now.cost_usd) }),
      note: (
        <>
          <If when={now?.cost_unknown}>{(n) => <View class="shrink-0"><Tap label={t("requests.only_unpriced")} onPress={() => toggle("unpriced", "1")}><Mini icon="warn" tone="yellow" text={T.count(n())} tip={t("common.unpriced_n", { n: n() })} /></Tap></View>}</If>
          <If when={now?.cost_partial}>{(n) => <Mini icon="warn" tone="yellow" text={`≈${T.count(n())}`} tip={`${t("requests.partial_n", { n: n() })}\n${t("requests.bill_partial")}`} />}</If>
          <If when={now?.compactions}>{(n) => { const said = () => [t("requests.compactions", { n: n() }), now?.compaction_cost_usd == null ? "" : T.money(now.compaction_cost_usd)].join(" ").trim(); return <View class="shrink-0"><Tap label={`${said()}\n${t("requests.only_compaction")}`} onPress={() => toggle("class", "compaction")}><Mini icon="log" text={T.count(n())} tip={said()} /></Tap></View>; }}</If>
        </>
      ) },
    { key: "input", label: t("common.input"), icon: "input", ...(usage ? tokens(usage.input + usage.cache_read + usage.cache_write) : none), note: <><If when={usage?.cache_read}>{(n) => <Cached kind="read" text={T.tokens(n())} />}</If><If when={usage?.cache_write}>{(n) => <Cached kind="write" text={T.tokens(n())} />}</If></> },
    { key: "output", label: t("common.output"), icon: "output", ...(usage ? tokens(usage.output) : none), note: <If when={usage?.reasoning}>{(n) => <Mini icon="reasoning" text={T.tokens(n())} tip={t("requests.reasoning_tokens")} />}</If> },
    { key: "rate", label: t("common.cache_rate"), icon: "cache", tip: T.bands("cache"), ...(rate === null ? none : { value: (rate * 100).toFixed(1), unit: "%", tone: T.level.cache(rate) }), note: rate === null ? undefined : <Bar label={t("common.cache_rate")} value={rate} tone={T.level.cache(rate)} /> },
    { key: "first", label: t("common.ttft"), icon: "firstToken", tip: T.bands("first"), ...seconds(first ?? null), ...(first ? { tone: T.level.first(first) } : {}), note: now?.count ? <Mini icon="duration" text={T.duration(now.duration_sum_ms / now.count)} tip={t("requests.avg_time")} /> : undefined },
  ];
}
function Talk() {
  const lasting = () => { const now = totals(); return now?.first_ms && now.last_ms ? T.lasted(now.last_ms - now.first_ms) : "–"; };
  return (
    <View class="min-h-8 flex-row flex-wrap items-center gap-x-4 gap-y-1">
      <View class="flex-row items-center gap-1.5"><Icon name="sessions" tone="muted" /><Label strong text={t("requests.session_n", { id: short(session() ?? "") })} /></View>
      <If when={all()[0]?.client}>{(name) => <Client name={name()} />}</If>
      <Label tone="muted" text={t("requests.started", { time: totals()?.first_ms ? T.clock(totals()!.first_ms!) : "–" })} /><Label tone="muted" text={t("requests.lasted", { time: lasting() })} />
      <If when={totals()?.account_changes} else={<Label tone="muted" text={t("requests.same_account")} />}>{(times) => <StateMark icon="warn" tone="yellow" text={t("requests.switched", { n: times() })} />}</If>
      <View class="flex-1" /><Button size="sm" icon="close" text={t("requests.see_all")} onPress={leaveSession} /><If when={!narrow()}><ColumnPicker layout={layout} columns={columns} /></If>
    </View>
  );
}
/** 一个按钮。结果和状态码合成“状态”，值前面带上是哪一组。 */
function Pick(props: { kind: (typeof PICKS)[number]; class?: string }) {
  const state = () => props.kind === "result";
  const label = () => (state() ? t("common.status") : NAMES[props.kind]);
  const list = () => (state()
    ? (["result", "status"] as const).flatMap((kind) => options(kind).map((one) => ({ value: `${kind}:${one.value}`, text: one.text, group: kind === "result" ? NAMES.result : NAMES.status })))
    : options(props.kind));
  const value = () => {
    if (!state()) return query()[props.kind] || null;
    const { result, status } = query();
    return result ? `result:${result}` : status ? `status:${status}` : null;
  };
  const choose = (next: string | null) => {
    if (!state()) return pick(props.kind, next ?? "");
    if (!next) return change({ result: "", status: "" });
    const [kind, one] = next.split(":");
    pick(kind as Kind, one);
  };
  return <Select class={props.class} filter clearable searchable={list().length > 8} label={label()} value={value()} options={list()} onChange={choose} />;
}
/** 只有一个可选值的筛了也没区别，没在筛就不显示。 */
const shown = () => PICKS.filter((kind) => kind === "result" || !!query()[kind] || options(kind).length > 1);
/** 正在用的条件显示成可以去掉的标签。 */
const Chosen = (props: { kinds: readonly Kind[] }) => (
  <Each of={props.kinds.filter((kind) => query()[kind])} key={(kind) => kind}>{(kind) => <FilterTag name={NAMES[kind()]} value={nameOf(kind())} onRemove={() => pick(kind(), "")} />}</Each>
);
const Clear = () => <If when={active().length || query().q}><Button size="sm" variant="ghost" text={t("common.clear_filters")} onPress={clear} /></If>;
/** 看一场对话时没有筛选栏，正在用的条件单独排一行。 */
const Tags = () => (
  <If when={active().length || query().q}>
    <View class="flex-row flex-wrap items-center gap-1.5">
      <If when={query().q}>{(q) => <FilterTag name={t("common.search")} value={q()} onRemove={() => change({ q: "" })} />}</If>
      <Chosen kinds={KINDS} />
      <Clear />
    </View>
  </If>
);
function Filters() {
  return (
    <View class="flex-row items-start gap-2">
      <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
        <SearchField class={narrow() ? "min-w-0 flex-1" : "w-56"} value={query().q ?? ""} placeholder={t("requests.search")} onChange={(q) => change({ q }, "replace")} />
        <If when={narrow()} else={<Each of={shown()} key={(kind) => kind}>{(kind) => <Pick kind={kind()} />}</Each>}>
          <Popup label={t("requests.filters")} text={t("requests.filters")} n={active().length}>
            <View class="w-64 max-w-full gap-2"><Each of={shown()} key={(kind) => kind}>{(kind) => <Pick kind={kind()} class="w-full" />}</Each></View>
          </Popup>
        </If>
        <Chosen kinds={TAGS} />
        <Clear />
      </View>
      <View class="h-8 shrink-0 flex-row items-center gap-2">
        <Switch label={t("requests.own")} text={t("requests.own")} on={own()} onChange={showOwn} />
        <If when={!narrow()}><ColumnPicker layout={layout} columns={columns} /></If>
      </View>
    </View>
  );
}
function Blank() {
  const wider = () => <If when={!session() && range() !== "all"}><Button variant="primary" text={t("requests.all_time")} onPress={() => pickRange("all")} /></If>;
  return (
    <If when={phase() === "ready"} else={<Empty icon="spin" title={t("requests.loading")} />}>
      <If when={active().length || query().q} else={<Empty icon="requests" title={session() ? t("requests.empty_session") : t("common.no_requests_in_range")}>{wider()}</Empty>}><Empty title={t("requests.no_match")}><View class="flex-row items-center gap-2">{wider()}<Button text={t("common.clear_filters")} onPress={clear} /></View></Empty></If>
    </If>
  );
}
/** 表格底下：翻页，第 1 页还有要不要自动刷新。 */
const Foot = () => (
  <Pager page={at()} size={size()} sizes={SIZES} total={totals()?.count ?? null} busy={busy()} onPage={turnTo} onSize={resize}>
    <If when={newest() && at() === 1}><IconButton icon={auto() ? "pause" : "play"} label={auto() ? t("requests.auto_off") : t("requests.auto_on")} onPress={() => auto.update((on) => !on)} /></If>
  </Pager>
);

export function Requests() {
  const offset = signal(0);
  void learnOptions();
  // 地址里带编号（托盘面板点过来的）就打开那一条；关掉或换了一条，编号也从地址里去掉。
  const linked = computed(() => Number(route().args[0]) || 0);
  effect(() => { const id = linked(); if (id) untracked(() => open(id)); });
  effect(() => { const id = opened()?.id; untracked(() => { if (linked() && linked() !== id) setQuery(query(), "replace", []); }); });
  effect(() => { void query(); size(); untracked(() => void reload()); });
  effect(() => { filtered(); untracked(() => void sum()); });
  effect(() => {
    const hold = newest() && at() === 1 && (!auto() || inside() || offset() > 8 || !!opened());
    untracked(() => mark.set(hold ? mark() ?? merged()[0]?.id ?? null : null));
  });
  cleanup(() => inside.set(false));
  cleanup(listen((event) => {
    if (event === "open" && phase() === "failed") { void reload(); void sum(); }
    else if (event === "open" || event === "request" || event === "costs" || event === "totals") refresh();
  }));
  return (
    <If when={phase() !== "failed"} else={<Empty icon="warn" title={t("requests.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={() => { void reload(); void sum(); }} /></Empty>}>
      <If when={narrow()}><Range /></If>
      <If when={tight() ? stretch() : ""}>{(text) => <Label size="xs" tone="muted" text={text()} />}</If>
      <Stats columns={narrow() ? 3 : statColumns()} items={numbers()} />
      <If when={session()} else={<Filters />}><Talk /><Tags /></If>
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
        {/* 指着行时不插新行，免得点到别的行。鼠标点行也会带来焦点，那时指针已经在里面，移开就放开。 */}
        <View class="min-h-0 flex-1" onMouseEnter={() => inside.set(true)} onMouseLeave={() => inside.set(false)} onFocusIn={() => inside.set(true)} onFocusOut={() => inside.set(false)}>
        <DataTable label={t("nav.requests")} twoLines rows={rows()} columns={columns} layout={layout} sort={sort()} onSort={sortBy} card={card} onRow={(row) => open(row.id)} onOffset={offset.set} topKey={top()} ruled={(row) => !!session() && !!row.compact} empty={<Blank />} />
          <If when={inside() && at() === 1 && waiting() > 0}><View class="absolute right-3 top-10"><Button size="sm" variant="primary" icon="up" text={t("requests.new_n", { n: waiting() })} onPress={showNew} /></View></If>
        </View>
        <Foot />
      </View>
      <Detail />
    </If>
  );
}
