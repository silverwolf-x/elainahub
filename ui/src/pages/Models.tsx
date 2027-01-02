import { t } from "nsh/i18n";
import { cleanup, computed, effect, List, signal, Storage, Text, View, windowSize } from "nsh";
import { listen, type Held, type Official, say } from "../api";
import { Jump } from "../shell/Jump";
import { go, toRequests } from "../shell/routes";
import * as T from "../text";
import { Amount, Brand, Button, Checkbox, complain, Confirm, Dialog, Empty, Field, FilterChip, FloatBar, Icon, IconButton, type IconName, keepOffset, Label, Mini, modelBrand, Pill, PressArea, SearchField, Segmented, Select, share, StateMark, Switch, TextField, textWidth, tip } from "../ui";
import { able, Caps, COMMON, sizeOf } from "./models/about";
import { KEYS, marks, Marks, perCall, vendorName } from "./models/cells";
import { Detail } from "./models/Detail";
import { channelName, New, naming } from "./models/Route";
import { accept, canFilter, change, custom, data, loadPrices, opened, ownPrice, priceOf, prices, priceProblem, pricingFor, problem, pulling, reload, setAuto, setPattern, split, turn } from "./models/state";
import { Cached } from "./requests/cells";

type Tab = "all" | "off" | "unpriced" | "held" | "loose" | "custom";
const narrow = () => windowSize().width < 760;
/** 列排不下时一个模型画两行。 */
const cards = () => windowSize().width < 1180;
const query = signal("");
const tab = signal<Tab>("all");
const adding = signal(false);
const confirming = signal<string[] | null>(null);

// 和网关归类时一样清理名字（src/channels/names.rs 的 clean）：规则比的是清理后的写法。
function cleaned(model: string) {
  const untag = (text: string) => text.replace(/^(\s*(\[[^\]]*\]|【[^】]*】))+/, "");
  return untag(untag(model).split("/").pop()!).trim().toLowerCase().replace(/(\d)p(?=\d)/g, "$1-")
    .replace(/[-._:@\s]+/g, "-").replace(/^-|-$/g, "").replace(/(-free)+$/, "").replace(/^(claude.*?)(-(free|thinking))+$/, "$1");
}
const literal = (model: string) => cleaned(model).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const rule = (name: string) => literal(name).replace(/(?<!\d)-|-(?!\d)/g, "-?");
const names = () => data()?.names ?? [];
const byName = computed(() => new Map(names().map((one) => [one.official, one])));
const looseByName = computed(() => new Map((data()?.unnamed ?? []).map((one) => [one.model, one])));
const heldByName = computed(() => new Map((prices()?.held ?? []).map((one) => [one.name, one])));
/** 关掉花费插件就没有价表，这时不说谁没有价格。 */
const unpriced = (one: Official) => !!prices() && !priceOf(one.official);
const has = (text: string) => text.toLowerCase().includes(query().trim().toLowerCase());
const shown = computed(() => names().filter((one) => (tab() !== "off" || !one.enabled) && (tab() !== "unpriced" || unpriced(one)) && (!canFilter() || able(one.about, canFilter()!)) && (has(one.official) || one.members.some((member) => has(member.model)))));
/** 厂商到它的模型。O(模型数)。 */
const groups = computed(() => {
  const out = new Map<string, Official[]>();
  for (const one of shown()) { const list = out.get(one.vendor); if (list) list.push(one); else out.set(one.vendor, [one]); }
  return out;
});
const folded = signal<ReadonlySet<string>>(new Set());
Storage.getItem("models.folded").then((text) => { if (text) folded.set(new Set(JSON.parse(text) as string[])); }).catch(complain);
const fold = (vendor: string) => { folded.set(flipped(folded(), vendor)); Storage.setItem("models.folded", JSON.stringify([...folded()])).catch(complain); };
const flipped = (set: ReadonlySet<string>, one: string) => { const next = new Set(set); if (!next.delete(one)) next.add(one); return next; };
/** 拍平成一张列表，第一个字母是哪种行：g 厂商，m 模型，h 价格待确认，l 没关联，c 自定义。 */
const rows = computed(() => {
  if (tab() === "held") return [...heldByName().keys()].filter(has).map((name) => `h${name}`);
  if (tab() === "loose") return [...looseByName().keys()].filter(has).map((name) => `l${name}`);
  const customs = () => (data()?.models ?? []).filter((one) => has(one.name)).map((one) => `c${one.name}`);
  if (tab() === "custom") return customs();
  /** 没关联的和自定义的也能请求到，“全部”里要有；关掉自动启用后，上游新来的停用名字多半没关联，“已禁用”里也要有。它们没有能力说明，按能力筛时不列。 */
  const rest = () => (canFilter() ? [] : tab() === "all" ? [...customs(), ...[...looseByName().keys()].filter(has).map((name) => `l${name}`)] : tab() === "off" ? looseOffNames().filter(has).map((name) => `l${name}`) : []);
  const vendors = [...groups().keys()].sort((a, b) => Number(!a) - Number(!b) || vendorName(a).localeCompare(vendorName(b)));
  return vendors.flatMap((vendor) => [`g${vendor}`, ...(folded().has(vendor) ? [] : groups().get(vendor)!.map((one) => `m${one.official}`))]).concat(rest());
}, { equals: (a, b) => a.length === b.length && a.every((one, i) => one === b[i]) });
const looseOffNames = () => (data()?.unnamed ?? []).filter((one) => !one.enabled).map((one) => one.model);
const listing = () => tab() === "all" || tab() === "off" || tab() === "unpriced";
const filtered = () => !!query().trim() || !!canFilter() || (listing() && tab() !== "all");
const clear = () => { query.set(""); canFilter.set(null); if (listing()) tab.set("all"); };

const picked = signal<ReadonlySet<string>>(new Set());
const chosen = () => shown().filter((one) => picked().has(one.official));
const named = (list: Official[]) => list.map((one) => ({ name: one.official, enabled: one.enabled }));
const channelNames = (ids: number[]) => [...new Set(ids)].map(channelName).join(t("models.sep"));

const dollars = (value: number) => { const got = T.parts("price", value, 3); return `${got.sign}${got.int}${got.frac}`; };

/** 从别的页来填价：切到“未定价”并打开这个型号。 */
export function showUnpriced(name: string) {
  query.set("");
  canFilter.set(null);
  tab.set("unpriced");
  opened.set(name);
  go("models");
}
/** 账单上点“填价”：打开这个模型的抽屉，填价表单直接展开。 */
export function showPriceForm(name: string) {
  query.set("");
  canFilter.set(null);
  tab.set("all");
  pricingFor.set(name);
  opened.set(name);
  go("models");
}

/** 顶栏右边：添加。看自定义时加的是自定义名字。 */
export const ModelsHead = () => <Button text={tab() === "custom" ? t("models.new_custom") : t("models.add")} icon="plus" variant="primary" onPress={() => (tab() === "custom" ? naming : adding).set(true)} />;

// ---- 列宽，表头和行共用
const COLS = { caps: 96, size: 72, price: 76, channels: 40, see: 26, end: 30 };
const GAP = 12;
const HEADS: { key: string; icon: IconName; readonly text: string; width: number }[] = [
  { key: "context", icon: "input", get text() { return t("models.context"); }, width: COLS.size }, { key: "output", icon: "output", get text() { return t("models.max_output"); }, width: COLS.size },
  { key: "in", icon: "input", get text() { return t("common.input"); }, width: COLS.price },
  { key: "cache", icon: "cache", get text() { return t("requests.cache_column"); }, width: COLS.price },
  { key: "out", icon: "output", get text() { return t("common.output"); }, width: COLS.price },
  { key: "search", icon: "search", get text() { return t("common.search"); }, width: COLS.price },
];
const tagsOf = (one: Official) => [...marks(priceOf(one.official)), ...(ownPrice(one.official) ? [{ text: t("models.own_price") }] : []), ...(one.changed ? [{ text: t("models.custom_rule") }] : [])];
/** 名称列：当前列表里最长的“名称 + 标签”。 */
const nameWidth = computed(() => Math.min(320, Math.max(160, ...shown().map((one) => textWidth(one.official) + tagsOf(one).reduce((sum, tag) => sum + 22 + textWidth(tag.text), 0)))));
const nameCell = () => share(nameWidth(), 1, 1);
const ROW = "group flex-row items-center gap-3 border-b border-line px-4";
const FOCUS = "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";

function Head() {
  const every = () => shown().length > 0 && shown().every((one) => picked().has(one.official));
  return (
    <View class="h-9 shrink-0 flex-row items-center gap-3 border-b border-border bg-head px-4">
      <Checkbox label={t("common.select_every")} on={every()} some={!every() && chosen().length > 0} onChange={() => picked.set(every() ? new Set() : new Set(shown().map((one) => one.official)))} />
      <Text class="text-xs text-muted-foreground" style={nameCell()}>{t("common.model")}</Text>
      <If when={!cards()}>
        <View class="items-center" style={share(COLS.caps, 0)}><Text class="text-xs text-muted-foreground">{t("models.abilities")}</Text></View>
        <Each of={HEADS} key={(one) => one.key}>
          {(one) => <View tooltip={tip(one().width === COLS.price ? t("models.price_note") : undefined)} class="flex-row items-center justify-end gap-1" style={share(one().width)}><Icon name={one().icon} size="sm" tone="muted" /><Text class="text-xs text-muted-foreground">{one().text}</Text></View>}
        </Each>
        <View class="items-end" style={share(COLS.channels)}><Text class="text-xs text-muted-foreground">{t("common.channel")}</Text></View>
      </If>
      <View style={{ width: COLS.see }} />
      <View style={{ width: COLS.end }} />
    </View>
  );
}

/** 高和模型那行一样，也是列表给没画过的行估的 40：矮一截的话，后退回来时上面有几行就偏几截。 */
function VendorRow(props: { name: string }) {
  const list = () => groups().get(props.name) ?? [];
  const n = () => list().filter((one) => picked().has(one.official)).length;
  const all = (on: boolean) => picked.update((set) => { const next = new Set(set); for (const one of list()) if (on) next.add(one.official); else next.delete(one.official); return next; });
  return (
    <View class={`h-10 bg-head ${ROW}`}>
      <Checkbox label={t("models.select_all", { name: vendorName(props.name) })} on={n() > 0 && n() === list().length} some={n() > 0 && n() < list().length} onChange={all} />
      <PressArea accessibilityLabel={vendorName(props.name)} expanded={!folded().has(props.name)} onPress={() => fold(props.name)} class={`h-full min-w-0 flex-1 flex-row items-center gap-2 ${FOCUS}`}>
        <If when={list()[0]}>{(one) => <Brand name={modelBrand(one().official)} size="sm" />}</If>
        <Label strong text={vendorName(props.name)} /><Text class="text-xs tabular-nums text-muted-foreground">{String(list().length)}</Text>
        <Icon name={folded().has(props.name) ? "next" : "down"} size="xs" tone="muted" />
      </PressArea>
      <Switch label={t("models.toggle_all", { name: vendorName(props.name) })} on={list().some((one) => one.enabled)} onChange={(on) => void turn(named(list()), on)} />
    </View>
  );
}

function ModelRow(props: { name: string }) {
  let last = byName().get(props.name)!;
  const one = computed(() => (last = byName().get(props.name) ?? last));
  const price = () => priceOf(one().official);
  const ids = () => [...new Set(one().members.map((member) => member.channel_id))];
  const tags = () => tagsOf(one());
  const limit = (n: number | null | undefined) => <Text class={`text-right text-sm tabular-nums ${n == null ? "text-faint" : "text-foreground"}`} style={share(COLS.size)}>{sizeOf(n)}</Text>;
  const price1 = (key: "in" | "out") => <View class="items-end" style={share(COLS.price)}><Amount kind="price" digits={3} value={price()?.[key]} /></View>;
  /** 上面读取，下面写入；都没有只写一个 –。 */
  const cache = () => (
    <View class="items-end" style={share(COLS.price)}>
      <If when={price()?.read != null || price()?.write != null} else={<Text class="text-sm text-faint">–</Text>}>
        <If when={price()?.read != null}><Cached kind="read" text={dollars(price()!.read!)} /></If>
        <If when={price()?.write != null}><Cached kind="write" text={dollars(price()!.write!)} /></If>
      </If>
    </View>
  );
  /** 上面对话里搜索，下面 Codex 单独搜索；都没有只写一个 –。 */
  const search = () => {
    const alone = () => price()?.alpha_search ?? price()?.search;
    const line = (usd: () => number | undefined, label: string) => <View tooltip={tip(label)}><Text class={`text-right text-xs tabular-nums ${usd() === undefined ? "text-faint" : "text-foreground"}`}>{perCall(usd())}</Text></View>;
    return (
      <View class="items-end" style={share(COLS.price)}>
        <If when={alone() !== undefined} else={<Text class="text-sm text-faint">–</Text>}>
          {line(() => price()?.search, t("models.search_chat"))}
          {line(alone, t("models.search_alone"))}
        </If>
      </View>
    );
  };
  const none = () => <Pill text={t("common.unpriced")} tone="yellow" tip={t("models.not_listed")} />;
  const title = () => <View class="min-w-0 flex-row items-center gap-2" style={cards() ? { flex: 1 } : nameCell()}><Label strong text={one().official} /><Marks list={tags()} /></View>;
  const box = () => <Checkbox focusable={false} label={t("models.select", { name: one().official })} on={picked().has(one().official)} onChange={() => picked.update((set) => flipped(set, one().official))} />;
  const see = () => t("common.see_of", { name: one().official });
  const requests = () => <IconButton icon="requests" label={see()} onPress={() => toRequests({ model: one().official })} />;
  const from = () => `${see()}\n${channelNames(ids()) || t("models.no_channel")}`;
  const enable = () => <Switch label={t("common.enable_name", { name: one().official })} on={one().enabled} onChange={(on) => void turn(named([one()]), on)} />;
  const paint = () => (picked().has(one().official) ? "bg-brand-soft" : "bg-card hover:bg-accent active:bg-muted");
  return (
    <View focusable accessibilityLabel={t("models.view", { name: one().official })} onPress={() => opened.set(one().official)} class={one().enabled ? "" : "opacity-60"}>
      <If when={cards()} else={
        <View class={`h-10 ${ROW} ${FOCUS} ${paint()}`}>
          {box()}{title()}
          <View class="items-center" style={share(COLS.caps, 0)}><Caps about={one().about} /></View>
          {limit(one().about?.context)}{limit(one().about?.output)}
          <If when={!unpriced(one())} else={<View class="items-end" style={share(COLS.price * 4 + GAP * 3, 4)}>{none()}</View>}>
            {price1("in")}{cache()}{price1("out")}{search()}
          </If>
          <View style={share(COLS.channels)}><Jump label={from()} query={{ model: one().official }} class="items-end"><Text class={`text-right text-sm tabular-nums ${ids().length ? "text-foreground" : "text-faint"}`}>{ids().length ? String(ids().length) : "–"}</Text></Jump></View>
          {requests()}{enable()}
        </View>
      }>
        <View class={`gap-1 border-b border-line px-4 py-2 ${FOCUS} ${paint()}`}>
          <View class="flex-row items-center gap-3">{box()}{title()}{requests()}{enable()}</View>
          <View class="h-5 flex-row items-center gap-3 pl-7">
            <If when={!unpriced(one())} else={none()}><Mini icon="input" text={price() ? `$${price()!.in}` : "–"} tip={t("common.input")} /><Mini icon="output" text={price() ? `$${price()!.out}` : "–"} tip={t("common.output")} /></If>
            <Mini icon="quota" text={sizeOf(one().about?.context)} tip={t("models.context")} /><Jump label={from()} query={{ model: one().official }}><Mini icon="channels" text={String(ids().length)} tip={from()} /></Jump>
          </View>
        </View>
      </If>
    </View>
  );
}

const priceName = (field: string) => { const key = KEYS.find((one) => one[0] === field); return key ? t(key[1]) : field; };
const moves = (one: Held) => one.changes.map((c) => `${c.over ? `${t("models.long")} ` : ""}${c.week ? `${t("models.time_pricing")} ` : ""}${priceName(c.field)} ${c.old ?? t("models.none")} → ${c.new ?? t("models.none")}`).join(t("models.sep")) || t("models.new_model");
/** 新价差得太多，先不用，等人确认。 */
function HeldRow(props: { name: string }) {
  const one = () => heldByName().get(props.name);
  return (
    <View class={`min-h-13 bg-card py-1.5 ${ROW}`}>
      <View class="min-w-0 flex-1 gap-0.5"><Label strong text={props.name} /><Label size="xs" tone="muted" wrap text={one() ? moves(one()!) : ""} /></View>
      <Button size="sm" text={t("models.use_new")} onPress={() => confirming.set([props.name])} />
    </View>
  );
}

const targets = computed(() => [...new Set([...names().map((one) => one.official), ...Object.keys(prices()?.models ?? {})])].sort().map((value) => ({ value, text: value })));
/** 渠道报上来、认不出是哪个官方型号的名字。 */
function LooseRow(props: { name: string }) {
  let last = looseByName().get(props.name)!;
  const one = computed(() => (last = looseByName().get(props.name) ?? last));
  const assign = (official: string | null) => {
    if (!official) return;
    // 价表里有、渠道还没有的官方名不在列表里，规则从默认写法接上。
    const target = byName().get(official) ?? { official, vendor: "", pattern: rule(official), builtin: true, changed: false, enabled: true, members: [], about: null };
    void setPattern(target, `${target.pattern}|${literal(one().model)}`, t("models.moved_to", { name: official }));
  };
  const flip = (on: boolean) => void turn([{ name: one().model, enabled: one().enabled }], on);
  return (
    <View class={`min-h-13 flex-wrap bg-card py-1.5 ${ROW}`}>
      <View class="min-w-40 flex-1 gap-0.5"><View class="flex-row"><Jump label={t("common.see_of", { name: one().model })} query={{ model: one().model }}><Label mono text={one().model} /></Jump></View><Label size="xs" tone="muted" text={channelNames(one().channel_ids)} /></View>
      <If when={one().unsplit}><Button size="sm" text={t("models.split_back")} tip={t("models.split_help")} onPress={() => void split(one().model, true, t("models.split_on"))} /></If>
      <Select class="w-52" searchable label={t("models.assign", { name: one().model })} placeholder={t("models.assign_to")} value={null} options={targets()} onChange={assign} />
      <Switch label={t("common.enable_name", { name: one().model })} on={one().enabled} onChange={flip} />
    </View>
  );
}

/** 自己起的名字，换到哪几个渠道的哪个模型。 */
function CustomRow(props: { name: string }) {
  const list = () => custom(props.name)?.targets ?? [];
  return (
    <PressArea accessibilityLabel={t("models.view", { name: props.name })} onPress={() => opened.set(props.name)} class={`h-13 bg-card hover:bg-accent active:bg-muted ${ROW} ${FOCUS}`}>
      <View class="min-w-0 flex-1 gap-0.5"><Label strong text={props.name} /><Label size="xs" tone="muted" text={list().map((one) => `${channelName(one.upstream)} · ${one.model}`).join(" → ")} /></View>
      <Icon name="next" size="sm" tone="muted" />
    </PressArea>
  );
}

function Add() {
  const name = signal("");
  const typed = signal<string | null>(null);
  const pattern = () => typed() ?? (name() ? rule(name()) : "");
  const taken = () => byName().has(name().trim());
  const close = () => { adding.set(false); name.set(""); typed.set(null); };
  const submit = () => {
    const official = name().trim();
    if (!official || taken() || !pattern()) return;
    void change([{ name: official, field: "pattern", value: pattern() }], [{ name: official, field: "pattern", value: null }], t("models.added", { name: official }));
    close();
  };
  return (
    <Dialog open={adding()} onClose={close} title={t("models.add")} footer={<><Button text={t("common.cancel")} onPress={close} /><Button text={t("common.add")} variant="primary" disabled={!name().trim() || taken()} onPress={submit} /></>}>
      <Field label={t("models.official_name")} help={t("models.official_help")} error={taken() ? t("models.exists") : null}><TextField label={t("models.official_name")} value={name()} onChange={name.set} onSubmit={submit} /></Field>
      <Field label={t("models.rule")} help={t("models.rule_help")}><TextField mono label={t("models.rule")} value={pattern()} onChange={typed.set} onSubmit={submit} /></Field>
    </Dialog>
  );
}


/** 价格从哪来、多久了，点一下就更新。 */
function Source() {
  const failed = () => (prices() ? priceProblem() || say(prices()!.error) : priceProblem());
  const note = () => { const now = prices(); return !now ? t("models.loading_price") : now.fetched_ms ? t("models.synced", { ago: T.ago(now.fetched_ms) }) : t("models.builtin", { date: now.updated }); };
  return (
    <View class="flex-row items-center gap-1">
      <If when={failed()} else={<Mini icon="cost" text={note()} tip={t("models.about_source")} />}><StateMark icon="bad" tone="red" text={t("models.update_failed")} tip={failed()} /></If>
      <IconButton icon="refresh" label={t("models.update_now")} busy={pulling()} onPress={() => void loadPrices(true)} />
    </View>
  );
}

/** 有才显示的几档，数字写在名字后面。 */
const tabs = (): { value: Tab; text: string }[] => {
  const some = (value: Tab, text: string, n: number) => (n || tab() === value ? [{ value, text: n ? `${text} ${n}` : text }] : []);
  return [{ value: "all", text: t("common.all") }, ...some("off", t("models.off"), names().filter((one) => !one.enabled).length + looseOffNames().length), ...some("unpriced", t("common.unpriced"), names().filter(unpriced).length),
    ...some("held", t("models.held"), heldByName().size), ...some("loose", t("models.loose"), looseByName().size), { value: "custom", text: `${t("models.custom")} ${data()?.models.length || ""}`.trim() }];
};

/** 对外提供几个、上游共有几个。O(名字数)。 */
const exposed = () => {
  const listed = names().filter((one) => one.members.length);
  const loose = data()?.unnamed ?? [];
  const on = new Set([...listed.filter((one) => one.enabled).map((one) => one.official), ...loose.filter((one) => one.enabled).map((one) => one.model), ...(data()?.models ?? []).map((one) => one.name)]);
  return { n: on.size, custom: data()?.models.length ?? 0, total: listed.length + loose.length };
};

function Toolbar() {
  const able = () => COMMON.find((one) => one.key === canFilter());
  return (
    <View class="shrink-0 flex-row flex-wrap items-center gap-2">
      <SearchField class={narrow() ? "w-full" : "w-60"} value={query()} placeholder={t("models.find")} onChange={query.set} />
      <If when={narrow()} else={<Segmented label={t("models.which")} value={tab()} options={tabs()} onChange={tab.set} />}>
        <Select class="min-w-32 flex-1" label={t("models.which")} value={tab()} options={tabs()} onChange={(value) => tab.set((value ?? "all") as Tab)} />
      </If>
      <If when={able()}>{(one) => <FilterChip text={one().text} icon={one().icon} on onChange={() => canFilter.set(null)} />}</If>
      <If when={tab() === "held" && heldByName().size}><Button text={t("models.use_all")} onPress={() => confirming.set([...heldByName().keys()])} /></If>
      <If when={tab() === "off"}><Button text={t("models.enable_all")} onPress={() => void turn([...named(shown()), ...(data()?.unnamed ?? []).filter((one) => !one.enabled && has(one.model)).map((one) => ({ name: one.model, enabled: false }))], true)} /></If>
      <If when={tab() === "loose" && [...looseByName().values()].some((one) => !one.enabled)}><Button text={t("models.enable_all")} onPress={() => void turn([...looseByName().values()].filter((one) => has(one.model)).map((one) => ({ name: one.model, enabled: one.enabled })), true)} /></If>
      <If when={!narrow()}><View class="flex-1" /></If>
      <Label size="xs" tone="muted" text={t("models.exposed", exposed())} />
      <View tooltip={tip(t("models.auto_new_help"))} class="flex-row items-center gap-2">
        <Label size="xs" text={t("models.auto_new")} />
        <Switch label={t("models.auto_new")} on={data()!.auto_enable_models} onChange={(on) => void setAuto(on)} />
      </View>
      <Source />
    </View>
  );
}

function Nothing() {
  return (
    <If when={!filtered()} else={<Empty title={t("models.no_match")}><Button text={t("common.clear_filters")} onPress={clear} /></Empty>}>
      <If when={tab() === "all"} else={tab() === "custom" ? <Empty icon="models" title={t("models.no_custom")} text={t("models.custom_note")} /> : <Empty icon="ok" title={t(tab() === "loose" ? "models.all_sorted" : "models.none_held")} />}>
        <Empty icon="models" title={t("models.empty")} text={t("models.empty_hint")} />
      </If>
    </If>
  );
}

export function Models() {
  const kept = keepOffset();
  void reload();
  void loadPrices();
  cleanup(listen((event) => { if (event === "open") void reload(); }));
  // 筛掉了的不再算选中。
  effect(() => { const now = new Set(shown().map((one) => one.official)); if ([...picked()].some((name) => !now.has(name))) picked.set(new Set([...picked()].filter((name) => now.has(name)))); });
  const ROWS = { g: VendorRow, m: ModelRow, h: HeldRow, l: LooseRow, c: CustomRow };
  return (
    <If when={data()} else={<If when={problem()} else={<Empty icon="spin" title={t("models.loading")} />}><Empty icon="warn" title={t("models.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={() => { void reload(); void loadPrices(); }} /></Empty></If>}>
      <Toolbar />
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
        <If when={rows().length} else={<Nothing />}>
          <If when={listing() && shown().length}><Head /></If>
          <List {...kept} each={rows()} keyExtractor={(row) => row} estimatedItemSize={cards() ? 62 : 40} accessibilityLabel={t("nav.models")} class="min-h-0 flex-1" contentClass={chosen().length ? "pb-18" : ""}>
            {(row) => { const kind = computed(() => row()[0] as keyof typeof ROWS); return <Each of={[kind()]} key={(one) => one}>{(one) => { const Line = ROWS[one()]; return <Line name={row().slice(1)} />; }}</Each>; }}
          </List>
        </If>
        <FloatBar n={chosen().length} onClear={() => picked.set(new Set())}>
          <Button variant="ghost" icon="power" text={t("common.enable")} onPress={() => void turn(named(chosen()), true)} />
          <Button variant="ghost" icon="pause" text={t("common.disable")} onPress={() => void turn(named(chosen()), false)} />
        </FloatBar>
      </View>
      <Detail />
      <Add />
      <New />
      <Confirm open={!!confirming()} onClose={() => confirming.set(null)} title={t("models.new_prices")} text={t("models.new_prices_text", { n: confirming()?.length ?? 0 })} action={t("models.use_new")} onConfirm={() => { void accept(confirming()!); confirming.set(null); }} />
    </If>
  );
}
