import { t } from "nsh/i18n";
import { announce, computed, effect, keymap, List as Rows, type ListRef, signal, Text, untracked, View, type ViewRef, windowSize } from "nsh";
import { type Channel, rediscover, type Strategy } from "../../api";
import { Jump } from "../../shell/Jump";
import { go, toRequests } from "../../shell/routes";
import * as T from "../../text";
import { Brand, Button, Checkbox, createDrop, Dialog, DropLine, Empty, Field, FloatBar, Grip, Icon, IconButton, type IconName, Label, Mini, type MenuOption, MoreMenu, move, moveTo, PressArea, Protocols, protocolsWidth, SearchField, Select, share, Switch, TextField, textWidth, toast } from "../../ui";
import { brandOf, Fleet, Gauge, host, Left, lowOf, marksOf, PrintIcon, printOf, protocolsOf, pursesOf, Recent, StateMini, stateText, STRATEGY, Today, usable, windowName, windowsOf } from "./cells";
import { accountById, arrange, busy, byId, channels, type Edit, load, prints, recentOf, removeAccounts, removeChannels, run, save, today } from "./state";
import { keyOf, test, testable, testAll, testing } from "./test";

// ---- 版面：每种宽度一份列宽，表头和行共用
const SPAN = {
  wide: { short: false, accounts: 96, gauge: 56, gap: 14, money: 76, today: 76, recent: 70, space: 20 },
  mid: { short: false, accounts: 60, gauge: 42, gap: 10, money: 66, today: 60, recent: 70, space: 12 },
  slim: { short: true, accounts: 56, gauge: 42, gap: 10, money: 64, today: 58, recent: 0, space: 12 },
};
/** 窗口多宽用哪份；card 是一行放不下，改画卡片。 */
const size = computed(() => { const width = windowSize().width; return width < 1180 ? "card" as const : width < 1400 ? "slim" as const : width < 1700 ? "mid" as const : "wide" as const; });
const cards = () => size() === "card";
const span = () => SPAN[size() as keyof typeof SPAN] ?? SPAN.slim;
const narrow = () => windowSize().width < 760;
const TOOLS = 90;
/** 全部渠道里出现过的额度窗口，最多三列，其余在详情里看。 */
const labels = computed(() => windowsOf(channels().flatMap((one) => one.accounts)).slice(0, 3), { equals: (a, b) => a.join() === b.join() });
const gauges = () => labels().length * (span().gauge + span().gap) - span().gap;

// ---- 筛选
type Tab = "all" | "fix" | "low" | "off";
const TABS: { id: Tab; icon: IconName }[] = [{ id: "all", icon: "channels" }, { id: "fix", icon: "warn" }, { id: "low", icon: "quota" }, { id: "off", icon: "cancel" }];
const tab = signal<Tab>("all");
const query = signal("");
const face = signal<string | null>(null);
const FACES = [{ value: "chat", text: "Chat Completions" }, { value: "responses", text: "Responses" }, { value: "messages", text: "Messages" }, { value: "gemini", text: "Gemini" }];
/** 每个渠道算不算要处理、快用完。O(账号数)。 */
const facts = computed(() => new Map(channels().map((one) => [one.id, { all: true, fix: one.enabled && marksOf(one).some((mark) => mark.bad), low: one.enabled && lowOf(one), off: !one.enabled }])));
const shown = computed(() => {
  const word = query().trim().toLowerCase();
  return channels().filter((one) => facts().get(one.id)![tab()] && (!face() || protocolsOf(one).some((id) => id === face()))
    && (!word || [one.name, one.base_url, ...one.discovery.models, ...one.accounts.map(T.accountName)].some((text) => text.toLowerCase().includes(word))));
});
const filtered = () => tab() !== "all" || !!query() || !!face();
const clear = () => { tab.set("all"); query.set(""); face.set(null); };

// ---- 按内容算的列宽。computed 一建就算，要放在 shown 后面
/** 名称列：最长的名称或地址那一行（带小标记），加品牌方块。 */
const nameWidth = computed(() => Math.min(320, Math.max(160, ...shown().map((one) => 26 + Math.max(textWidth(one.name) + 20, textWidth(host(one.base_url) || t("channels.official_url")) + marksOf(one).reduce((sum, mark) => sum + 26 + textWidth(mark.text), 0))))));
/** 接口列：药丸最多的那个渠道；最少放得下表头和账号行的状态。 */
const apiWidth = computed(() => Math.max(textWidth(t("common.api")) + 7, ...shown().flatMap((one) => [protocolsWidth(protocolsOf(one), one.websocket, span().short), ...one.accounts.map((account) => 18 + textWidth(stateText(account) ?? ""))])));
const nameCell = () => share(nameWidth(), 1, 1);

// ---- 行：渠道是 c3，展开的账号是 a5，拍平在一张列表里
const open = signal<ReadonlySet<number>>(new Set());
const toggle = <K,>(set: ReadonlySet<K>, one: K) => { const next = new Set(set); if (!next.delete(one)) next.add(one); return next; };
const rows = computed(() => shown().flatMap((one) => (open().has(one.id) ? [`c${one.id}`, ...one.accounts.map((account) => `a${account.id}`)] : [`c${one.id}`])), { equals: (a, b) => a.length === b.length && a.every((one, i) => one === b[i]) });
const picked = signal<ReadonlySet<number>>(new Set());
const chosen = () => channels().filter((one) => picked().has(one.id));

const order = () => channels().map((one) => one.id);
/** 拖的这一行在选中里，就整批走。 */
const carried = (id: number) => (picked().has(id) ? order().filter((one) => picked().has(one)) : [id]);
function place(next: number[], ids: number[]) {
  arrange(next, t("channels.reordered"));
  announce(t("channels.moved_to", { n: next.indexOf(ids[0]) + 1 }));
}
const drop = createDrop((from, to, after) => { const ids = carried(Number(from)); place(move(order(), ids, Number(to), after), ids); });

export const flip = (channel: Channel, on: boolean) => void save([{ channel: channel.id, name: "enabled", value: on }], t(on ? "channels.enabled_name" : "channels.disabled_name", { name: channel.name }));
/** 正在问“移到第几位”的那些渠道。 */
const placing = signal<number[] | null>(null);
/** 登录的渠道接口固定，没有可检测的。 */
export const redetectable = (channel: Channel) => channel.accounts.some((one) => one.enabled && one.kind === "api_key");
export const redetect = (channel: Channel) => run(`detect${channel.id}`, async () => { await rediscover(channel.id); await load(); toast(t("channels.detected")); });
/** 渠道的更多菜单。gone 是删除以后做的事。 */
export const channelMenu = (channel: Channel, gone?: () => void): (MenuOption | null)[] => [
  { text: t("channels.see_requests"), icon: "requests", onSelect: () => toRequests({ channel: String(channel.id) }) },
  { text: t("channels.rediscover"), icon: "refresh", disabled: !redetectable(channel), onSelect: () => void redetect(channel) },
  null,
  { text: t("channels.to_top"), icon: "up", onSelect: () => place(moveTo(order(), [channel.id], 1), [channel.id]) },
  { text: t("channels.to_bottom"), icon: "down", onSelect: () => place(moveTo(order(), [channel.id], order().length), [channel.id]) },
  { text: t("channels.to_place"), icon: "priority", onSelect: () => placing.set([channel.id]) },
  null,
  { text: t("common.delete"), icon: "trash", danger: true, onSelect: () => { gone?.(); removeChannels([channel]); } },
];

const usageOf = (id: number) => today().channel.get(String(id));
/** 名字下面一行：先是小标记，剩下的地方放地址。 */
function Notes(props: { channel: Channel }) {
  const url = () => host(props.channel.base_url) || t("channels.official_url");
  return (
    <View class="h-4 min-w-0 flex-row items-center gap-2 overflow-hidden">
      <Each of={marksOf(props.channel)} key={(one) => one.key}>{(one, at) => <Mini icon={one().icon} tone={one().tone} text={at() && size() === "slim" ? "" : one().text} tip={one().tip} />}</Each>
      <Label size="xs" tone="muted" text={url()} tip={url()} />
    </View>
  );
}
function Tools(props: { channel: Channel }) {
  return (
    <View class="flex-row items-center justify-end gap-1" style={{ width: TOOLS }}>
      <IconButton icon="test" busy={testing(keyOf(props.channel.id))} disabled={!testable(props.channel)} label={t("channels.test_tip")} onPress={() => void test(props.channel)} />
      <MoreMenu label={t("channels.more")} items={channelMenu(props.channel)} />
      <Switch label={t("common.enable_name", { name: props.channel.name })} on={props.channel.enabled} onChange={(on) => flip(props.channel, on)} />
    </View>
  );
}
function Accounts(props: { channel: Channel }) {
  const total = () => props.channel.accounts.length;
  const good = () => usable(props.channel.accounts).length;
  return (
    <PressArea focusable={false} accessibilityLabel={t("channels.accounts_of", { usable: good(), total: total() })} onPress={() => open.update((set) => toggle(set, props.channel.id))} class="gap-1.5 rounded-sm hover:opacity-70 active:opacity-50">
      <View class="h-5 flex-row items-center gap-1">
        <Text class="text-sm tabular-nums"><Text class={`font-semibold ${good() ? "text-foreground" : "text-destructive"}`}>{good()}</Text><Text class="text-muted-foreground">/{total()}</Text></Text>
        <Icon name={open().has(props.channel.id) ? "down" : "next"} size="xs" tone="muted" />
      </View>
      <Fleet accounts={props.channel.accounts} />
    </PressArea>
  );
}

const ROW = "group flex-row items-center border-b border-line px-4";
/** 选中的底色压过悬停。 */
const paint = (id: number) => (picked().has(id) ? "bg-brand-soft" : "bg-card hover:bg-accent active:bg-muted");
const FOCUS = "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";
/** 键盘在哪一行。 */
const cursor = signal<number | null>(null);

function ChannelRow(props: { id: number }) {
  let last = byId().get(props.id)!;
  // 别的渠道变了，这里取到的还是同一个对象，下面就都不重算。
  const one = computed(() => (last = byId().get(props.id) ?? last));
  const at = computed(() => channels().findIndex((channel) => channel.id === props.id) + 1);
  const mark = drop.mark(() => props.id);
  let view: ViewRef | undefined;
  // 挪了位置，这一行换到别的格子里画，键盘要跟着行走。
  effect(() => { const id = props.id; if (untracked(cursor) === id) view?.focus(); });
  const usage = computed(() => usageOf(props.id));
  const box = () => <Checkbox focusable={false} label={t("common.select_name", { name: one().name })} on={picked().has(props.id)} onChange={() => picked.update((set) => toggle(set, props.id))} />;
  const grip = () => <Grip value={props.id} label={t("channels.drag")} preview={carried(props.id).length > 1 ? t("common.selected", { n: carried(props.id).length }) : one().name} />;
  const title = () => <View class="h-5 min-w-0 flex-row items-center gap-1.5"><Label strong text={one().name} tip={one().name} /><PrintIcon print={printOf(one())} bad={false} run={keyOf(props.id)} /></View>;
  return (
    <View ref={(ref: ViewRef) => (view = ref)} focusable accessibilityLabel={`${at()} ${one().name}`} onFocusIn={() => cursor.set(props.id)} onFocusOut={() => cursor.set(null)} onPress={() => go("channels", String(props.id))}
      onDragOver={(e) => drop.over(props.id, e)} onDragLeave={() => drop.leave(props.id)} onDrop={(e) => drop.drop(props.id, e)}>
      <If when={cards()} else={
        <View class={`h-13 ${ROW} ${FOCUS} ${paint(props.id)}`} style={{ gap: span().space }}>
          {box()}{grip()}
          <Text class="w-5 text-right text-xs tabular-nums text-muted-foreground">{at()}</Text>
          <View class={`flex-row items-center gap-2 ${one().enabled ? "" : "opacity-50"}`} style={nameCell()}><Brand name={brandOf(one())} /><View class="min-w-0 flex-1 gap-0.5">{title()}<Notes channel={one()} /></View></View>
          <View style={share(apiWidth())}><Protocols compact={span().short} ws={one().websocket} list={protocolsOf(one())} /></View>
          <View style={share(span().accounts)}><If when={one().accounts.length}><Accounts channel={one()} /></If></View>
          <If when={labels().length}><View class="flex-row" style={{ ...share(gauges(), 0), gap: span().gap }}><Each of={labels()} key={(label) => label}>{(label) => <View style={share(span().gauge, 0)}><Gauge accounts={one().accounts} label={label()} /></View>}</Each></View></If>
          <View class="items-end" style={share(span().money)}><Left accounts={one().accounts} /></View>
          <View style={share(span().today)}><Today usd={usage()?.cost_usd} n={usage()?.requests} query={{ channel: String(props.id) }} /></View>
          <If when={span().recent}><View class="items-end" style={share(span().recent)}><Recent list={recentOf(one())} query={{ channel: String(props.id) }} /></View></If>
          <Tools channel={one()} />
        </View>
      }>
        <View class={`gap-2 border-b border-line py-3 pl-3 pr-3 ${FOCUS} ${paint(props.id)}`}>
          <View class="flex-row items-center gap-2">
            {box()}{grip()}<Brand name={brandOf(one())} />
            <View class={`min-w-0 flex-1 gap-0.5 ${one().enabled ? "" : "opacity-50"}`}>{title()}<Notes channel={one()} /></View>
            <Tools channel={one()} />
          </View>
          <View class="flex-row items-center justify-between gap-4 pl-13"><Protocols compact ws={one().websocket} list={protocolsOf(one())} /><Today usd={usage()?.cost_usd} n={usage()?.requests} query={{ channel: String(props.id) }} /></View>
          <If when={one().accounts.length}>
            <View class="flex-row items-end gap-4 pl-13">
              <View class="w-16"><Accounts channel={one()} /></View>
              <Each of={windowsOf(one().accounts).slice(0, 3)} key={(label) => label}>{(label) => <View class="min-w-0 max-w-28 flex-1"><Label size="xs" tone="muted" text={windowName(label())} /><Gauge accounts={one().accounts} label={label()} /></View>}</Each>
              <If when={pursesOf(one().accounts).length}><View class="flex-1 items-end"><Left accounts={one().accounts} /></View></If>
            </View>
          </If>
        </View>
      </If>
      <DropLine at={mark()} />
    </View>
  );
}
/** 展开后的一个账号，列和渠道对齐。改设置去详情。 */
function AccountRow(props: { id: number }) {
  let last = accountById().get(props.id)!;
  const found = computed(() => (last = accountById().get(props.id) ?? last), { equals: (a, b) => a.account === b.account && a.channel.id === b.channel.id });
  const one = () => found().account;
  const usage = computed(() => today().account.get(String(props.id)));
  const act = () => (
    <View class="flex-row items-center justify-end gap-1" style={{ width: TOOLS }}>
      <If when={one().kind !== "client_login"}><IconButton icon="test" busy={testing(keyOf(found().channel.id, props.id))} label={t("channels.test_tip")} onPress={() => void test(found().channel, one())} /></If>
      <MoreMenu label={t("channels.more")} items={[{ text: t("channels.see_account_requests"), icon: "requests", onSelect: () => toRequests({ account: String(props.id) }) }, null, { text: t("common.delete"), icon: "trash", danger: true, onSelect: () => removeAccounts(found().channel.id, [{ id: props.id, name: T.accountName(one()) }]) }]} />
      <Switch label={t("common.enable_name", { name: T.accountName(one()) })} on={one().enabled} onChange={(on) => void save([{ channel: found().channel.id, account: props.id, name: "enabled", value: on }], t(on ? "channels.enabled_name" : "channels.disabled_name", { name: T.accountName(one()) }))} />
    </View>
  );
  const see = () => t("common.see_of", { name: T.accountName(one()) });
  const name = () => (
    <View class={`min-w-0 flex-1 flex-row items-center gap-1.5 ${one().enabled ? "" : "opacity-50"}`}>
      <Jump label={see()} query={{ account: String(props.id) }}><Label text={T.accountName(one())} tip={see()} /></Jump><PrintIcon print={prints().get(props.id)} run={keyOf(found().channel.id, props.id)} />
      <If when={!cards() && one().plan}><Text class="shrink-0 text-xs text-muted-foreground">{one().plan}</Text></If>
    </View>
  );
  return (
    <If when={cards()} else={
      <View class="h-11 flex-row items-center border-b border-line bg-background px-4" style={{ gap: span().space }}>
        <View class="w-4" /><View class="w-4" /><View class="w-5" />
        <View class="flex-row pl-6.5" style={nameCell()}>{name()}</View>
        <View style={share(apiWidth())}><StateMini account={one()} /></View>
        <View class="items-start" style={share(span().accounts)}><Mini icon="priority" text={String(one().priority)} tip={t("channels.priority_help")} /></View>
        <If when={labels().length}><View class="flex-row" style={{ ...share(gauges(), 0), gap: span().gap }}><Each of={labels()} key={(label) => label}>{(label) => <View style={share(span().gauge, 0)}><Gauge accounts={[one()]} label={label()} /></View>}</Each></View></If>
        <View class="items-end" style={share(span().money)}><Left accounts={[one()]} /></View>
        <View style={share(span().today)}><Today usd={usage()?.cost_usd} n={usage()?.requests} query={{ account: String(props.id) }} /></View>
        <If when={span().recent}><View class="items-end" style={share(span().recent)}><Recent list={one().recent} query={{ account: String(props.id) }} /></View></If>
        {act()}
      </View>
    }>
      <View class="min-h-11 flex-row items-center gap-2 border-b border-line bg-background py-2 pl-16 pr-3">{name()}<StateMini account={one()} /><If when={one().windows[0]} else={<Left accounts={[one()]} />}>{(window) => <View class="w-14"><Gauge accounts={[one()]} label={window().label} /></View>}</If>{act()}</View>
    </If>
  );
}

function Head() {
  const every = () => shown().length > 0 && shown().every((one) => picked().has(one.id));
  const pickAll = () => picked.set(every() ? new Set() : new Set(shown().map((one) => one.id)));
  const word = (text: string) => <Text class="text-xs text-muted-foreground">{text}</Text>;
  return (
    <View class="h-9 shrink-0 flex-row items-center border-b border-border bg-head px-4" style={{ gap: cards() ? 12 : span().space }}>
      <Checkbox label={t("common.select_every")} on={every()} some={!every() && picked().size > 0} onChange={pickAll} />
      <If when={!cards()} else={word(t("common.select_every"))}>
        <View class="w-4" /><Text class="w-5 text-right text-xs text-muted-foreground">#</Text>
        <View class="pl-6.5" style={nameCell()}>{word(t("common.channel"))}</View>
        <View class="pl-1.75" style={share(apiWidth())}>{word(t("common.api"))}</View>
        <View style={share(span().accounts)}>{word(t("channels.accounts"))}</View>
        <If when={labels().length}><View class="flex-row" style={{ ...share(gauges(), 0), gap: span().gap }}><Each of={labels()} key={(label) => label}>{(label) => <Text class="truncate text-right text-xs text-muted-foreground" style={share(span().gauge, 0)}>{windowName(label())}</Text>}</Each></View></If>
        <View class="items-end" style={share(span().money)}>{word(t("common.balance"))}</View>
        <View class="items-end" style={share(span().today)}>{word(t("common.today"))}</View>
        <If when={span().recent}><View class="items-end" style={share(span().recent)}>{word(t("channels.recent_short"))}</View></If>
        <View style={{ width: TOOLS }} />
      </If>
    </View>
  );
}

/** 四个能点的数字，和今天一共多少。 */
function Tabs() {
  const count = (id: Tab) => [...facts().values()].filter((one) => one[id]).length;
  const sum = (pick: "requests" | "cost_usd") => [...today().channel.values()].reduce((all, one) => all + (one[pick] ?? 0), 0);
  const total = (icon: IconName, text: string, value: string, sign = "") => (
    <View class="items-end gap-1 px-2 py-2"><View class="flex-row items-center gap-1.5"><Icon name={icon} size="sm" tone="muted" /><Text class="text-xs text-muted-foreground">{text}</Text></View>
      <Text class="text-2xl font-semibold tabular-nums text-foreground"><Text class="text-base font-normal text-muted-foreground">{sign}</Text>{value}</Text></View>
  );
  return (
    <View class="shrink-0 flex-row items-center gap-1">
      <Each of={TABS} key={(one) => one.id}>
        {(one) => (
          <PressArea role="tab" selected={tab() === one().id} accessibilityLabel={`${t(`channels.tab_${one().id}`)} ${count(one().id)}`} onPress={() => tab.set(one().id)}
            class={`gap-1 rounded-lg border py-2 focus-visible:outline-2 focus-visible:outline-ring ${narrow() ? "min-w-0 flex-1 px-2.5" : "min-w-23 px-3"} ${tab() === one().id ? "border-border bg-card" : "border-transparent hover:bg-accent active:bg-muted"}`}>
            <View class="flex-row items-center gap-1.5"><Icon name={one().icon} size="sm" tone={one().id === "fix" && count("fix") ? "yellow" : "muted"} /><Text class="min-w-0 shrink truncate text-xs text-muted-foreground">{t(`channels.tab_${one().id}`)}</Text></View>
            <Text class="text-2xl font-semibold tabular-nums text-foreground">{String(count(one().id))}</Text>
          </PressArea>
        )}
      </Each>
      <If when={!narrow()}><View class="flex-1" />{total("requests", t("channels.requests_today"), T.count(sum("requests")))}{total("cost", t("channels.cost_today"), T.cash(sum("cost_usd")), "$")}</If>
    </View>
  );
}
const Filters = () => (
  <View class="shrink-0 flex-row flex-wrap items-center gap-2">
    <SearchField class={narrow() ? "w-full" : "w-72"} value={query()} placeholder={t("channels.search")} onChange={query.set} />
    <Select class={narrow() ? "w-full" : "w-44"} filter clearable label={t("common.api")} value={face()} options={FACES} onChange={face.set} />
    <If when={filtered()}><Label size="xs" tone="muted" text={t("channels.showing", { shown: shown().length, total: channels().length })} /></If>
  </View>
);

// ---- 批量
const KEEP = "keep";
const keep = () => ({ value: KEEP, text: t("channels.keep") });
/** 一次改几项，没动的不写。 */
function EditMany(props: { open: boolean; onClose: () => void }) {
  const strategy = signal(KEEP);
  const sticky = signal(KEEP);
  const proxy = signal("");
  const priority = signal("");
  const wrong = () => priority().trim() !== "" && !/^\d{1,5}$/.test(priority().trim());
  const close = () => { strategy.set(KEEP); sticky.set(KEEP); proxy.set(""); priority.set(""); props.onClose(); };
  const apply = () => {
    if (wrong()) return;
    const edits: Edit[] = chosen().flatMap((one) => [
      ...(strategy() === KEEP ? [] : [{ channel: one.id, name: "strategy", value: strategy() as Strategy }]),
      ...(sticky() === KEEP ? [] : [{ channel: one.id, name: "sticky", value: sticky() === "on" }]),
      ...(proxy().trim() ? [{ channel: one.id, name: "proxy", value: proxy().trim() }] : []),
      ...(priority().trim() ? one.accounts.map((account) => ({ channel: one.id, account: account.id, name: "priority", value: Number(priority().trim()) })) : []),
    ]);
    if (edits.length) void save(edits, t("channels.batch_saved", { n: picked().size }));
    close();
  };
  return (
    <Dialog open={props.open} onClose={close} title={t("channels.edit_n", { n: picked().size })} footer={<><Button text={t("common.cancel")} onPress={close} /><Button text={t("channels.apply")} variant="primary" disabled={wrong()} onPress={apply} /></>}>
      <Field row label={t("channels.pick")}><Select class="w-56" label={t("channels.pick")} value={strategy()} options={[keep(), ...STRATEGY.map((one) => ({ value: one.value as string, text: one.text }))]} onChange={(value) => strategy.set(value ?? KEEP)} /></Field>
      <Field row label={t("channels.sticky")}><Select class="w-56" label={t("channels.sticky")} value={sticky()} options={[keep(), { value: "on", text: t("common.enable") }, { value: "off", text: t("common.disable") }]} onChange={(value) => sticky.set(value ?? KEEP)} /></Field>
      <Field row label={t("channels.proxy")}><TextField mono class="w-56" label={t("channels.proxy")} placeholder={t("channels.keep")} value={proxy()} onChange={proxy.set} /></Field>
      <Field row label={t("channels.accounts_priority")}><TextField number class="w-56" invalid={wrong()} label={t("channels.accounts_priority")} placeholder={t("channels.keep")} value={priority()} onChange={priority.set} onSubmit={apply} /></Field>
    </Dialog>
  );
}
export function PlaceDialog() {
  const text = signal("");
  const n = () => (/^[1-9]\d{0,5}$/.test(text().trim()) ? Number(text().trim()) : null);
  const close = () => { placing.set(null); text.set(""); };
  const apply = () => { const ids = placing(); if (!ids || n() === null) return; place(moveTo(order(), ids, n()!), ids); close(); };
  return (
    <Dialog open={!!placing()} onClose={close} title={t("channels.to_place")} footer={<><Button text={t("common.cancel")} onPress={close} /><Button text={t("channels.move")} variant="primary" disabled={n() === null} onPress={apply} /></>}>
      <Field label={t("channels.place_of", { total: channels().length })}><TextField number label={t("channels.to_place")} value={text()} onChange={text.set} onSubmit={apply} /></Field>
    </Dialog>
  );
}
function Batch() {
  const editing = signal(false);
  const n = () => picked().size;
  const all = (value: boolean) => void save(chosen().map((one) => ({ channel: one.id, name: "enabled", value })), t("channels.batch_saved", { n: n() }));
  return (
    <>
      <FloatBar n={n()} onClear={() => picked.set(new Set())}>
        <Button variant="ghost" icon="priority" text={t("channels.to_place")} onPress={() => placing.set(order().filter((id) => picked().has(id)))} />
        <Button variant="ghost" icon="power" text={t("common.enable")} onPress={() => all(true)} />
        <Button variant="ghost" icon="pause" text={t("common.disable")} onPress={() => all(false)} />
        <Button variant="ghost" icon="test" text={t("common.test")} tip={t("channels.test_many_tip")} busy={busy().test_many} onPress={() => void run("test_many", () => testAll(chosen().map((channel) => ({ channel }))))} />
        <Button variant="ghost" icon="edit" text={t("channels.edit")} onPress={() => editing.set(true)} />
        <Button variant="ghost" icon="trash" text={t("common.delete")} onPress={() => removeChannels(chosen())} />
      </FloatBar>
      <EditMany open={editing()} onClose={() => editing.set(false)} />
    </>
  );
}

export function ChannelList() {
  let list: ListRef | undefined;
  const within = signal(false);
  const seen = signal({ first: 0, last: 0 });
  // 筛掉了、删掉了的不再算选中。
  effect(() => {
    const now = new Set(shown().map((one) => one.id));
    if ([...picked()].some((id) => !now.has(id))) picked.set(new Set([...picked()].filter((id) => now.has(id))));
  });
  const shift = (to: (now: number) => number) => () => {
    const id = cursor();
    if (id === null || !byId().has(id)) return;
    const ids = carried(id);
    place(moveTo(order(), ids, to(order().indexOf(ids[0]) + 1)), ids);
    const index = rows().indexOf(`c${id}`);
    if (index >= 0 && (index <= seen().first || index >= seen().last)) list?.scrollToIndex({ index, viewPosition: 0.5, animated: false });
  };
  effect(() => {
    if (!within()) return;
    return keymap.bind({ "alt+up": shift((at) => at - 1), "alt+down": shift((at) => at + 1), "alt+home": shift(() => 1), "alt+end": shift(() => order().length) }, { repeat: true, when: "notEditing" });
  });
  return (
    <>
      <Tabs />
      <Filters />
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card" onFocusIn={() => within.set(true)} onFocusOut={() => within.set(false)}>
        <If when={shown().length} else={
          <If when={filtered()} else={<Empty icon="channels" title={t("channels.empty")} text={t("channels.empty_hint")}><Button text={t("channels.add")} icon="plus" variant="primary" onPress={() => go("channels", "new")} /></Empty>}>
            <Empty title={t("channels.no_match")}><Button text={t("common.clear_filters")} onPress={clear} /></Empty>
          </If>
        }>
          <Head />
          <Rows ref={(ref: ListRef) => (list = ref)} each={rows()} keyExtractor={(row) => row} estimatedItemSize={cards() ? 96 : 52} accessibilityLabel={t("common.channel")} class="min-h-0 flex-1" contentClass={picked().size ? "pb-18" : ""}
            onViewableItemsChange={({ viewableItems }) => { if (viewableItems.length) seen.set({ first: viewableItems[0].index, last: viewableItems.at(-1)!.index }); }}>
            {(row) => { const channel = computed(() => row()[0] === "c"); return <If when={channel()} else={<AccountRow id={Number(row().slice(1))} />}><ChannelRow id={Number(row().slice(1))} /></If>; }}
          </Rows>
        </If>
        <Batch />
      </View>
    </>
  );
}
