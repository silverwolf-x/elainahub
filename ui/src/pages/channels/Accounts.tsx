import { t } from "nsh/i18n";
import { computed, effect, signal, Text, View, windowSize } from "nsh";
import { type Account, accountAction, type Channel, why } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Button, Card, Checkbox, type Column, ColumnPicker, createLayout, DataTable, Empty, FloatBar, IconButton, Label, Mini, MoreMenu, pageWidth, Pill, SearchField, Select, Switch, toast } from "../../ui";
import { accountMenu, canRefresh, noLimits, opened, recoverable, retry, signAgain, signedIn } from "./Account";
import { AccountsDrawer } from "./Batch";
import { AccountGuard, kindOf, Left, PrintIcon, Recent, sharingSite, State, Today, Windows } from "./cells";
import { busy, load, prints, removeAccounts, run, save, today } from "./state";
import { counted } from "./submit";
import { keyOf, test, testAll, testing } from "./test";

/** 到这么多个账号都整个铺开，跟着页面滚；再多才在卡片里滚。 */
const MANY = 12;
/** 多于这么多个才有搜索和筛选。 */
const FEW = 5;
/** 一张卡多高：内容 162，上下各空 12，加一条线。 */
const CARD = 187;
/** 优先级最大能写多少。 */
const LAST = 65535;
const layout = createLayout("accounts");
const narrow = () => windowSize().width < 760;

const picked = signal<ReadonlySet<number>>(new Set());
const toggle = (id: number) => picked.update((set) => { const next = new Set(set); if (!next.delete(id)) next.add(id); return next; });
/** 对一批账号做同一件事，没成的说几个、为什么。 */
const each = (name: string, list: Account[], action: (one: Account) => Parameters<typeof accountAction>[1], done: string) => run(name, async () => {
  const got = await Promise.allSettled(list.map((one) => accountAction(one.id, action(one))));
  await load();
  const bad = got.filter((one) => one.status === "rejected");
  toast(bad.length ? { text: t("channels.some_failed", { n: bad.length, why: why((bad[0] as PromiseRejectedResult).reason) }), tone: "red" } : done);
});
/** 从好到坏，排序也用这个先后。 */
const STATES = [
  { value: "ok", get text() { return t("channels.st_ok"); } }, { value: "off", get text() { return t("common.disabled"); } }, { value: "wait", get text() { return t("channels.st_limited"); } },
  { value: "bad", get text() { return t("channels.st_bad"); } },
];

/** 名字，下面是备注或邮箱。 */
function Name(props: { account: Account; channel: Channel }) {
  const name = () => T.accountName(props.account);
  const under = () => props.account.note || (props.account.email === name() ? "" : props.account.email);
  return (
    <View class={`w-full min-w-0 ${props.account.enabled ? "" : "opacity-50"}`}>
      <View class="h-5 min-w-0 flex-row items-center gap-1.5"><Label strong text={name()} tip={name()} /><PrintIcon print={prints().get(props.account.id)} run={keyOf(props.channel.id, props.account.id)} /><AccountGuard account={props.account} /></View>
      <If when={under()}>{(text) => <View class="h-5 flex-row items-center"><Label size="xs" tone="muted" text={text()} tip={text()} /></View>}</If>
    </View>
  );
}
/** 套餐和到期日。 */
const Plan = (props: { account: Account }) => (
  <><Pill text={props.account.plan} /><If when={props.account.plan_expires_ms}>{(at) => <Label size="xs" tone={at() < Date.now() ? "red" : "muted"} text={t("channels.plan_until", { date: T.date(at()) })} />}</If></>
);
/** 怎么登录的，下面是套餐和到期日。 */
const Kind = (props: { account: Account }) => (
  <View class="w-full min-w-0">
    <View class="h-5 flex-row items-center"><Label text={T.KIND[props.account.kind]} /></View>
    <If when={props.account.plan} else={<If when={props.account.label && props.account.key_tail}><View class="h-5 flex-row items-center"><Label size="xs" mono tone="muted" text={`…${props.account.key_tail}`} /></View></If>}>
      <View class="h-5 flex-row items-center gap-1.5"><Plan account={props.account} /></View>
    </If>
  </View>
);
/** 正在跑几个，最多几个。 */
const Load = (props: { account: Account }) => {
  const full = () => props.account.concurrency > 0 && props.account.inflight >= props.account.concurrency;
  return (
    <View class="items-start">
      <View class="h-5 flex-row items-center"><Label tone={full() ? "yellow" : props.account.inflight ? "blue" : "muted"} text={`${props.account.inflight} / ${props.account.concurrency || "∞"}`} /></View>
      <If when={props.account.rpm}>{(n) => <View class="h-5 flex-row items-center"><Label size="xs" tone="muted" text={`RPM ${n()}`} tip={t("channels.rpm_label")} /></View>}</If>
    </View>
  );
};
/** 查限额的账号写各个窗口，没有窗口就写原因，悬停看全文；其余写余额；站点共用的余额不在账号上写。 */
const Usage = (props: { channel: Channel; account: Account }) => (
  <If when={props.account.windows.length} else={
    <View class="w-full min-w-0 items-start">
      <If when={props.account.plan_quota} else={<If when={sharingSite(props.channel.id) === undefined}><View class="h-5 justify-center"><Left accounts={[props.account]} /></View></If>}>
        <View class="h-5 w-full min-w-0 flex-row items-center"><Label size="xs" tone={noLimits(props.account).tone} text={noLimits(props.account).short} tip={noLimits(props.account).full} /></View>
      </If>
      <If when={props.account.balance?.rate != null && props.account.balance!.rate !== 1}><View class="h-5 justify-center"><Mini icon="ratio" text={`×${props.account.balance!.rate}`} tip={t("channels.multiplier")} /></View></If>
    </View>
  }><Windows account={props.account} narrow /></If>
);
/** 现在最该做的那件事，然后是更多。 */
function Actions(props: { channel: Channel; account: Account }) {
  const again = () => props.account.status.state === "needs_login" && signedIn(props.account);
  return (
    <View class="flex-row items-center justify-end gap-1">
      <If when={again()} else={
        <If when={recoverable(props.account)} else={
          <If when={props.account.kind !== "client_login"}><IconButton icon="test" busy={testing(keyOf(props.channel.id, props.account.id))} label={t("channels.test_tip")} onPress={() => void test(props.channel, props.account)} /></If>
        }><Button size="sm" text={t("channels.retry_now")} busy={busy()[`reset${props.account.id}`]} onPress={() => void retry(props.account)} /></If>
      }><Button size="sm" text={t("channels.sign_again")} busy={busy().login} onPress={() => signAgain(props.channel, props.account)} /></If>
      <MoreMenu label={t("channels.more")} items={accountMenu(props.channel, props.account, [
        { text: t("channels.edit"), icon: "edit", onSelect: () => opened.set(props.account.id) },
        ...(props.account.kind === "client_login" ? [] : [{ text: t("common.test"), icon: "test" as const, onSelect: () => void test(props.channel, props.account) }]),
      ])} />
    </View>
  );
}
const Enable = (props: { channel: Channel; account: Account }) => {
  const name = () => T.accountName(props.account);
  return <Switch label={t("common.enable_name", { name: name() })} on={props.account.enabled} onChange={(on) => void save([{ channel: props.channel.id, account: props.account.id, name: "enabled", value: on }], t(on ? "channels.enabled_name" : "channels.disabled_name", { name: name() }))} />;
};
const Pick = (props: { account: Account }) => <Checkbox focusable={false} label={t("common.select_name", { name: T.accountName(props.account) })} on={picked().has(props.account.id)} onChange={() => toggle(props.account.id)} />;

export function Accounts(props: { channel: Channel }) {
  const query = signal("");
  const state = signal<string | null>(null);
  const kind = signal<string | null>(null);
  picked.set(new Set());
  const list = () => props.channel.accounts;
  const kinds = computed(() => [...new Set(list().map((one) => one.kind))]);
  const shown = computed(() => {
    const word = query().trim().toLowerCase();
    return list().filter((one) => (!state() || kindOf(one) === state()) && (!kind() || one.kind === kind()) && (!word || [T.accountName(one), one.email, one.note, one.plan].some((text) => text.toLowerCase().includes(word))));
  });
  const spent = (one: Account) => today().account.get(String(one.id));
  effect(() => { const now = new Set(shown().map((one) => one.id)); if ([...picked()].some((id) => !now.has(id))) picked.set(new Set([...picked()].filter((id) => now.has(id)))); });
  const every = () => shown().length > 0 && shown().every((one) => picked().has(one.id));
  const step = (one: Account, by: number) => void save([{ channel: props.channel.id, account: one.id, name: "priority", value: one.priority + by }], t("channels.setting_saved", { name: `${T.accountName(one)} · ${t("common.priority")}` }));
  /** 列和先后照 sub2api 的账号表：名称、类型、并发、状态、调度开关、用量窗口、优先级，操作在最后。默认的列加起来 958 以内，窗口 1200 宽时不横着滚，中英文都是。 */
  const columns: Column<Account>[] = [
    { key: "pick", get title() { return t("common.select_every"); }, width: 40, share: 0, whole: true, cell: (row) => <Pick account={row()} />,
      head: () => <Checkbox label={t("common.select_every")} on={every()} some={!every() && picked().size > 0} onChange={() => picked.set(every() ? new Set() : new Set(shown().map((one) => one.id)))} /> },
    { key: "name", get title() { return t("common.name"); }, get width() { return T.wide(132, 124); }, share: 2, whole: true, sort: T.accountName, cell: (row) => <Name account={row()} channel={props.channel} /> },
    { key: "kind", get title() { return t("channels.kind"); }, get width() { return T.wide(116, 122); }, whole: true, sort: (one) => T.KIND[one.kind] + one.plan, cell: (row) => <Kind account={row()} /> },
    { key: "load", get title() { return t("channels.concurrency_short"); }, get note() { return t("channels.concurrency_note"); }, width: 64, whole: true, asc: false, sort: (one) => one.inflight, cell: (row) => <Load account={row()} /> },
    { key: "state", get title() { return t("common.status"); }, get width() { return T.wide(108, 128); }, whole: true, asc: false, sort: (one) => STATES.findIndex((state) => state.value === kindOf(one)), cell: (row) => <State account={row()} /> },
    { key: "on", get title() { return t("common.enable"); }, width: 50, share: 0, whole: true, cell: (row) => <Enable channel={props.channel} account={row()} /> },
    { key: "usage", get title() { return t("channels.quota_used"); }, get note() { return t("channels.quota_note"); }, get width() { return T.wide(174, 164); }, whole: true, asc: false, sort: (one) => Math.max(0, ...one.windows.map((window) => window.used_permille)) || null, cell: (row) => <Usage channel={props.channel} account={row()} /> },
    { key: "priority", get title() { return t("common.priority"); }, get note() { return t("channels.priority_help"); }, width: 84, share: 0, whole: true, sort: (one) => one.priority,
      cell: (row) => (
        <View class="-ml-1.5 flex-row items-center">
          <IconButton icon="up" label={t("channels.priority_up")} disabled={row().priority <= 0} onPress={() => step(row(), -1)} />
          <Text class="min-w-5 text-center text-sm tabular-nums text-foreground">{String(row().priority)}</Text>
          <IconButton icon="down" label={t("channels.priority_down")} disabled={row().priority >= LAST} onPress={() => step(row(), 1)} />
        </View>
      ) },
    { key: "today", get title() { return t("common.today"); }, width: 64, whole: true, align: "end", sort: (one) => spent(one)?.cost_usd, cell: (row) => <Today usd={spent(row())?.cost_usd} n={spent(row())?.requests} query={{ account: String(row().id) }} /> },
    { key: "recent", get title() { return t("channels.recent_short"); }, width: 92, hidden: true, whole: true, cell: (row) => <Recent bars list={row().recent} query={{ account: String(row().id) }} /> },
    { key: "used", get title() { return t("channels.last_used"); }, width: 92, hidden: true, whole: true, asc: false, sort: (one) => one.last_used_ms, cell: (row) => <Label tone="muted" text={row().last_used_ms > 0 ? T.ago(row().last_used_ms) : t("channels.never_used")} /> },
    { key: "proxy", get title() { return t("channels.proxy"); }, width: 120, hidden: true, whole: true, cell: (row) => <Label mono tone="muted" text={row().proxy || "–"} /> },
    { key: "act", get title() { return t("channels.actions"); }, get width() { return T.wide(126, 118); }, share: 0, whole: true, align: "end", cell: (row) => <Actions channel={props.channel} account={row()} /> },
  ];
  /** 一个账号都没有额度和余额时没有额度列，列设置里也不列。 */
  const usable = () => (list().some((one) => one.plan_quota || one.windows.length || (one.balance && !one.balance.error && (sharingSite(props.channel.id) === undefined || (one.balance.rate ?? 1) !== 1))) ? columns : columns.filter((one) => one.key !== "usage"));
  /** 默认的列放不下就画卡片，不然开关和操作会被切掉。用户自己多开的列不算，那时横着滚。 */
  const cards = computed(() => usable().reduce((sum, one) => sum + (one.hidden ? 0 : one.width), 2) > pageWidth());
  const card = (row: () => Account) => (
    <View class="min-h-40.5 gap-1.5">
      <View class="h-10 flex-row items-center gap-3"><Pick account={row()} /><View class="min-w-0 flex-1"><Name account={row()} channel={props.channel} /></View><Actions channel={props.channel} account={row()} /><Enable channel={props.channel} account={row()} /></View>
      <View class="h-5 flex-row items-center gap-2 pl-7"><Label text={T.KIND[row().kind]} /><If when={row().plan}><Plan account={row()} /></If></View>
      <View class="h-10 flex-row gap-4 pl-7"><View class="min-w-0 flex-1"><State account={row()} /></View><Load account={row()} /><Today usd={spent(row())?.cost_usd} n={spent(row())?.requests} query={{ account: String(row().id) }} /></View>
      <View class="pl-7"><Usage channel={props.channel} account={row()} /></View>
    </View>
  );
  const countWindows = computed(() => list().reduce((high, one) => Math.max(high, one.windows.length + one.windows.filter((w) => w.total_usd != null).length), 0));
  const tall = () => Math.max(52, 12 + 18 * countWindows());
  const height = () => {
    const visible = Math.min(MANY, Math.max(1, shown().length));
    return cards() ? (CARD + Math.max(0, countWindows() - 2) * 18) * visible : 36 + tall() * visible;
  };
  return (
    <Card flush title={t("channels.accounts_title", { n: list().length })} icon="account" actions={
      <>
        <IconButton icon="refresh" label={t("channels.check_quota")} busy={busy().quota} disabled={!list().length} onPress={() => void each("quota", list().filter((one) => one.enabled && one.kind !== "client_login"), () => "quota", t("channels.refreshed"))} />
        <If when={!cards() && list().length}><ColumnPicker layout={layout} columns={usable().filter((one) => !["pick", "act"].includes(one.key))} /></If>
        <Button size="sm" icon="plus" text={t("channels.add_account")} onPress={() => go("channels", String(props.channel.id), "add")} />
      </>
    }>
      <If when={list().length} else={<Empty icon="key" title={t("common.no_accounts")} text={t("channels.add_one")} />}>
        <If when={list().length > FEW}>
          <View class="flex-row flex-wrap items-center gap-2 border-b border-line px-4 py-2">
            <SearchField class={narrow() ? "w-full" : "w-56"} label={t("common.search")} placeholder={t("channels.search_accounts")} value={query()} onChange={query.set} />
            <Select filter clearable label={t("common.status")} value={state()} options={STATES} onChange={state.set} />
            <If when={kinds().length > 1}><Select filter clearable label={t("channels.kind")} value={kind()} options={kinds().map((one) => ({ value: one, text: T.KIND[one] }))} onChange={kind.set} /></If>
          </View>
        </If>
        <View style={{ height: height() }}>
          <DataTable label={t("channels.accounts")} twoLines rowHeight={tall()} rows={shown()} columns={usable()} layout={layout} sort={{ key: "priority", asc: true }} card={card} cards={cards()} onRow={(row) => opened.set(row.id)} empty={<Empty title={t("common.no_match")} />} />
        </View>
      </If>
    </Card>
  );
}

/** 勾了账号以后的操作条，和它打开的设置抽屉。放在滚动区外面。 */
export function AccountBatch(props: { channel: Channel }) {
  const chosen = () => props.channel.accounts.filter((one) => picked().has(one.id));
  const ids = signal<number[]>([]);
  const open = signal(false);
  const all = (value: boolean) => { const edits = chosen().map((one) => ({ channel: props.channel.id, account: one.id, name: "enabled", value })); void save(edits, t("channels.batch_saved", { what: counted(edits) })); };
  return (
    <>
      <FloatBar n={picked().size} onClear={() => picked.set(new Set())}>
        <Button variant="ghost" icon="power" text={t("common.enable")} onPress={() => all(true)} />
        <Button variant="ghost" icon="pause" text={t("common.disable")} onPress={() => all(false)} />
        <Button variant="ghost" icon="settings" text={t("nav.settings")} onPress={() => { ids.set([...picked()]); open.set(true); }} />
        <If when={chosen().some(recoverable)}><Button variant="ghost" icon="undo" text={t("channels.retry_now")} busy={busy().reset} onPress={() => void each("reset", chosen().filter(recoverable), () => "reset", t("channels.usable_again"))} /></If>
        <If when={chosen().some(canRefresh)}><Button variant="ghost" icon="refresh" text={t("channels.refresh_token")} busy={busy().refresh} onPress={() => void each("refresh", chosen().filter(canRefresh), () => "refresh", t("channels.token_refreshed"))} /></If>
        <Button variant="ghost" icon="test" text={t("common.test")} tip={t("channels.test_many_tip")} busy={busy().test_accounts} onPress={() => void run("test_accounts", () => testAll(chosen().map((account) => ({ channel: props.channel, account }))))} />
        <Button variant="ghost" icon="trash" text={t("common.delete")} onPress={() => removeAccounts(props.channel.id, chosen().map((one) => ({ id: one.id, name: T.accountName(one) })))} />
      </FloatBar>
      <AccountsDrawer ids={ids()} open={open()} onClose={() => open.set(false)} />
    </>
  );
}
