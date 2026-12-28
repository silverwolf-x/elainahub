import { t } from "nsh/i18n";
import { computed, effect, List, signal, Text, View, windowSize } from "nsh";
import { type Account, accountAction, type Channel } from "../../api";
import { go, setQuery } from "../../shell/routes";
import * as T from "../../text";
import { Button, Card, Checkbox, createDrop, Dialog, Dots, Empty, Field, FloatBar, Grip, Icon, IconButton, Label, Mini, type MenuOption, MoreMenu, Pill, SearchField, Switch, TextField, toast } from "../../ui";
import { opened } from "./Account";
import { Gauge, Left, Money, PrintIcon, pursesOf, StateMini, windowName, windowsOf } from "./cells";
import { accountById, busy, groupBy, load, prints, removeAccounts, run, save, today } from "./state";
import { keyOf, test, testAll, testing } from "./test";

const cards = () => windowSize().width < 1180;
const TOOLS = 90;
const GAUGE = 108;
const MANY = 12;
/** 拖到最下面这一行：放进一个新的、最后才用的优先级。 */
const NEW = "new";

const picked = signal<ReadonlySet<number>>(new Set());
const toggle = (id: number) => picked.update((set) => { const next = new Set(set); if (!next.delete(id)) next.add(id); return next; });
const lastPlace = (channel: Channel) => Math.max(0, ...channel.accounts.map((one) => one.priority)) + 1;
const setPriority = (channel: Channel, ids: number[], priority: number) => {
  const moving = channel.accounts.filter((one) => ids.includes(one.id) && one.priority !== priority);
  if (moving.length) void save(moving.map((one) => ({ channel: channel.id, account: one.id, name: "priority", value: priority })), t("channels.priority_saved"));
};
/** 正在问优先级的那些账号。 */
const asking = signal<number[] | null>(null);
const menu = (channel: Channel, one: Account): (MenuOption | null)[] => [
  { text: t("channels.see_account_requests"), icon: "requests", onSelect: () => { go("requests"); setQuery({ account: String(one.id) }); } },
  { text: t("channels.set_priority"), icon: "priority", onSelect: () => asking.set([one.id]) },
  null,
  { text: t("common.delete"), icon: "trash", danger: true, onSelect: () => removeAccounts(channel.id, [{ id: one.id, name: T.accountName(one) }]) },
];

export function Accounts(props: { channel: Channel }) {
  const query = signal("");
  picked.set(new Set());
  const list = () => props.channel.accounts;
  const shown = computed(() => { const word = query().trim().toLowerCase(); return word ? list().filter((one) => [T.accountName(one), one.email, one.note, one.plan].some((text) => text.toLowerCase().includes(word))) : list(); });
  /** 按优先级分组，组内照原来的先后。只有一组时不画组头。O(n log n)。 */
  const groups = computed(() => [...groupBy(shown(), (one) => one.priority)].sort((a, b) => a[0] - b[0]));
  const rows = computed(() => (groups().length < 2 ? shown().map((one) => `a${one.id}`) : groups().flatMap(([priority, mine]) => [`g${priority}`, ...mine.map((one) => `a${one.id}`)])).concat(shown().length > 1 && !query() ? [NEW] : []), { equals: (a, b) => a.length === b.length && a.every((one, i) => one === b[i]) });
  const labels = computed(() => windowsOf(list()).slice(0, 3), { equals: (a, b) => a.join() === b.join() });
  const money = computed(() => pursesOf(list()).length > 0 || list().some((one) => one.kind === "api_key"));
  const tall = () => (cards() ? 93 : 53);
  /** 十来个账号整个铺开，跟着页面滚；再多才在卡片里滚。 */
  const height = () => Math.min(tall() * (MANY + 1), rows().reduce((sum, row) => sum + (row[0] === "a" ? tall() : 32), 0));
  effect(() => { const now = new Set(shown().map((one) => one.id)); if ([...picked()].some((id) => !now.has(id))) picked.set(new Set([...picked()].filter((id) => now.has(id)))); });
  const carried = (id: number) => (picked().has(id) ? [...picked()] : [id]);
  const drop = createDrop((from, to) => {
    const row = String(to);
    const priority = row === NEW ? lastPlace(props.channel) : Number(row.slice(1));
    setPriority(props.channel, carried(Number(from)), priority);
  });
  const every = () => shown().length > 0 && shown().every((one) => picked().has(one.id));
  const refresh = () => run("quota", async () => {
    const got = await Promise.allSettled(list().filter((one) => one.enabled && one.kind !== "client_login").map((one) => accountAction(one.id, one.kind === "api_key" ? "balance" : "usage")));
    await load();
    const bad = got.filter((one) => one.status === "rejected");
    toast(bad.length ? { text: t("channels.refresh_failed", { n: bad.length, why: (bad[0] as PromiseRejectedResult).reason?.message }), tone: "red" } : t("channels.refreshed"));
  });

  function AccountRow(row: { id: number }) {
    let last = accountById().get(row.id)!.account;
    const one = computed(() => (last = accountById().get(row.id)?.account ?? last));
    const usage = computed(() => today().account.get(String(row.id)));
    const name = () => T.accountName(one());
    const key = () => keyOf(props.channel.id, row.id);
    const many = () => list().length > 1;
    // 落点是整个优先级，那一组一起亮。
    const group = () => `g${one().priority}`;
    const mark = drop.mark(group);
    const title = () => (
      <View class={`min-w-0 flex-1 gap-0.5 ${one().enabled ? "" : "opacity-50"}`}>
        <View class="h-5 min-w-0 flex-row items-center gap-1.5"><Label strong text={name()} tip={name()} /><If when={one().plan}><Pill text={one().plan} /></If><PrintIcon print={prints().get(row.id)} run={key()} /></View>
        <View class="h-4 min-w-0 flex-row items-center gap-2 overflow-hidden">
          <Mini icon={one().kind === "api_key" ? "key" : one().kind === "client_login" ? "client" : "login"} text={one().key_tail && one().label ? `…${one().key_tail}` : T.KIND[one().kind]} tip={T.KIND[one().kind]} />
          <If when={one().balance?.rate != null && one().balance!.rate !== 1}><Mini icon="ratio" text={`×${one().balance!.rate}`} tip={t("channels.multiplier")} /></If>
          <If when={one().inflight}><Mini icon="stream" tone="blue" text={String(one().inflight)} tip={t("channels.inflight", { n: one().inflight })} /></If>
          <Label size="xs" tone="muted" text={one().note || (one().label ? one().email : "")} />
        </View>
      </View>
    );
    const head = () => <If when={many()}><Checkbox focusable={false} label={t("common.select_name", { name: name() })} on={picked().has(row.id)} onChange={() => toggle(row.id)} /><Grip value={row.id} label={t("channels.drag_priority")} preview={carried(row.id).length > 1 ? t("common.selected", { n: carried(row.id).length }) : name()} /></If>;
    const tools = () => (
      <View class="flex-row items-center justify-end gap-1" style={{ width: TOOLS }}>
        <If when={one().kind !== "client_login"}><IconButton icon="test" busy={testing(key())} label={t("channels.test_tip")} onPress={() => void test(props.channel, one())} /></If>
        <MoreMenu label={t("channels.more")} items={menu(props.channel, one())} />
        <Switch label={t("common.enable_name", { name: name() })} on={one().enabled} onChange={(on) => void save([{ channel: props.channel.id, account: row.id, name: "enabled", value: on }], t(on ? "channels.enabled_name" : "channels.disabled_name", { name: name() }))} />
      </View>
    );
    const spent = () => <View class="items-end"><Money strong value={usage()?.cost_usd} /><If when={usage()?.requests}>{(n) => <Mini icon="requests" text={T.count(n())} tip={t("channels.times_n", { n: T.count(n()) })} />}</If></View>;
    return (
      <View focusable accessibilityLabel={name()} onPress={() => opened.set(row.id)} onDragOver={(e) => drop.over(group(), e)} onDragLeave={() => drop.leave(group())} onDrop={(e) => drop.drop(group(), e)}
        class={`group border-b border-line focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring ${mark() || picked().has(row.id) ? "bg-brand-soft" : "hover:bg-accent active:bg-muted"}`}>
        <If when={cards()} else={
          <View class="h-13 flex-row items-center gap-4 px-4">
            {head()}{title()}
            <View class="w-24"><StateMini account={one()} /></View>
            <Each of={labels()} key={(label) => label}>{(label) => <View style={{ width: GAUGE }}><Gauge reset accounts={[one()]} label={label()} /></View>}</Each>
            <If when={money()}><View class="w-19 items-end"><Left accounts={[one()]} /></View></If>
            <View class="w-19">{spent()}</View>
            <If when={windowSize().width >= 1400}><View class="w-17.5"><Dots recent={one().recent} /></View></If>
            {tools()}
          </View>
        }>
          <View class="h-23 justify-center gap-2 px-3">
            <View class="flex-row items-center gap-2">{head()}{title()}{tools()}</View>
            <View class={`h-7 flex-row items-center gap-4 ${many() ? "pl-12" : ""}`}>
              <StateMini account={one()} />
              <Each of={one().windows.slice(0, 2)} key={(window) => window.label}>{(window) => <View class="w-20"><Gauge reset accounts={[one()]} label={window().label} /></View>}</Each>
              <If when={!one().windows.length}><Left accounts={[one()]} /></If>
              <View class="flex-1" />{spent()}
            </View>
          </View>
        </If>
      </View>
    );
  }
  /** 组头和最下面那行，都能放。 */
  function GroupRow(row: { id: string }) {
    const mark = drop.mark(() => row.id);
    const mine = () => groups().find(([priority]) => `g${priority}` === row.id)?.[1].length ?? 0;
    return (
      <View onDragOver={(e) => drop.over(row.id, e)} onDragLeave={() => drop.leave(row.id)} onDrop={(e) => drop.drop(row.id, e)} class={`h-8 flex-row items-center gap-2 px-4 ${row.id === NEW ? "" : "border-b border-line bg-head"} ${mark() ? "bg-brand-soft" : ""}`}>
        <If when={row.id !== NEW} else={<><Icon name="plus" size="sm" tone="faint" /><Text class="text-xs text-faint">{t("channels.new_priority")}</Text></>}>
          <Icon name="priority" size="sm" tone="muted" /><Text class="text-xs font-semibold tabular-nums text-muted-foreground">{t("channels.priority_n", { n: row.id.slice(1) })}</Text><Mini icon="account" text={String(mine())} tip={t("channels.accounts_n", { n: mine() })} />
        </If>
      </View>
    );
  }
  return (
    <Card flush title={t("channels.accounts_title", { n: list().length })} icon="account" actions={
      <>
        <If when={list().length > MANY}><SearchField class={cards() ? "w-32" : "w-48"} label={t("common.search")} placeholder={t("common.search")} value={query()} onChange={query.set} /></If>
        <IconButton icon="refresh" label={t("channels.check_quota")} busy={busy().quota} disabled={!list().length} onPress={refresh} />
        <Button size="sm" icon="plus" text={t("channels.add_account")} onPress={() => go("channels", String(props.channel.id), "add")} />
      </>
    }>
      <If when={list().length} else={<Empty icon="key" title={t("common.no_accounts")} text={t("channels.add_one")} />}>
        <If when={!cards()}>
          <View class="h-9 flex-row items-center gap-4 border-b border-line bg-head px-4">
            <If when={list().length > 1}><Checkbox label={t("common.select_every")} on={every()} some={!every() && picked().size > 0} onChange={() => picked.set(every() ? new Set() : new Set(shown().map((one) => one.id)))} /><View class="w-4" /></If>
            <Text class="min-w-0 flex-1 text-xs text-muted-foreground">{t("common.name")}</Text>
            <Text class="w-24 text-xs text-muted-foreground">{t("common.status")}</Text>
            <Each of={labels()} key={(label) => label}>{(label) => <Text class="truncate text-right text-xs text-muted-foreground" style={{ width: GAUGE }}>{windowName(label())}</Text>}</Each>
            <If when={money()}><Text class="w-19 text-right text-xs text-muted-foreground">{t("common.balance")}</Text></If>
            <Text class="w-19 text-right text-xs text-muted-foreground">{t("common.today")}</Text>
            <If when={windowSize().width >= 1400}><Text class="w-17.5 text-right text-xs text-muted-foreground">{t("channels.recent_short")}</Text></If>
            <View style={{ width: TOOLS }} />
          </View>
        </If>
        <If when={shown().length} else={<Empty title={t("common.no_match")} />}>
          <View style={{ height: height() }}>
            <List each={rows()} keyExtractor={(row) => row} estimatedItemSize={tall()} accessibilityLabel={t("channels.accounts")} class="flex-1">
              {(row) => { const account = computed(() => row()[0] === "a"); return <If when={account()} else={<GroupRow id={row()} />}><AccountRow id={Number(row().slice(1))} /></If>; }}
            </List>
          </View>
        </If>
      </If>
    </Card>
  );
}

/** 勾了账号以后的操作条，和问优先级的对话框。放在滚动区外面。 */
export function AccountBatch(props: { channel: Channel }) {
  const text = signal("");
  const chosen = () => props.channel.accounts.filter((one) => picked().has(one.id));
  const all = (value: boolean) => void save(chosen().map((one) => ({ channel: props.channel.id, account: one.id, name: "enabled", value })), t("channels.batch_accounts", { n: picked().size }));
  const good = () => /^\d{1,5}$/.test(text().trim());
  const close = () => { asking.set(null); text.set(""); };
  const apply = () => { const ids = asking(); if (!ids || !good()) return; setPriority(props.channel, ids, Number(text().trim())); close(); };
  return (
    <>
      <FloatBar n={picked().size} onClear={() => picked.set(new Set())}>
        <Button variant="ghost" icon="priority" text={t("common.priority")} onPress={() => asking.set([...picked()])} />
        <Button variant="ghost" icon="power" text={t("common.enable")} onPress={() => all(true)} />
        <Button variant="ghost" icon="pause" text={t("common.disable")} onPress={() => all(false)} />
        <Button variant="ghost" icon="test" text={t("common.test")} tip={t("channels.test_many_tip")} busy={busy().test_accounts} onPress={() => void run("test_accounts", () => testAll(chosen().map((account) => ({ channel: props.channel, account }))))} />
        <Button variant="ghost" icon="trash" text={t("common.delete")} onPress={() => removeAccounts(props.channel.id, chosen().map((one) => ({ id: one.id, name: T.accountName(one) })))} />
      </FloatBar>
      <Dialog open={!!asking()} onClose={close} title={t("channels.set_priority")} footer={<><Button text={t("common.cancel")} onPress={close} /><Button text={t("channels.apply")} variant="primary" disabled={!good()} onPress={apply} /></>}>
        <Field label={t("common.priority")} help={t("channels.priority_help")}><TextField number label={t("common.priority")} value={text()} onChange={text.set} onSubmit={apply} /></Field>
      </Dialog>
    </>
  );
}
