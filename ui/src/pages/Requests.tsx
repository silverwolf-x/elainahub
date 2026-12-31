import { widthOf } from "../ui/tokens";
import { t } from "nsh/i18n";
import { batch, cleanup, computed, effect, type JSX, locale, signal, untracked, View, windowSize } from "nsh";
import { firstOf, getState, getValues, inputOf, listen, online, paceOf, rateOf } from "../api";
import * as T from "../text";
import { route, setQuery } from "../shell/routes";
import { RANGES } from "../span";
import { Button, ColumnPicker, complain, DataTable, Empty, FilterTag, IconButton, Label, Mini, Offset, type Option, Pager, Popup, PROTOCOLS, protocolPill, RangePicker, SearchField, Segmented, Select, Shown, StateMark, Switch, Tap, type Tone, transportPill } from "../ui";
import { Cached, card, columns, layout, RESULT, short } from "./requests/cells";
import { CostBreakdown, COST_FILTERS, costName } from "./requests/Cost";
import { Detail } from "./requests/Detail";
import { active, all, at, auto, busy, change, clear, custom, filtered, inside, type Kind, loadedPage, mark, merged, newest, open, opened, own, phase, pick, pickCustom, pickRange, problem, query, range, refresh, refreshCosts, reload, resize, rows, showNew, showOwn, size, SIZES, sort, sortBy, sum, toggle, topRevision, totals, totalsProblem, turnTo, waiting } from "./requests/state";

const narrow = () => windowSize().width < 760;
const NAMES: Record<Kind, string> = { get model() { return t("common.model"); }, get channel() { return t("common.channel"); }, get account() { return t("common.account"); }, get client() { return t("requests.client"); }, get effort() { return t("requests.effort"); }, get protocol() { return t("common.api"); }, get transport() { return t("requests.transport"); }, get status() { return t("requests.status"); }, get result() { return t("requests.result"); }, get class() { return t("requests.class"); }, get key() { return t("common.key"); }, get cost_state() { return t("common.cost"); }, get session() { return t("requests.session"); } };
/** 筛选栏里的按钮，按这个顺序排。result 那个按钮叫“状态”，结果和状态码都在里面。 */
const PICKS = ["channel", "model", "account", "result", "class", "protocol", "transport", "effort", "key", "client", "cost_state"] as const;
const FIXED: Partial<Record<Kind, Option[]>> = {
  effort: [...["none", "minimal", "low", "medium", "high", "xhigh", "max"].map((value) => ({ value, text: value })), { value: "unset", get text() { return t("requests.unset"); } }],
  protocol: PROTOCOLS.map((value) => ({ value, text: protocolPill(value).text })),
  class: [
    { value: "compaction", get text() { return t("requests.compaction"); } },
    { value: "subagent", get text() { return t("requests.subagent"); } },
  ],
  cost_state: COST_FILTERS.map((value) => ({ value, get text() { return costName(value); } })),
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
  if (kind === "session") return short(value);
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

/** 合计里的一项：名字、数，后面跟能点来筛的小数字。 */
const Figure = (props: { name: string; value: string | null; tone?: Tone; tip?: string; children?: JSX.Element }) => (
  <View class="h-6 flex-row items-center gap-1.5"><Label size="xs" tone="muted" text={props.name} /><Label strong tone={props.value === null ? "faint" : props.tone} text={props.value ?? "–"} tip={props.tip} />{props.children}</View>
);
/** 符合当前筛选的全部请求合起来，不管翻到第几页。走势和构成在仪表盘看。 */
function Tally() {
  const expanded = signal(false);
  const usage = () => totals()?.usage;
  const rate = () => { const one = usage(); return one ? rateOf(one) : null; };
  const first = () => { const now = totals(); return now && firstOf(now); };
  const speed = () => { const now = totals(); return now && paceOf(now); };
  // 合计按原始条数，点开的列表里重发并成一行，会少一些。
  const folded = () => { const now = totals(); return now && now.rows < now.count ? t("requests.folded_note") : ""; };
  const tokens = (n: number | undefined) => (n === undefined ? null : T.tokens(n));
  const compactions = () => [t("requests.compactions", { n: totals()?.compactions ?? 0 }), totals()?.compaction_cost_usd == null ? "" : T.money(totals()!.compaction_cost_usd!)].join(" ").trim();
  return (
    <View role="group" accessibilityLabel={t("requests.filtered_sum")} class="flex-row flex-wrap items-center gap-x-3">
      <If when={narrow()} else={<Label size="xs" strong text={t("requests.filtered_sum")} />}>
        <IconButton hitSlop={9} icon={expanded() ? "up" : "down"} expanded={expanded()} label={t(expanded() ? "requests.collapse_sum" : "requests.expand_sum")} onPress={() => expanded.update(value => !value)} />
      </If>
      <If when={totalsProblem()}>{(error) => <StateMark icon="warn" tone="yellow" text={t(totals() ? "requests.totals_stale" : "requests.totals_failed")} tip={error()} />}</If>
      <Figure name={t("nav.requests")} value={totals() && T.count(totals()!.count)}>
        <If when={totals()?.failed}>{(n) => <Tap label={t("requests.only_failed")} onPress={() => toggle("result", "error")}><Mini icon="bad" tone="red" text={T.count(n())} tip={[t("common.failed_n", { n: n() }), folded()].filter(Boolean).join("\n")} /></Tap>}</If>
      </Figure>
      <Figure name={t("common.cost")} value={totals()?.cost_usd == null ? null : T.money(totals()!.cost_usd!)} tip={t("common.cost_note")}>
        <If when={totals()?.compactions}>{(n) => <Tap label={`${compactions()}\n${t("requests.only_compaction")}`} onPress={() => toggle("class", "compaction")}><Mini icon="log" text={T.count(n())} tip={compactions()} /></Tap>}</If>
      </Figure>
      <If when={!narrow() || expanded()}>
        <CostBreakdown counts={totals()?.cost_counts ?? {}} active={query().cost_state} note={folded()} onPick={(state) => toggle("cost_state", state)} />
        <Figure name={t("common.input")} value={tokens(usage() && inputOf(usage()!))}>
          <If when={usage()?.cache_read}>{(n) => <Cached kind="read" text={T.tokens(n())} />}</If><If when={usage()?.cache_write}>{(n) => <Cached kind="write" text={T.tokens(n())} />}</If>
        </Figure>
        <Figure name={t("common.output")} value={tokens(usage()?.output)}><If when={usage()?.reasoning}>{(n) => <Mini icon="reasoning" text={T.tokens(n())} tip={t("requests.reasoning_tokens")} />}</If></Figure>
        <Figure name={t("common.cache_rate")} value={rate() === null ? null : T.percent(rate()!, 1)} tone={T.level.cache(rate())} tip={T.bands("cache")} />
        <Figure name={t("common.ttft")} value={first() == null ? null : T.duration(first()!)} tone={T.level.first(first())} tip={`${T.bands("first")}\n${t("requests.success_only")}`} />
        <Figure name={t("requests.speed")} value={speed() == null ? null : T.speed(speed()!)} tip={t("requests.speed_window")} />
        <If when={narrow() || totals()?.duration_n}><Figure name={t("requests.avg_time")} value={totals()?.duration_n ? T.duration(totals()!.duration_sum_ms / totals()!.duration_n) : null} tip={`${t("requests.total_note")}\n${t("requests.success_only")}`} /></If>
      </If>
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
const Own = () => <Switch label={t("requests.own")} text={t("requests.own")} on={own()} onChange={showOwn} />;
function Filters() {
  const room = signal(0);
  // 不含右边的开关和列设置。选择器：边框和内距 22，间隔 7，箭头 12 或清除 18。
  const compact = computed(() => {
    let needed = 224;
    for (const kind of shown()) {
      const field = kind === "result" && query().status ? "status" : kind;
      const selected = !!query()[field];
      const text = selected ? nameOf(field) : kind === "result" ? t("common.status") : NAMES[kind];
      needed += 8 + 29 + (selected ? 18 : 12) + Math.min(160, widthOf(text, 14));
    }
    if (active().length || query().q) needed += 30 + widthOf(t("common.clear_filters"), 12);
    return room() < needed;
  });
  return (
    <View class="flex-row items-start gap-2">
      <View onLayout={({ bounds }) => room.set(bounds.size.width)} class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
        <SearchField class={narrow() ? "w-full" : compact() ? "min-w-0 flex-1" : "w-56"} value={query().q ?? ""} placeholder={t("requests.search")} onChange={(q) => change({ q }, "replace")} />
        <If when={compact()} else={<Each of={shown()} key={(kind) => kind}>{(kind) => <Pick kind={kind()} />}</Each>}>
          <Popup label={t("requests.filters")} text={t("requests.filters")} n={active().length}>
            <View class="w-64 max-w-full gap-2"><Each of={shown()} key={(kind) => kind}>{(kind) => <Pick kind={kind()} class="w-full" />}</Each></View>
          </Popup>
        </If>
        <If when={narrow()}><Clear /><View class="ml-auto"><Own /></View></If>
        <Chosen kinds={compact() ? active() : !options("class").some((option) => option.value === query().class) ? ["class", "session"] : ["session"]} />
        <If when={!narrow()}><Clear /></If>
      </View>
      <If when={!narrow()}><View class="h-8 shrink-0 flex-row items-center gap-2"><Own /><ColumnPicker layout={layout} columns={columns} /></View></If>
    </View>
  );
}
function Blank() {
  const wider = () => <If when={range() !== "all"}><Button variant="primary" text={t("requests.all_time")} onPress={() => pickRange("all")} /></If>;
  return (
    <If when={phase() === "ready"} else={<Empty icon="spin" title={t("requests.loading")} />}>
      <If when={active().length || query().q} else={<Empty icon="requests" title={t("common.no_requests_in_range")}>{wider()}</Empty>}><Empty title={t("requests.no_match")}><View class="flex-row items-center gap-2">{wider()}<Button text={t("common.clear_filters")} onPress={clear} /></View></Empty></If>
    </If>
  );
}
/** 表格底下：翻页，第 1 页还有要不要自动刷新。 */
const Foot = () => (
  <Pager page={at()} size={size()} sizes={SIZES} total={totals()?.rows ?? null} busy={busy()} onPage={turnTo} onSize={resize}>
    <If when={newest() && at() === 1}><IconButton icon={auto() ? "pause" : "play"} label={auto() ? t("requests.auto_off") : t("requests.auto_on")} onPress={() => auto.update((on) => !on)} /></If>
  </Pager>
);

export function Requests() {
  const kept = Offset();
  // 被别的页盖住时地址不是这一页的：不取数，也不记滚到哪。露出来再取一次，滚回原处。
  const front = Shown();
  const restoring = signal(true);
  const jump = computed(() => front() && restoring() && !busy() && phase() === "ready"
    ? { to: kept.from, done: () => restoring.set(false) }
    : undefined);
  void learnOptions();
  // 地址里带编号（托盘面板点过来的）就打开那一条；关掉或换了一条，编号也从地址里去掉。
  const linked = computed(() => (front() && Number(route().args[0])) || 0);
  effect(() => { const id = linked(); if (id) untracked(() => open(id)); });
  effect(() => { const id = opened()?.id; untracked(() => { if (linked() && linked() !== id) setQuery(query(), "replace", []); }); });
  effect(() => {
    if (!front()) return;
    void query();
    size();
    untracked(() => batch(() => { restoring.set(true); void reload(); }));
  });
  effect(() => { if (!front()) return; filtered(); untracked(() => void sum()); });
  // 列宽上限换档（窗口或侧栏变了）、换语言会重建表格，建好后滚回原处。
  effect(() => { locale(); columns.forEach((one) => one.maxWidth); untracked(() => restoring.set(true)); });
  let lastTop = untracked(topRevision);
  effect(() => {
    const next = topRevision();
    if (next === lastTop) return;
    lastTop = next;
    if (untracked(front)) batch(() => { kept.save(0); restoring.set(true); });
  });
  effect(() => {
    if (!front()) return;
    restoring(); // 取数后恢复位置时，按当前行重新决定要不要钉住。
    const hold = newest() && at() === 1 && (!auto() || inside() || kept.from() > 8 || !!opened());
    untracked(() => mark.set(hold ? mark() ?? merged()[0]?.id ?? null : null));
  });
  cleanup(() => inside.set(false));
  cleanup(listen((event) => {
    if (!front()) return;
    if (event === "open" && phase() === "failed") { void reload(); void sum(); }
    else if (event === "costs") refreshCosts();
    else if (event === "open" || event === "request" || event === "totals") refresh();
  }));
  return (
    <If when={phase() !== "failed"} else={<Empty icon="warn" title={t("requests.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={() => { void reload(); void sum(); }} /></Empty>}>
      <If when={narrow()}><Range /></If>
      <If when={tight() ? stretch() : ""}>{(text) => <Label size="xs" tone="muted" text={text()} />}</If>
      <Filters />
      <Tally />
      <If when={problem()}>{(error) => <StateMark icon="warn" tone="yellow" text={t("requests.load_failed")} tip={error()} />}</If>
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
        {/* 指着行时不插新行，免得点到别的行。鼠标点行也会带来焦点，那时指针已经在里面，移开就放开。 */}
        <View class="min-h-0 flex-1" onMouseEnter={() => inside.set(true)} onMouseLeave={() => inside.set(false)} onFocusIn={() => inside.set(true)} onFocusOut={() => inside.set(false)}>
        <DataTable align="center" fitPage={`${locale()} ${loadedPage()}`} label={t("nav.requests")} twoLines rows={rows()} columns={columns} layout={layout} sort={sort()} onSort={sortBy} card={card} onRow={(row) => open(row.id)} onOffset={(y) => { if (front() && !restoring()) kept.save(y); }} jump={jump()} empty={<Blank />} />
        </View>
        <Foot />
      </View>
      <If when={front()}><Detail /></If>
    </If>
  );
}
