import { t } from "nsh/i18n";
import { cleanup, computed, type JSX, List as Rows, signal, Text, View, windowSize } from "nsh";
import { type Channel, firstOf, rateOf, say, type Site, type Usage, type UsageRow } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Amount, Button, Card, Checkbox, type Column, DataTable, DropLine, Empty, FilterChip, Icon, type IconName, Label, Mini, pageWidth, Pill, Protocols, SearchField, Segmented, share, statColumns, type StatItem, Stats, StateMark, Tap, textWidth, type Tone } from "../../ui";
import { ChannelsDrawer } from "./Batch";
import { groupLook, Level, PrintIcon, printOf, protocolsOf, pursesOf, ratioText, Recent, sharedBalance, SIGN, Today, usable } from "./cells";
import { split } from "./Detail";
import { Batch, cards, createKeys, DIM, drop, FOCUS, landing, Movable, paint, pickBox, picked, positions, ROW, span, spentOn, TOOLS, Tools } from "./List";
import { type Kind, model, only, opened, partial, reset, tab, word } from "./look";
import { order } from "./order";
import { pick } from "./Site";
import { arrange, byId, byRatio, channels, groupOf, groupsIn, nameOf, recentOf, today } from "./state";
import { keyOf } from "./test";

const narrow = () => windowSize().width < 760;
const KINDS: { id: Kind; icon: IconName; text: () => string }[] = [
  { id: "ok", icon: "ok", text: () => t("channels.st_ok") }, { id: "wait", icon: "time", text: () => t("channels.st_limited") }, { id: "bad", icon: "bad", text: () => t("channels.failed") },
  { id: "off", icon: "pause", text: () => t("common.disabled") }, { id: "check", icon: "refresh", text: () => t("channels.checking") },
];
const TONES: Partial<Record<Tone, Kind>> = { yellow: "wait", red: "bad", faint: "off", blue: "check" };
/** 站点关了，里面的分组也不会用。 */
const isOn = (one: Channel) => one.enabled && groupOf().get(one.id)?.site.enabled !== false;
const look = (one: Channel) => groupLook(one, isOn(one));
const kindOf = (one: Channel): Kind => TONES[look(one).tone] ?? "ok";
const works = (one: Channel) => isOn(one) && usable(one.accounts).length > 0;
const ratioOf = (one: Channel) => groupOf().get(one.id)?.ratio ?? null;
/** 客户端能请求的名字：上游的模型，加上别名。 */
const namesOf = (one: Channel) => [...new Set([...one.discovery.models, ...Object.keys(one.aliases)])];
/** 页面上算哪个渠道：站点的分组算站点。 */
const homeOf = (one: Channel) => { const site = groupOf().get(one.id)?.site; return site ? { id: site.id, name: site.name } : { id: one.id, name: one.name }; };
const fullName = (one: Channel) => { const group = groupOf().get(one.id); return group ? t("channels.group_in", { name: group.name, site: group.site.name }) : one.name; };
const hits = (one: Channel) => { const text = word().trim().toLowerCase(); return text ? namesOf(one).filter((name) => name.toLowerCase().includes(text)) : []; };

// ---- 顶部一排数字
const USED: (keyof Usage)[] = ["input", "cache_read", "cache_write", "cache_write_1h", "output", "reasoning"];
function numbers(site: Site): StatItem[] {
  const list = groupsIn(site.id);
  const rows = list.map((one) => today().channel.get(String(one.id))).filter((one): one is UsageRow => !!one);
  const sum = (value: (row: UsageRow) => number) => rows.reduce((all, row) => all + value(row), 0);
  const usage = Object.fromEntries(USED.map((key) => [key, sum((row) => row.usage[key])])) as unknown as Usage;
  const rate = rateOf(usage);
  const first = firstOf({ ttft_sum_ms: sum((row) => row.ttft_sum_ms), ttft_n: sum((row) => row.ttft_n) });
  const errors = sum((row) => row.errors), unpriced = sum((row) => row.unpriced);
  const none = { value: "–", tone: "faint" as const };
  const good = list.filter(works).length;
  const shared = sharedBalance(site.id), purse = pursesOf(shared ?? [])[0];
  return [
    { key: "count", label: t("channels.requests_today"), icon: "requests", value: T.count(sum((row) => row.requests)), note: <If when={errors}><Mini icon="bad" tone="red" text={T.count(errors)} tip={t("common.failed_n", { n: errors })} /></If> },
    { key: "cost", label: t("channels.cost_today"), icon: "cost", tip: t("common.list_price"), ...(rows.some((row) => row.cost_usd !== null) ? { sign: "$", value: T.cash(sum((row) => row.cost_usd ?? 0)) } : none), note: <If when={unpriced}><Mini icon="warn" tone="yellow" text={T.count(unpriced)} tip={t("common.unpriced_n", { n: unpriced })} /></If> },
    { key: "rate", label: t("common.cache_rate"), icon: "cache", ...(rate === null ? none : { value: (rate * 100).toFixed(1), unit: "%", tone: T.level.cache(rate) }), note: undefined },
    { key: "first", label: t("common.ttft"), icon: "firstToken", ...(first === null ? none : { ...split(T.duration(first)), tone: T.level.first(first) }), note: undefined },
    { key: "ok", label: t("channels.usable_groups"), icon: "channels", value: String(good), unit: `/${list.length}`, tone: good || !list.length ? undefined : "red", note: list.length ? <View class="flex-1"><Level value={good / list.length} tone="default" /></View> : undefined },
    ...(shared ? [{ key: "balance", label: t("common.balance"), icon: "balance", ...(purse ? { sign: SIGN[purse.currency] ?? `${purse.currency} `, value: T.cash(purse.left), tone: purse.low ? "yellow" as const : undefined } : none), note: shared[0]?.balance?.error ? <Mini icon="warn" tone="yellow" text={say(shared[0].balance.error)} tip={say(shared[0].balance.error)} /> : <Label size="xs" tone="muted" text={t("channels.shared")} tip={t("channels.shared")} /> } satisfies StatItem] : []),
  ];
}

// ---- 分组表：g3 是分组，d3 是它展开的一行，o7/4 是别的渠道从 7 起连着的四个
const lines = (site: number) => {
  const now = model(), kind = only();
  const text = word().trim().toLowerCase();
  const mine = new Set(groupsIn(site).filter((one) => (!kind || kindOf(one) === kind) && (!text || nameOf(one).toLowerCase().includes(text) || hits(one).length > 0)).map((one) => one.id));
  const out: string[] = [];
  let first = 0, n = 0;
  for (const one of channels()) {
    if (now !== null && !one.discovery.models.includes(now) && !(now in one.aliases)) continue;
    const own = groupOf().get(one.id)?.site.id === site;
    if (own && !mine.has(one.id)) continue;
    if (own) {
      if (n) out.push(`o${first}/${n}`);
      n = 0;
      out.push(`g${one.id}`);
      if (opened().has(one.id)) out.push(`d${one.id}`);
    } else if (!partial()) {
      if (now !== null) out.push(`o${one.id}/1`);
      else { if (!n) first = one.id; n++; }
    }
  }
  return out;
};
const range = (row: string) => { const [first, n] = row.slice(1).split("/").map(Number); const at = (positions().get(first) ?? 0) + 1; return n > 1 ? `${at}–${at + n - 1}` : String(at); };
const numberWidth = computed(() => Math.max(20, Math.ceil(textWidth(`${channels().length}–${channels().length}`) * 0.86) + 2));
const name = () => share(180, 3, 1);
const RATIO = 64, MODELS = 56, STATE = 150, RECENT = 70;

/** 每种行共用这一套列。 */
function Cells(props: { class: string; lead: JSX.Element; n: string; dim?: boolean; name: JSX.Element; ratio: string; models: JSX.Element; state: JSX.Element; today: JSX.Element; recent: JSX.Element; tools: JSX.Element }) {
  return (
    <View class={`${ROW} ${props.class}`} style={{ gap: span().space }}>
      <View class="w-11 flex-row items-center gap-3">{props.lead}</View>
      <Text class="text-right text-xs tabular-nums text-muted-foreground" style={{ width: numberWidth() }}>{props.n}</Text>
      <View class={`min-w-0 ${props.dim ? DIM : ""}`} style={name()}>{props.name}</View>
      <View class="items-end" style={share(RATIO, 0)}><Label text={props.ratio} tip={t("channels.multiplier")} /></View>
      <View class="items-end" style={share(MODELS, 0)}>{props.models}</View>
      <View style={share(STATE)}>{props.state}</View>
      <View style={share(76, 0)}>{props.today}</View>
      <View class="items-end" style={share(RECENT, 0)}>{props.recent}</View>
      <View style={{ width: TOOLS }}>{props.tools}</View>
    </View>
  );
}
function Head(props: { ids: number[] }) {
  const every = () => props.ids.length > 0 && props.ids.every((id) => picked().has(id));
  const title = (text: string) => <Text class="text-xs text-muted-foreground">{text}</Text>;
  const box = () => <Checkbox label={t("common.select_every")} disabled={!props.ids.length} on={every()} some={!every() && picked().size > 0} onChange={() => picked.set(every() ? new Set() : new Set(props.ids))} />;
  return (
    <View class="h-9 shrink-0 flex-row items-center border-b border-border bg-head px-4" style={{ gap: cards() ? 12 : span().space }}>
      <If when={!cards()} else={<>{box()}{title(t("common.select_every"))}</>}>
        <View class="w-11">{box()}</View>
        <Text class="text-right text-xs text-muted-foreground" style={{ width: numberWidth() }}>#</Text>
        <View style={name()}>{title(t("channels.site_group"))}</View>
        <View class="items-end" style={share(RATIO, 0)}>{title(t("channels.multiplier"))}</View>
        <View class="items-end" style={share(MODELS, 0)}>{title(t("common.model"))}</View>
        <View style={share(STATE)}>{title(t("common.status"))}</View>
        <View class="items-end" style={share(76, 0)}>{title(t("common.today"))}</View>
        <View class="items-end" style={share(RECENT, 0)}>{title(t("channels.recent_short"))}</View>
        <View style={{ width: TOOLS }} />
      </If>
    </View>
  );
}
const State = (props: { channel: Channel }) => (
  <View class="min-w-0 gap-0.5">
    <View class="flex-row"><StateMark shrink text={look(props.channel).text} icon={look(props.channel).icon} tone={look(props.channel).tone} tip={look(props.channel).note || undefined} /></View>
    <If when={look(props.channel).note}>{(note) => <Label size="xs" tone="muted" text={note()} tip={note()} />}</If>
  </View>
);
function GroupRow(props: { id: number }) {
  let last = byId().get(props.id)!;
  const one = computed(() => (last = byId().get(props.id) ?? last));
  const at = () => String((positions().get(props.id) ?? 0) + 1);
  const press = () => opened.update((set) => { const next = new Set(set); if (!next.delete(props.id)) next.add(props.id); return next; });
  /** 搜到的是模型就写命中了哪些；不然有几把密钥。 */
  const under = () => { const found = hits(one()); return found.length ? (found.length > 1 ? t("channels.hit_models", { name: found[0], n: found.length }) : found[0]) : one().accounts.length > 1 ? t("channels.site_keys_n", { n: one().accounts.length }) : ""; };
  const title = () => (
    <View class="min-w-0 flex-1 gap-0.5">
      <View class="h-5 min-w-0 flex-row items-center gap-1.5"><Label strong text={nameOf(one())} tip={nameOf(one())} /><Icon name={opened().has(props.id) ? "down" : "next"} size="xs" tone="muted" /><PrintIcon print={printOf(one())} run={keyOf(props.id)} /></View>
      <If when={under()}>{(text) => <Label size="xs" tone="muted" text={text()} tip={text()} />}</If>
    </View>
  );
  return (
    <Movable row={`g${props.id}`} name={nameOf(one())} label={`${at()} ${nameOf(one())}`} onPress={press}>
      {(grip) => (
        <If when={cards()} else={
          <Cells class={`h-13 ${FOCUS} ${paint(picked().has(props.id))}`} lead={<>{pickBox(one)}{grip()}</>} n={at()} dim={!isOn(one())} name={title()} ratio={ratioText(ratioOf(one()))}
            models={<Text class="text-sm tabular-nums text-foreground">{String(one().discovery.models.length)}</Text>} state={<State channel={one()} />} today={spentOn(props.id)}
            recent={<Recent list={recentOf(one())} query={{ channel: String(props.id) }} />} tools={<Tools channel={one()} />} />
        }>
          <View class={`gap-1 border-b border-line py-2.5 pl-3 pr-3 ${FOCUS} ${paint(picked().has(props.id))}`}>
            <View class="flex-row items-center gap-2">{pickBox(one)}{grip()}<View class={`min-w-0 flex-1 flex-row ${isOn(one()) ? "" : DIM}`}>{title()}</View><Tools channel={one()} /></View>
            <View class="flex-row items-center gap-3 pl-13"><Text class="text-xs tabular-nums text-muted-foreground">{at()}</Text><Label size="xs" tone="muted" text={ratioText(ratioOf(one()))} /><View class="min-w-0 flex-1"><State channel={one()} /></View>{spentOn(props.id)}</View>
          </View>
        </If>
      )}
    </Movable>
  );
}
const MOST = 40;
/** 分组展开后：密钥、接口和模型。点模型就看请求它时先用谁。 */
function Inside(props: { id: number; look: (name: string) => void }) {
  let last = byId().get(props.id)!;
  const one = computed(() => (last = byId().get(props.id) ?? last));
  const names = computed(() => namesOf(one()));
  const line = (text: string, inside: JSX.Element) => <View class="flex-row items-start gap-3"><View class="h-6 w-16 shrink-0 justify-center"><Label size="xs" tone="muted" text={text} /></View><View class="min-h-6 min-w-0 flex-1 flex-row flex-wrap items-center gap-1.5">{inside}</View></View>;
  return (
    <View class={`gap-2 border-b border-line bg-background py-3 pr-4 ${narrow() ? "pl-4" : "pl-18"}`}>
      {line(t("common.key"), <Each of={one().accounts} key={(account) => account.id}>{(account) => <View class="flex-row items-center gap-1.5 pr-3"><Label mono size="xs" tone={account().enabled ? "default" : "muted"} text={account().key_tail ? `sk-…${account().key_tail}` : T.accountName(account())} tip={T.accountName(account())} /></View>}</Each>)}
      {line(t("common.api"), <Protocols room={pageWidth() - (narrow() ? 110 : 166)} ws={one().websocket} list={protocolsOf(one())} />)}
      {line(t("common.model"), <If when={names().length} else={<Label size="xs" tone="muted" text={t("channels.no_models")} />}>
        <Each of={names().slice(0, MOST)} key={(name) => name}>{(name) => <Tap label={t("channels.see_model", { name: name() })} onPress={() => props.look(name())}><Pill text={name()} /></Tap>}</Each>
        <If when={names().length > MOST}><Label size="xs" tone="muted" text={t("channels.and_more", { n: names().length - MOST })} /></If>
      </If>)}
      <View class="flex-row"><Button size="sm" icon="next" text={t("channels.group_enter")} onPress={() => go("channels", String(props.id))} /></View>
    </View>
  );
}
/** 夹在中间的别的渠道，灰底。没选模型时连着的合成一行，选了就一个一行。也能把分组拖到它前后。 */
function Others(props: { row: string; first: boolean }) {
  const from = () => Number(props.row.slice(1).split("/")[0]);
  const n = () => Number(props.row.split("/")[1]);
  const list = () => { const at = positions().get(from()); return at === undefined ? [] : channels().slice(at, at + n()); };
  const homes = computed(() => [...new Map(list().map((one) => [homeOf(one).id, homeOf(one)])).values()]);
  const mark = drop.mark(() => props.row);
  const alone = () => (model() === null ? undefined : list()[0]);
  const many = () => (
    <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
      <Label size="xs" tone="muted" text={t(props.first ? "channels.used_first" : "channels.used_between")} />
      <Each of={homes().slice(0, 3)} key={(one) => one.id}>{(one) => <Tap label={t("channels.open_name", { name: one().name })} onPress={() => go("channels", String(one().id))}><Label text={one().name} /></Tap>}</Each>
      <If when={homes().length > 3}><Label size="xs" tone="muted" text={t("channels.and_all", { n: homes().length })} /></If>
    </View>
  );
  return (
    <View {...landing(() => props.row)}>
      <If when={cards() ? undefined : alone()} else={
        <View class="h-11 flex-row items-center gap-3 border-b border-line bg-muted px-4">
          <If when={!cards()}><View class="w-8" /></If><Text class="text-right text-xs tabular-nums text-muted-foreground" style={{ width: numberWidth() }}>{range(props.row)}</Text>
          <If when={alone()} else={many()}>{(one) => <><Tap label={t("channels.open_name", { name: homeOf(one()).name })} onPress={() => go("channels", String(homeOf(one()).id))}><Label text={fullName(one())} /></Tap><View class="flex-1" /><StateMark text={look(one()).text} icon={look(one()).icon} tone={look(one()).tone} /></>}</If>
        </View>
      }>
        {(one) => (
          <Cells class="h-11 bg-muted" lead={<View />} n={range(props.row)} dim={!isOn(one())} ratio={ratioText(ratioOf(one()))} models={<View />} state={<StateMark shrink text={look(one()).text} icon={look(one()).icon} tone={look(one()).tone} tip={look(one()).note || undefined} />}
            name={<View class="flex-row"><Tap label={t("channels.open_name", { name: homeOf(one()).name })} onPress={() => go("channels", String(homeOf(one()).id))}><Label text={fullName(one())} /></Tap></View>}
            today={<Today usd={today().channel.get(String(one().id))?.cost_usd} n={today().channel.get(String(one().id))?.requests} />} recent={<Recent list={recentOf(one())} />} tools={<View />} />
        )}
      </If>
      <DropLine at={mark()} />
    </View>
  );
}
function Row(props: { row: string; first: boolean; look: (name: string) => void }) {
  const kind = computed(() => props.row[0]);
  const id = () => Number(props.row.slice(1));
  return <>{kind() === "g" ? <GroupRow id={id()} /> : kind() === "d" ? <Inside id={id()} look={props.look} /> : <Others row={props.row} first={props.first} />}</>;
}

// ---- 按模型看
/** 一个模型有哪些分组，all 是连别的渠道一起、照使用先后能用的。 */
interface Model { id: string; mine: number; good: number; low: number | null; all: Channel[] }
function Models(props: { site: number; look: (name: string) => void }) {
  const query = signal("");
  /** O(全部渠道的模型总数)。 */
  const rows = computed(() => {
    const out = new Map<string, Model>();
    for (const one of groupsIn(props.site)) for (const name of namesOf(one)) {
      const row = out.get(name) ?? { id: name, mine: 0, good: 0, low: null, all: [] };
      const ratio = ratioOf(one);
      row.mine++;
      if (works(one)) { row.good++; if (ratio !== null) row.low = Math.min(row.low ?? ratio, ratio); }
      out.set(name, row);
    }
    for (const one of channels()) if (works(one)) for (const name of namesOf(one)) out.get(name)?.all.push(one);
    return [...out.values()].sort((a, b) => b.mine - a.mine || a.id.localeCompare(b.id));
  });
  const shown = computed(() => { const text = query().trim().toLowerCase(); return text ? rows().filter((one) => one.id.toLowerCase().includes(text)) : rows(); });
  const Uses = (cell: { row: Model }) => (
    <If when={cell.row.all.length} else={<Label size="xs" tone="red" text={t("channels.none_usable")} />}>
      <View class="min-w-0 flex-row items-center gap-1.5 overflow-hidden">
        <Each of={cell.row.all.slice(0, 3)} key={(one) => one.id}>{(one, at) => <><If when={at()}><Icon name="next" size="xs" tone="muted" /></If><View class="min-w-0 shrink"><Label size="xs" tone={groupOf().get(one().id)?.site.id === props.site ? "default" : "muted"} text={groupOf().get(one().id)?.site.id === props.site ? nameOf(one()) : fullName(one())} tip={fullName(one())} /></View></>}</Each>
        <If when={cell.row.all.length > 3}><Text class="shrink-0 text-xs text-muted-foreground">{t("channels.and_more", { n: cell.row.all.length - 3 })}</Text></If>
      </View>
    </If>
  );
  const usableOf = (row: Model) => <Label tone={row.good ? "default" : "red"} text={`${row.good}/${row.mine}`} />;
  const columns: Column<Model>[] = [
    { key: "model", get title() { return t("common.model"); }, width: 220, share: 2, sort: (row) => row.id, cell: (row) => <Label strong text={row().id} tip={row().id} /> },
    { key: "good", get title() { return t("channels.usable_groups"); }, width: 100, share: 0, asc: false, sort: (row) => row.good, cell: (row) => usableOf(row()) },
    { key: "low", get title() { return t("channels.lowest"); }, width: 100, share: 0, sort: (row) => row.low, amount: { kind: "ratio", value: (row) => row.low } },
    { key: "uses", get title() { return t("channels.use_order"); }, width: 360, share: 3, cell: (row) => <Uses row={row()} /> },
  ];
  return (
    <>
      <View class="shrink-0 flex-row flex-wrap items-center gap-3 border-b border-line px-4 py-2.5">
        <SearchField class={narrow() ? "w-full" : "w-72"} placeholder={t("channels.find_model")} value={query()} onChange={query.set} />
        <Label size="xs" tone="muted" wrap text={t("channels.models_hint")} />
      </View>
      <DataTable label={t("nav.models")} rows={shown()} columns={columns} sort={{ key: "", asc: true }} onRow={(row) => props.look(row.id)} empty={<Empty title={t(rows().length ? "common.no_match" : "channels.no_models")} />}
        card={(row) => <View class="gap-1"><View class="flex-row items-center gap-2"><View class="min-w-0 flex-1"><Label strong text={row().id} /></View>{usableOf(row())}<If when={row().low !== null}><Amount kind="ratio" value={row().low} /></If></View><Uses row={row()} /></View>} />
    </>
  );
}

/** 一个站点自己的一页：全部分组，和按模型看先后。 */
export function Groups(props: { site: Site }) {
  picked.set(new Set());
  cleanup(() => { reset(); picked.set(new Set()); });
  const list = () => groupsIn(props.site.id);
  const rows = computed(() => lines(props.site.id), { equals: (a, b) => a.length === b.length && a.every((one, i) => one === b[i]) });
  const ids = () => rows().filter((row) => row[0] === "g").map((row) => Number(row.slice(1)));
  const keys = createKeys(rows, ids);
  const setting = signal(false);
  const see = (name: string) => { const listed = tab() === "groups"; reset(); model.set(name); if (listed) keys.top(); };
  const count = computed(() => { const out = new Map<Kind, number>(); for (const one of list()) out.set(kindOf(one), (out.get(kindOf(one)) ?? 0) + 1); return out; });
  const total = computed(() => new Set(list().flatMap(namesOf)).size);
  const sort = (way: "ratio" | "manual") => { if (way === props.site.order) return; if (way === "ratio") void byRatio(props.site); else arrange(order(), t("channels.order_manual_done"), new Map([[props.site.id, "manual" as const]])); };
  const checking = () => list().filter((one) => one.check && one.check.state !== "failed").length;
  return (
    <>
      <Stats columns={statColumns()} items={numbers(props.site)} />
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card" {...keys.area}>
        <View class="shrink-0 flex-row flex-wrap items-center gap-2 border-b border-line px-4 py-2.5">
          <Segmented label={t("channels.view")} value={tab()} onChange={tab.set} options={[{ value: "groups", text: `${t("channels.site_group")} ${list().length}` }, { value: "models", text: `${t("nav.models")} ${total()}` }]} />
          <If when={checking()}>{(n) => <Mini icon="spin" text={t("channels.checking_n", { done: list().length - n(), total: list().length })} tip={t("channels.checking_n", { done: list().length - n(), total: list().length })} />}</If>
          <View class="flex-1" />
          <Button size="sm" icon="settings" text={t("channels.how")} tip={t("channels.for_all")} disabled={!list().length} onPress={() => setting.set(true)} />
          <Button size="sm" icon="plus" text={t("channels.add_group")} onPress={() => pick(props.site)} />
        </View>
        <If when={tab() === "groups"} else={<Models site={props.site.id} look={see} />}>
          <View class="shrink-0 flex-row flex-wrap items-center gap-2 border-b border-line px-4 py-2.5">
            <SearchField class={narrow() ? "w-full" : "w-60"} placeholder={t("channels.search_groups")} value={word()} onChange={word.set} />
            <Each of={KINDS.filter((one) => count().get(one.id) || only() === one.id)} key={(one) => one.id}>{(one) => <FilterChip icon={one().icon} text={one().text()} count={count().get(one().id) ?? 0} on={only() === one().id} onChange={(on) => only.set(on ? one().id : null)} />}</Each>
            <View class="flex-1" />
            <Label size="xs" tone="muted" text={t("channels.use_order")} />
            <Segmented label={t("channels.use_order")} value={props.site.order} onChange={sort} options={[{ value: "ratio", text: t("channels.order_ratio") }, { value: "manual", text: t("channels.order_manual") }]} />
          </View>
          <If when={model() !== null}>
            <View class="shrink-0 flex-row flex-wrap items-center gap-3 border-b border-line bg-background px-4 py-2">
              <View class="min-w-0 flex-1"><Label size="xs" tone="muted" wrap text={t("channels.model_order", { name: model()! })} /></View>
              <Button size="sm" text={t("channels.all_groups")} onPress={() => model.set(null)} />
            </View>
          </If>
          <If when={ids().length} else={
            <If when={list().length} else={<Empty icon="channels" title={t("channels.no_groups")} />}><Empty title={t("common.no_match")}><Button text={t("common.clear_filters")} onPress={reset} /></Empty></If>
          }>
            <Head ids={ids()} />
            <Rows {...keys.list} each={rows()} keyExtractor={(row) => row} estimatedItemSize={cards() ? 84 : 52} accessibilityLabel={t("channels.site_group")} class="min-h-0 flex-1" contentClass={picked().size ? "pb-18" : ""}>
              {(row, at) => <Row row={row()} first={at() === 0} look={see} />}
            </Rows>
          </If>
          <Batch />
        </If>
      </View>
      <ChannelsDrawer site={props.site.name} ids={list().map((one) => one.id)} open={setting()} onClose={() => setting.set(false)} />
    </>
  );
}
