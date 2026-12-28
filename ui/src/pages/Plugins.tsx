import { effect, signal, untracked, View, windowSize } from "nsh";
import { t, type TranslationKey } from "nsh/i18n";
import { call, say, type Said, type Plugin, type PluginAction, type PluginList, type PluginSetting, type PluginTable, type Words, why, type BoardAccount } from "../api";
import * as T from "../text";
import { Button, Card, Confirm, Drawer, EditField, Empty, Icon, IconButton, Label, Pill, SearchField, Section, Segmented, Select, Switch, toast, complain } from "../ui";
import { type AccountOption, facts, GROUPS, groupName, register, word } from "./plugins/data";

const hours = signal<"24" | "168" | "720">("168");
const query = signal("");
const shown = signal<"all" | "on" | "off">("all");
const narrow = () => windowSize().width < 1000;
const listing = signal<PluginList | null>(null);
const accounts = signal<AccountOption[]>([]);
const revision = signal(0);
const problem = signal("");
const openId = signal("");
const account = signal<string | null>(null);
const views = signal<{ at: number; id: string; words: Words; table: PluginTable | null; error: string }[]>([]);
const answer = signal("");
const ask = signal<{ title: string; text: string; action: string; run: () => Promise<unknown> } | null>(null);

const path = (id: string) => "plugins/" + encodeURIComponent(id);
async function load() {
  try {
    const [list, state] = await Promise.all([call<PluginList>("GET", "plugins"), call<{ revision: number; channels: { name: string; accounts: BoardAccount[] }[] }>("GET", "state")]);
    register(list.items);
    listing.set(list);
    revision.set(state.revision);
    accounts.set(state.channels.flatMap((c) => c.accounts.map((a) => ({ value: String(a.id), text: c.name + " / " + T.accountName(a) }))));
    problem.set("");
  } catch (error) {
    problem.set(why(error));
    if (listing()) complain(error);
  }
}

async function flip(plugin: Plugin, on: boolean, undoable = true) {
  try {
    const after = await call<Plugin>("POST", path(plugin.id) + (on ? "/enable" : "/disable"), on && plugin.sha256 ? { sha256: plugin.sha256 } : {});
    await load();
    if (on && after?.stopped) toast({ text: t("plugins.not_started", { why: say(after.stopped) }), tone: "red" });
    else toast({ text: on ? t("plugins.turned_on", { name: word(plugin.id, "name", plugin.manifest.name) }) : t("plugins.turned_off", { name: word(plugin.id, "name", plugin.manifest.name) }), undo: undoable ? () => void flip(plugin, !on, false) : undefined });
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
    toast(t("common.saved"));
  } catch (error) {
    complain(error);
  }
  await load();
}

async function readViews(plugin: Plugin) {
  const wanted = (plugin.manifest.view ?? []).map((view, at) => ({ view, at })).filter((one) => one.view.slot === "page" || one.view.slot === "compare" || (one.view.slot === "account" && account()));
  const range = hours();
  const got = await Promise.all(wanted.map(async ({ view, at }) => {
    const subject = view.slot === "account" ? "&subject=" + account() : "";
    try {
      const table = await call<PluginTable>("GET", `${path(plugin.id)}/view/${at}?hours=${range}${subject}`);
      register([], [[plugin.id, table]]);
      return { at, id: plugin.id, words: view.label, table, error: "" };
    } catch (error) {
      return { at, id: plugin.id, words: view.label, table: null, error: why(error) };
    }
  }));
  if (openId() === plugin.id && range === hours()) views.set(got);
}

async function press(plugin: Plugin, action: PluginAction) {
  const run = async () => {
    try {
      const got = await call<unknown>("POST", `${path(plugin.id)}/action/${action.id}`, action.slot === "account" ? { account: Number(account()) } : {});
      answer.set(t("common.pair", { name: word(plugin.id, `action_${action.id}`, action.label), value: facts(got) }));
      await readViews(plugin);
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
  const typed = () => spec().type !== "bool" && spec().type !== "choice";
  const commit = async (text: string) => {
    const type = spec().type;
    const parts = text.split(/[,，]+/).map((s) => s.trim()).filter(Boolean);
    const next = type === "int" || type === "num" ? Number(text) : type === "list" ? parts.map((p) => (/^\d+$/.test(p) ? Number(p) : p)) : type === "map" ? Object.fromEntries(parts.map((p) => { const [k, v = ""] = p.split("="); return [k.trim(), v.trim() !== "" && !isNaN(Number(v)) ? Number(v) : v.trim()]; })) : text;
    if (typeof next === "number" && (!text || !Number.isFinite(next))) toast({ text: t("plugins.need_number"), tone: "red" });
    else await set(props.plugin, spec().key, next);
  };
  return (
    <View class="gap-1.5 border-b border-line pb-2.5">
      <View class="flex-row items-center gap-3">
        <Label wrap grow text={name()} />
        <If when={spec().type === "bool"}><Switch label={name()} on={!!value()} onChange={(on) => void set(props.plugin, spec().key, on)} /></If>
        <If when={spec().type === "choice"}><Select class="w-32" label={name()} value={String(value())} options={(spec().choices ?? []).map((c) => ({ value: c, text: choice(c) }))} onChange={(c) => { if (c) void set(props.plugin, spec().key, c); }} /></If>
      </View>
      <If when={typed()}><EditField class="w-full" label={name()} placeholder={spec().type === "map" ? t("plugins.map_hint") : ""} value={shown()} onSave={(text) => void commit(text)} /></If>
    </View>
  );
}
const CHOICES = ["audio", "both", "drop", "refuse", "none"];
const choice = (value: string) => (CHOICES.includes(value) ? t(`plugins.choice_${value}` as TranslationKey) : value);

function Results() {
  return (
    <Each of={views()} key={(one) => one.at}>
      {(one) => (
        <Section title={word(one().id, `view_${one().at}`, one().words)}>
          <If when={one().table?.needs}><Label size="xs" wrap tone="muted" text={t("plugins.needs", { list: T.list(one().table?.needs ?? []) })} /></If>
          <If when={!one().table?.needs}>
          <If when={one().table} else={<Label size="xs" wrap tone="red" text={one().error} />}>
            {(table) => (
              <If when={table().rows.length} else={<Label size="xs" tone="muted" text={t("plugins.no_records")} />}>
                <Each of={table().rows.slice(0, 20)} key={(_, at) => at}>
                  {(row) => <View class="border-b border-line pb-1"><Label size="xs" wrap text={table().columns.map((c, i) => cell(one().id, c, row()[i])).filter(Boolean).join(t("common.comma"))} /></View>}
                </Each>
                <If when={table().more || table().rows.length > 20}><Label size="xs" tone="muted" text={t("plugins.first_20")} /></If>
              </If>
            )}
          </If>
          </If>
        </Section>
      )}
    </Each>
  );
}
function cell(id: string, column: PluginTable["columns"][number], value: unknown) {
  if (value == null || value === "") return "";
  // 单元格里插件用 said! 给的话，网关已经补好键。
  if (typeof value === "object") return word(id, `column_${column.key}`, column.label) + " " + say(value as Said);
  const n = Number(value);
  const text = column.kind === "time" ? T.date(n) + " " + T.clock(n) : column.kind === "money" ? T.money(n) : column.kind === "percent" ? T.percent(n, 1) : word(id, `value_${column.key}_${value}`, column.values?.[String(value)]) || String(value);
  return word(id, `column_${column.key}`, column.label) + " " + text;
}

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
            <Label wrap text={word(one().id, "about", one().manifest.about)} />
            <If when={one().stopped || one().last_error}><Label size="xs" wrap tone="red" text={say(one().stopped) || t("plugins.last_error", { why: say(one().last_error) })} /></If>
            <If when={one().warning}><Label size="xs" wrap tone="yellow" text={say(one().warning)} /></If>
            <If when={one().manifest.setting?.length}>
              <Section title={t("nav.settings")}><Each of={one().manifest.setting ?? []} key={(s) => s.key}>{(s) => <Setting plugin={one()} spec={s()} />}</Each></Section>
            </If>
            <If when={actions().length}>
              <Section title={t("plugins.actions")} note={one().enabled ? "" : t("plugins.off_note")}>
                <If when={needsAccount()}><Select label={t("common.account")} placeholder={accounts().length ? t("plugins.pick_account") : t("common.no_accounts")} searchable value={account()} options={accounts()} onChange={(value) => { account.set(value); answer.set(""); void readViews(one()); }} /></If>
                <View class="flex-row flex-wrap gap-2"><Each of={actions()} key={(a) => a.id}>{(a) => <Button size="sm" text={word(one().id, `action_${a().id}`, a().label)} disabled={!one().enabled || (a().slot === "account" && !account())} onPress={() => void press(one(), a())} />}</Each></View>
                <If when={answer()}><Label size="xs" wrap text={answer()} /></If>
              </Section>
            </If>
            <If when={views().length}>
              <Segmented label={t("common.range")} value={hours()} options={[{ value: "24", text: t("plugins.h24") }, { value: "168", text: t("common.week") }, { value: "720", text: t("common.month") }]} onChange={(value) => { hours.set(value); void readViews(one()); }} />
            </If>
            <Results />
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
  void readViews(plugin);
}
/** 宽屏一行一张表的列：插件、用处、关掉后、特点、开关和按钮。表头和行共用。 */
const COL = { name: "w-52", about: "min-w-0 flex-[3]", off: "min-w-0 flex-[2]", marks: "w-36", act: "w-28" };

function Item(props: { plugin: Plugin }) {
  const one = () => props.plugin;
  const off = () => word(one().id, "off", one().manifest.off);
  const halted = () => !!one().stopped && one().enabled;
  const configurable = () => !!(one().manifest.setting?.length || one().manifest.action?.length || one().manifest.view?.some((v) => v.slot !== "request") || one().last_error || notes(one().id).length);
  return (
    <View class={`min-h-13 border-t border-line px-4 py-2 ${narrow() ? "gap-1.5" : "flex-row items-center gap-4"}`}>
      <View class={narrow() ? "flex-row items-center gap-3" : COL.name}>
        <View class="min-w-0 flex-1">
          <Label strong text={word(one().id, "name", one().manifest.name) || one().id} />
          <Label size="xs" tone="muted" text={(one().form === "builtin" ? t("plugins.builtin") : t("plugins.external")) + " " + one().id} />
        </View>
        <If when={narrow()}><Actions plugin={one()} configurable={configurable()} /></If>
      </View>
      <View class={narrow() ? "" : COL.about}><Label size="xs" wrap tone={halted() ? "red" : "muted"} text={halted() ? say(one().stopped) : word(one().id, "about", one().manifest.about)} /></View>
      <View class={narrow() ? "" : COL.off}><Label size="xs" wrap tone="muted" text={narrow() && off() ? t("common.pair", { name: t("plugins.when_off"), value: off() }) : off() || say(one().warning)} /></View>
      <View class={`flex-row flex-wrap items-center gap-1 ${narrow() ? "" : COL.marks}`}>
        <If when={halted()}><Pill text={t("plugins.halted")} tone="red" /></If>
        <If when={one().manifest.edits}><Pill text={t("plugins.edits")} /></If>
        <If when={one().manifest.spends}><Pill text={t("plugins.spends")} tone="yellow" /></If>
      </View>
      <If when={!narrow()}><Actions plugin={one()} configurable={configurable()} /></If>
    </View>
  );
}
/** 开关、设置、卸载三个固定位置；没有的也占位。 */
function Actions(props: { plugin: Plugin; configurable: boolean }) {
  const one = () => props.plugin;
  return (
    <View class="w-28 flex-row items-center justify-end gap-2">
      <Switch label={t("common.enable_name", { name: word(one().id, "name", one().manifest.name) })} on={one().enabled} onChange={(on) => toggle(one(), on)} />
      <View class="w-7 items-center"><If when={props.configurable}><IconButton icon="settings" label={t("plugins.configure", { name: word(one().id, "name", one().manifest.name) })} onPress={() => open(one())} /></If></View>
      <View class="w-7 items-center"><If when={one().form !== "builtin"}><IconButton icon="trash" tone="red" label={t("plugins.remove_of", { name: word(one().id, "name", one().manifest.name) })} onPress={() => remove(one().id)} /></If></View>
    </View>
  );
}
function Head() {
  return (
    <View class="min-h-9 flex-row items-center gap-4 bg-muted px-4">
      <View class={COL.name}><Label size="xs" tone="muted" text={t("nav.plugins")} /></View>
      <View class={COL.about}><Label size="xs" tone="muted" text={t("plugins.col_about")} /></View>
      <View class={COL.off}><Label size="xs" tone="muted" text={t("plugins.when_off")} /></View>
      <View class={COL.marks}><Label size="xs" tone="muted" text={t("plugins.col_marks")} /></View>
      <View class={COL.act}><Label size="xs" tone="muted" text={t("plugins.col_switch")} /></View>
    </View>
  );
}
const ICON = { route: "rotation", detect: "test", convert: "client", cost: "cost", record: "requests", notify: "info", client: "client", other: "plugins" } as const;

export function Plugins() {
  effect(() => untracked(() => void load()));
  const matches = (one: Plugin) => (shown() === "all" || (shown() === "on") === one.enabled) && (word(one.id, "name", one.manifest.name) + one.id + word(one.id, "about", one.manifest.about) + word(one.id, "off", one.manifest.off)).toLowerCase().includes(query().trim().toLowerCase());
  const items = (group: string) => (listing()?.items ?? []).filter((one) => ((GROUPS as readonly string[]).includes(one.manifest.group ?? "") ? one.manifest.group : "other") === group && matches(one));
  const groups = () => GROUPS.filter((g) => items(g).length);
  const resume = async () => { try { await call("POST", "plugins/resume"); toast(t("plugins.resumed")); } catch (error) { complain(error); } await load(); };
  return (
    <If when={listing()} else={<If when={problem()} else={<Empty icon="spin" title={t("plugins.loading")} />}><Empty icon="warn" title={t("plugins.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={load} /></Empty></If>}>
      <View class="w-full max-w-300 gap-3 self-center">
        <If when={listing()!.paused}><Card><Label wrap tone="yellow" text={say(listing()!.paused)} /><Button text={t("plugins.resume")} onPress={resume} /></Card></If>
        <View class="flex-row flex-wrap items-center gap-2">
          <SearchField label={t("plugins.search")} placeholder={t("plugins.search")} value={query()} onChange={query.set} />
          <Segmented label={t("common.status")} value={shown()} options={[{ value: "all", text: t("common.all") }, { value: "on", text: t("plugins.on") }, { value: "off", text: t("plugins.off") }]} onChange={shown.set} />
        </View>
        <If when={groups().length} else={<Empty icon="search" title={t("plugins.no_match")} />}>
          <Card flush>
            <If when={!narrow()}><Head /></If>
            <Each of={groups()} key={(g) => g}>
              {(group) => (
                <>
                  <View class="min-h-8 flex-row items-center gap-2 border-t border-line bg-muted px-4">
                    <Icon name={ICON[group()]} size="sm" tone="muted" />
                    <Label strong size="xs" text={groupName(group()) + " " + items(group()).length} />
                  </View>
                  <Each of={items(group())} key={(one) => one.id}>{(one) => <Item plugin={one()} />}</Each>
                </>
              )}
            </Each>
          </Card>
        </If>
      </View>
      <Panel />
      <Confirm open={!!ask()} onClose={() => ask.set(null)} title={ask()?.title ?? ""} text={ask()?.text ?? ""} action={ask()?.action ?? ""} onConfirm={() => { const run = ask()?.run; ask.set(null); void run?.(); }} />
    </If>
  );
}
