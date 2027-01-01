import { cleanup, computed, signal, View, windowSize } from "nsh";
import { t, type TranslationKey } from "nsh/i18n";
import { call, type Check, guard, listen, say, type Plugin, type PluginAction, type PluginList, type PluginSetting, why, getState } from "../api";
import { paced } from "../pace";
import { go } from "../shell/routes";
import * as T from "../text";
import { Button, Card, Confirm, Drawer, EditField, Empty, Icon, type IconName, Label, Mini, Pill, SearchField, Section, Segmented, Select, Switch, toast, complain } from "../ui";
import { ICONS } from "../ui/icons";
import { WASH } from "../ui/tokens";
import { readViews, type ViewGot, ViewList } from "./plugins/Views";
import { type AccountOption, facts, register, word } from "./plugins/data";

const hours = signal<"24" | "168" | "720">("168");
const query = signal("");
const shown = signal<"all" | "on" | "off">("all");
const narrow = () => windowSize().width < 760;
const wide = () => windowSize().width >= 1180;
const listing = signal<PluginList | null>(null);
const accounts = signal<AccountOption[]>([]);
const revision = signal(0);
const problem = signal("");
const openId = signal("");
const account = signal<string | null>(null);
const views = signal<ViewGot[]>([]);
const answer = signal("");
const ask = signal<{ title: string; text: string; action: string; run: () => Promise<unknown> } | null>(null);

/** 别的页要打开的插件设置。列表读到后打开一次。 */
let wanted = "";
export function showPlugin(id: string) {
  wanted = id;
  go("plugins");
  void load();
}

const path = (id: string) => "plugins/" + encodeURIComponent(id);
async function load() {
  try {
    const [list, state] = await Promise.all([call<PluginList>("GET", "plugins"), getState()]);
    register(list.items);
    listing.set(list);
    revision.set(state.revision);
    accounts.set(state.channels.flatMap((c) => c.accounts.map((a) => ({ value: String(a.id), text: c.name + " / " + T.accountName(a) }))));
    problem.set("");
    const asked = list.items.find((one) => one.id === wanted);
    if (asked) {
      wanted = "";
      open(asked);
    }
  } catch (error) {
    problem.set(why(error));
    if (listing()) complain(error);
  }
}

async function flip(plugin: Plugin, on: boolean, undoable = true, check?: Check) {
  try {
    await check?.();
    const after = await call<Plugin>("POST", path(plugin.id) + (on ? "/enable" : "/disable"), on && plugin.sha256 ? { sha256: plugin.sha256 } : {});
    await load();
    const mine = undoable ? guard(async () => (await call<PluginList>("GET", "plugins")).items.find((one) => one.id === plugin.id)?.enabled) : undefined;
    if (on && after?.stopped) toast({ text: t("plugins.not_started", { why: say(after.stopped) }), tone: "red" });
    else toast({ text: on ? t("plugins.turned_on", { name: word(plugin.id, "name", plugin.manifest.name) }) : t("plugins.turned_off", { name: word(plugin.id, "name", plugin.manifest.name) }), undo: mine && (() => void flip(plugin, !on, false, mine)) });
  } catch (error) {
    complain(error);
    await load();
  }
}
function toggle(plugin: Plugin, on: boolean) {
  // 外部插件是原生程序，启用前要认一次。
  if (on && plugin.form === "dll") ask.set({ title: t("plugins.enable_external"), text: t("plugins.external_warn", { hash: plugin.sha256 }), action: t("common.enable"), run: () => flip(plugin, true) });
  else void flip(plugin, on);
}

async function set(plugin: Plugin, key: string, value: unknown) {
  try {
    await call("PATCH", "config", { revision: revision(), set: { [`/feature/${plugin.id}/${key}`]: value } });
    const field = plugin.manifest.setting?.find((one) => one.key === key);
    const name = field ? word(plugin.id, `setting_${key}`, field.label) : key;
    toast(t(typeof value === "boolean" ? (value ? "plugins.turned_on" : "plugins.turned_off") : "channels.setting_saved", { name }));
  } catch (error) {
    complain(error);
  }
  await load();
}

async function loadViews(plugin: Plugin) {
  const range = hours();
  const got = await readViews(plugin, (slot) => slot === "page" || slot === "compare" || (slot === "account" && !!account()), (slot) => `?hours=${range}${slot === "account" ? "&subject=" + account() : ""}`);
  if (openId() === plugin.id && range === hours()) views.set(got);
}

async function press(plugin: Plugin, action: PluginAction) {
  const run = async () => {
    try {
      const got = await call<unknown>("POST", `${path(plugin.id)}/action/${action.id}`, action.slot === "account" ? { account: Number(account()) } : {});
      answer.set(t("common.pair", { name: word(plugin.id, `action_${action.id}`, action.label), value: facts(got) }));
      await loadViews(plugin);
    } catch (error) {
      answer.set(t("plugins.action_failed", { name: word(plugin.id, `action_${action.id}`, action.label), why: why(error) }));
    }
  };
  if (action.confirm) {
    const name = word(plugin.id, `action_${action.id}`, action.label);
    ask.set({ title: name, text: word(plugin.id, `confirm_${action.id}`, action.confirm), action: name, run });
  }
  else await run();
}

function Setting(props: { plugin: Plugin; spec: PluginSetting }) {
  const spec = () => props.spec;
  const value = () => props.plugin.settings?.[spec().key] ?? spec().default;
  const shown = () => (spec().type === "map" ? Object.entries(value() as object).map(([k, v]) => k + "=" + v).join(", ") : Array.isArray(value()) ? (value() as unknown[]).join(", ") : String(value() ?? ""));
  const name = () => word(props.plugin.id, `setting_${spec().key}`, spec().label) || spec().key;
  /** 名字末尾括号里的是说明，写成第二行。 */
  const parts = () => /^(.+?)\s*[（(](.+)[）)]$/.exec(name()) ?? ["", name(), ""];
  const note = () => word(props.plugin.id, `setting_note_${spec().key}`, spec().note) || parts()[2];
  const number = () => spec().type === "int" || spec().type === "num";
  const typed = () => !number() && spec().type !== "bool" && spec().type !== "choice";
  const commit = async (text: string) => {
    const type = spec().type;
    const items = text.split(/[,，]+/).map((s) => s.trim()).filter(Boolean);
    const next = number() ? Number(text) : type === "list" ? items.map((p) => (/^\d+$/.test(p) ? Number(p) : p)) : type === "map" ? Object.fromEntries(items.map((p) => { const [k, v = ""] = p.split("="); return [k.trim(), v.trim() !== "" && !isNaN(Number(v)) ? Number(v) : v.trim()]; })) : text;
    if (typeof next === "number" && (!text || !Number.isFinite(next))) toast({ text: t("plugins.need_number"), tone: "red" });
    else await set(props.plugin, spec().key, next);
  };
  return (
    <View class="gap-1.5 border-b border-line pb-2.5">
      <View class="min-h-8 flex-row items-center gap-3">
        <View class="min-w-0 flex-1 gap-0.5"><Label wrap text={parts()[1]} /><If when={note()}><Label size="xs" wrap tone="muted" text={note()} /></If></View>
        <If when={spec().type === "bool"}><Switch label={name()} on={!!value()} onChange={(on) => void set(props.plugin, spec().key, on)} /></If>

        <If when={number()}><EditField number class="w-32" label={name()} value={shown()} onSave={(text) => void commit(text)} /></If>
      </View>
      <If when={spec().type === "choice"}><Select class="w-full" label={name()} value={String(value())} options={(spec().choices ?? []).map((c) => ({ value: c, text: choice(c) }))} onChange={(c) => { if (c) void set(props.plugin, spec().key, c); }} /></If>
      <If when={typed()}><EditField class="w-full" label={name()} placeholder={spec().type === "map" ? t("plugins.map_hint") : ""} value={shown()} onSave={(text) => void commit(text)} /></If>
    </View>
  );
}
const CHOICES = ["audio", "both", "drop", "refuse", "none", "reject", "send"];
const choice = (value: string) => (CHOICES.includes(value) ? t(`plugins.choice_${value}` as TranslationKey) : value);

const notes = (id: string) => (listing()?.events ?? []).filter((one) => one.plugin === id).slice(-20).reverse();

function remove(id: string) {
  ask.set({ title: t("plugins.remove_title"), text: t("plugins.remove_warn"), action: t("plugins.remove"), run: async () => { try { await call("DELETE", path(id)); openId.set(""); toast(t("plugins.removed", { id })); } catch (error) { complain(error); } await load(); } });
}

function Panel() {
  const plugin = () => listing()?.items.find((one) => one.id === openId());
  const actions = () => (plugin()?.manifest.action ?? []).filter((a) => !a.slot || a.slot === "page" || a.slot === "account");
  const needsAccount = () => actions().some((a) => a.slot === "account") || (plugin()?.manifest.view ?? []).some((v) => v.slot === "account");
  return (
    <Drawer open={!!plugin()} onClose={() => openId.set("")} title={word(openId(), "name", plugin()?.manifest.name)} note={plugin() ? plugin()!.id + " " + plugin()!.version : ""}>
      <If when={plugin()}>
        {(one) => (
          <>
            <View class="gap-1"><Label wrap text={word(one().id, "about", one().manifest.about)} /><If when={word(one().id, "off", one().manifest.off)}>{(off) => <Label size="xs" wrap tone="muted" text={t("common.pair", { name: t("plugins.when_off"), value: off() })} />}</If></View>
            <If when={one().stopped || one().last_error}><Label size="xs" wrap tone="red" text={say(one().stopped) || t("plugins.last_error", { why: say(one().last_error) })} /></If>
            <If when={one().warning}><Label size="xs" wrap tone="yellow" text={say(one().warning)} /></If>
            <If when={one().manifest.setting?.length}>
              <Section title={t("nav.settings")}><Each of={one().manifest.setting ?? []} key={(s) => s.key}>{(s) => <Setting plugin={one()} spec={s()} />}</Each></Section>
            </If>
            <If when={actions().length}>
              <Section title={t("plugins.actions")} note={one().enabled ? "" : t("plugins.off_note")}>
                <If when={needsAccount()}><Select label={t("common.account")} placeholder={accounts().length ? t("plugins.pick_account") : t("common.no_accounts")} searchable value={account()} options={accounts()} onChange={(value) => { account.set(value); answer.set(""); void loadViews(one()); }} /></If>
                <View class="flex-row flex-wrap gap-2"><Each of={actions()} key={(a) => a.id}>{(a) => <Button size="sm" text={word(one().id, `action_${a().id}`, a().label)} disabled={!one().enabled || (a().slot === "account" && !account())} onPress={() => void press(one(), a())} />}</Each></View>
                <If when={answer()}><Label size="xs" wrap text={answer()} /></If>
              </Section>
            </If>
            <If when={views().length}>
              <Segmented label={t("common.range")} value={hours()} options={[{ value: "24", text: t("plugins.h24") }, { value: "168", text: t("common.week") }, { value: "720", text: t("common.month") }]} onChange={(value) => { hours.set(value); void loadViews(one()); }} />
            </If>
            <ViewList list={views()} />
            <If when={notes(one().id).length}>
              <Section title={t("plugins.messages")}>
                <Each of={notes(one().id)} key={(_, at) => at}>
                  {(note) => <View class="border-b border-line pb-1"><Label size="xs" wrap tone={note().kind === "error" ? "red" : note().kind === "warn" ? "yellow" : "muted"} text={T.date(note().time_ms) + " " + T.clock(note().time_ms) + "  " + (note().title ? t("common.pair", { name: say(note().title), value: say(note().text) }) : say(note().text))} /></View>}
                </Each>
              </Section>
            </If>
            <If when={one().form !== "builtin"}>
              <Button variant="danger" icon="trash" text={t("plugins.remove")} onPress={() => remove(one().id)} />
            </If>
          </>
        )}
      </If>
    </Drawer>
  );
}

function open(plugin: Plugin) {
  views.set([]);
  answer.set("");
  account.set(null);
  openId.set(plugin.id);
  void loadViews(plugin);
}
const nameOf = (one: Plugin) => word(one.id, "name", one.manifest.name) || one.id;
const halted = (one: Plugin) => one.enabled && !!one.stopped;
const symbol = (name?: string): IconName => (name && name in ICONS ? name as IconName : "plugins");

/** 整行都能点开。出错的行说原因，给一个重试。 */
function Item(props: { plugin: Plugin }) {
  const one = () => props.plugin;
  const marks = () => (
    <>
      <If when={one().manifest.edits}><Mini icon="edit" text={t("plugins.edits")} tip={t("plugins.edits_tip")} /></If>
      <If when={one().manifest.spends}><Mini icon="cost" tone="yellow" text={t("plugins.spends")} tip={t("plugins.spends_tip")} /></If>
    </>
  );
  return (
    <View focusable accessibilityLabel={t("plugins.configure", { name: nameOf(one()) })} onPress={() => open(one())}
      class={`min-h-14 flex-row items-center gap-3 border-t border-line px-4 py-2 hover:bg-accent active:bg-muted focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring ${WASH}`}>
      <View class={`size-8 items-center justify-center rounded-(--radius) ${halted(one()) ? "bg-destructive-soft" : one().enabled ? "bg-brand-soft" : "bg-muted"}`}><Icon name={symbol(one().manifest.icon)} tone={halted(one()) ? "red" : one().enabled ? "brand" : "muted"} /></View>
      <View class="min-w-0 flex-1 gap-0.5">
        <View class="flex-row items-center gap-2"><Label strong tone={one().enabled ? "default" : "muted"} text={nameOf(one())} /><If when={one().form !== "builtin"}><Pill text={t("plugins.external")} /></If></View>
        <Label size="xs" wrap tone={halted(one()) ? "red" : "muted"} text={halted(one()) ? say(one().stopped) : word(one().id, "about", one().manifest.about)} />
        <If when={narrow() && (one().manifest.edits || one().manifest.spends)}><View class="flex-row gap-3">{marks()}</View></If>
      </View>
      <If when={!narrow()}><View class="flex-row gap-4">{marks()}</View></If>
      <If when={halted(one())}><Button size="sm" icon="refresh" text={t("common.retry")} onPress={() => toggle(one(), true)} /></If>
      <Switch label={t("common.enable_name", { name: nameOf(one()) })} on={one().enabled} onChange={(on) => toggle(one(), on)} />
    </View>
  );
}
function Group(props: { icon: IconName; name: string; items: Plugin[]; red?: boolean }) {
  return (
    <If when={props.items.length}>
      <Card flush>
        <View class="h-9 flex-row items-center gap-2 bg-head px-4"><Icon name={props.icon} size="sm" tone={props.red ? "red" : "muted"} /><Label strong size="xs" tone={props.red ? "red" : "muted"} text={props.name} /><Label size="xs" tone="muted" text={String(props.items.length)} /></View>
        <Each of={props.items} key={(one) => one.id}>{(one) => <Item plugin={one()} />}</Each>
      </Card>
    </If>
  );
}
/** 宽窗口分两栏，一屏看全。 */
const COLUMNS: { id: "route" | "detect" | "record" | "client"; icon: IconName }[][] = [
  [{ id: "route", icon: "rotation" }, { id: "record", icon: "requests" }],
  [{ id: "detect", icon: "test" }, { id: "client", icon: "client" }],
];

export function Plugins() {
  const fresh = paced(load, 1000);
  fresh.later();
  // 出错停下来时页面要马上换到“出错”那组，不等人刷新。
  const stop = listen((event) => { if (["open", "banners", "plugin"].includes(event)) fresh.later(); });
  cleanup(() => { stop(); fresh.stop(); });
  const matches = (one: Plugin) => (shown() === "all" || (shown() === "on") === one.enabled) && (nameOf(one) + one.id + word(one.id, "about", one.manifest.about)).toLowerCase().includes(query().trim().toLowerCase());
  const items = computed(() => (listing()?.items ?? []).filter(matches));
  // 清单读不出来的没有分组，跟着“记录”那组。
  const mine = (group: string) => items().filter((one) => !halted(one) && (one.manifest.group ?? "record") === group);
  const resume = async () => { try { await call("POST", "plugins/resume"); toast(t("plugins.resumed")); } catch (error) { complain(error); } await load(); };
  return (
    <If when={listing()} else={<If when={problem()} else={<Empty icon="spin" title={t("plugins.loading")} />}><Empty icon="warn" title={t("plugins.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={load} /></Empty></If>}>
      <View class="w-full gap-3">
        <If when={listing()!.paused}><Card><Label wrap tone="yellow" text={say(listing()!.paused)} /><Button text={t("plugins.resume")} onPress={resume} /></Card></If>
        <View class="flex-row flex-wrap items-center gap-2">
          <SearchField label={t("plugins.search")} placeholder={t("plugins.search")} value={query()} onChange={query.set} />
          <Segmented label={t("common.status")} value={shown()} options={[{ value: "all", text: t("common.all") }, { value: "on", text: t("plugins.on") }, { value: "off", text: t("plugins.off") }]} onChange={shown.set} />
        </View>
        <If when={items().length} else={<Empty icon="search" title={t("plugins.no_match")} />}>
          <Group red icon="warn" name={t("plugins.halted")} items={items().filter(halted)} />
          <View class={`gap-3 ${wide() ? "flex-row items-start" : ""}`}>
            <Each of={COLUMNS} key={(_, at) => at}>
              {(groups) => <View class={`gap-3 ${wide() ? "min-w-0 flex-1" : ""}`}><Each of={groups()} key={(one) => one.id}>{(one) => <Group icon={one().icon} name={t(`plugins.group_${one().id}`)} items={mine(one().id)} />}</Each></View>}
            </Each>
          </View>
        </If>
      </View>
      <Panel />
      <Confirm open={!!ask()} onClose={() => ask.set(null)} title={ask()?.title ?? ""} text={ask()?.text ?? ""} action={ask()?.action ?? ""} onConfirm={() => { const run = ask()?.run; ask.set(null); void run?.(); }} />
    </If>
  );
}
