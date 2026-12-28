import { effect, signal, untracked, View, windowSize } from "nsh";
import { call, type Plugin, type PluginAction, type PluginList, type PluginSetting, type PluginTable } from "../api";
import * as T from "../text";
import { Button, Card, Confirm, Drawer, EditField, Empty, Icon, IconButton, Label, Pill, SearchField, Section, Segmented, Select, Switch, toast } from "../ui";
import { type AccountOption, facts, GROUPS, said, why } from "./plugins/data";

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
const views = signal<{ label: string; table: PluginTable | null; error: string }[]>([]);
const answer = signal("");
const ask = signal<{ title: string; text: string; action: string; run: () => Promise<unknown> } | null>(null);

const fail = (error: unknown) => toast({ text: why(error), tone: "red" });
const path = (id: string) => "plugins/" + encodeURIComponent(id);
async function load() {
  try {
    const [list, state] = await Promise.all([call<PluginList>("GET", "plugins"), call<{ revision: number; channels: { name: string; accounts: { id: number; label: string }[] }[] }>("GET", "state")]);
    listing.set(list);
    revision.set(state.revision);
    accounts.set(state.channels.flatMap((c) => c.accounts.map((a) => ({ value: String(a.id), text: c.name + " / " + (a.label || a.id) }))));
    problem.set("");
  } catch (error) {
    problem.set(why(error));
    if (listing()) fail(error);
  }
}

async function flip(plugin: Plugin, on: boolean, undoable = true) {
  try {
    const after = await call<Plugin>("POST", path(plugin.id) + (on ? "/enable" : "/disable"), on && plugin.sha256 ? { sha256: plugin.sha256 } : {});
    await load();
    if (on && after?.stopped) toast({ text: "没能运行：" + after.stopped, tone: "red" });
    else toast({ text: (on ? "已启用 " : "已关闭 ") + said(plugin.manifest.name), undo: undoable ? () => void flip(plugin, !on, false) : undefined });
  } catch (error) {
    fail(error);
    await load();
  }
}
function toggle(plugin: Plugin, on: boolean) {
  // 外部插件是原生程序，启用前要认一次。
  if (on && plugin.form === "dll") ask.set({ title: "启用外部插件", text: `它会以你的权限运行，能读写你的文件。只启用信得过的。SHA-256：${plugin.sha256}`, action: "启用", run: () => flip(plugin, true) });
  else void flip(plugin, on);
}

async function set(plugin: Plugin, key: string, value: unknown) {
  try {
    await call("PATCH", "config", { revision: revision(), set: { [`/feature/${plugin.id}/${key}`]: value } });
    toast("已保存");
  } catch (error) {
    fail(error);
  }
  await load();
}

async function readViews(plugin: Plugin) {
  const wanted = (plugin.manifest.view ?? []).map((view, at) => ({ view, at })).filter((one) => one.view.slot === "page" || one.view.slot === "compare" || (one.view.slot === "account" && account()));
  const range = hours();
  const got = await Promise.all(wanted.map(async ({ view, at }) => {
    const subject = view.slot === "account" ? "&subject=" + account() : "";
    try {
      return { label: said(view.label), table: await call<PluginTable>("GET", `${path(plugin.id)}/view/${at}?hours=${range}${subject}`), error: "" };
    } catch (error) {
      return { label: said(view.label), table: null, error: why(error) };
    }
  }));
  if (openId() === plugin.id && range === hours()) views.set(got);
}

async function press(plugin: Plugin, action: PluginAction) {
  const run = async () => {
    try {
      const got = await call<unknown>("POST", `${path(plugin.id)}/action/${action.id}`, action.slot === "account" ? { account: Number(account()) } : {});
      answer.set(said(action.label) + "：" + facts(got));
      await readViews(plugin);
    } catch (error) {
      answer.set(said(action.label) + "没成功：" + why(error));
    }
  };
  if (action.confirm) ask.set({ title: said(action.label), text: said(action.confirm), action: said(action.label), run });
  else await run();
}

function Setting(props: { plugin: Plugin; spec: PluginSetting }) {
  const spec = () => props.spec;
  const value = () => props.plugin.settings?.[spec().key] ?? spec().default;
  const shown = () => (spec().type === "map" ? Object.entries(value() as object).map(([k, v]) => k + "=" + v).join(", ") : Array.isArray(value()) ? (value() as unknown[]).join(", ") : String(value() ?? ""));
  const name = () => said(spec().label) || spec().key;
  const typed = () => spec().type !== "bool" && spec().type !== "choice";
  const commit = async (text: string) => {
    const type = spec().type;
    const parts = text.split(/[,，]+/).map((s) => s.trim()).filter(Boolean);
    const next = type === "int" || type === "num" ? Number(text) : type === "list" ? parts.map((p) => (/^\d+$/.test(p) ? Number(p) : p)) : type === "map" ? Object.fromEntries(parts.map((p) => { const [k, v = ""] = p.split("="); return [k.trim(), v.trim() !== "" && !isNaN(Number(v)) ? Number(v) : v.trim()]; })) : text;
    if (typeof next === "number" && (!text || !Number.isFinite(next))) toast({ text: "要填数字", tone: "red" });
    else await set(props.plugin, spec().key, next);
  };
  return (
    <View class="gap-1.5 border-b border-line pb-2.5">
      <View class="flex-row items-center gap-3">
        <Label wrap grow text={name()} />
        <If when={spec().type === "bool"}><Switch label={name()} on={!!value()} onChange={(on) => void set(props.plugin, spec().key, on)} /></If>
        <If when={spec().type === "choice"}><Select class="w-32" label={name()} value={String(value())} options={(spec().choices ?? []).map((c) => ({ value: c, text: CHOICE[c] ?? c }))} onChange={(c) => { if (c) void set(props.plugin, spec().key, c); }} /></If>
      </View>
      <If when={typed()}><EditField class="w-full" label={name()} placeholder={spec().type === "map" ? "名字=值，逗号隔开" : ""} value={shown()} onSave={(text) => void commit(text)} /></If>
    </View>
  );
}
const CHOICE: Record<string, string> = { audio: "音频", both: "两种都测", drop: "去掉后继续", refuse: "换一个渠道", none: "不出错" };

function Results() {
  return (
    <Each of={views()} key={(one) => one.label}>
      {(one) => (
        <Section title={one().label}>
          <If when={one().table?.needs}><Label size="xs" wrap tone="muted" text={"要先启用：" + (one().table?.needs ?? []).join("、")} /></If>
          <If when={!one().table?.needs}>
          <If when={one().table} else={<Label size="xs" wrap tone="red" text={one().error} />}>
            {(table) => (
              <If when={table().rows.length} else={<Label size="xs" tone="muted" text="还没有记录" />}>
                <Each of={table().rows.slice(0, 20)} key={(_, at) => at}>
                  {(row) => <View class="border-b border-line pb-1"><Label size="xs" wrap text={table().columns.map((c, i) => cell(c, row()[i])).filter(Boolean).join("，")} /></View>}
                </Each>
                <If when={table().more || table().rows.length > 20}><Label size="xs" tone="muted" text="只列出前 20 条" /></If>
              </If>
            )}
          </If>
          </If>
        </Section>
      )}
    </Each>
  );
}
function cell(column: PluginTable["columns"][number], value: unknown) {
  if (value == null || value === "") return "";
  const n = Number(value);
  const text = column.kind === "time" ? T.date(n) + " " + T.clock(n) : column.kind === "money" ? T.money(n) : column.kind === "percent" ? T.percent(n, 1) : said(column.values?.[String(value)]) || String(value);
  return said(column.label) + " " + text;
}

const notes = (id: string) => (listing()?.events ?? []).filter((one) => one.plugin === id).slice(-20).reverse();

function remove(id: string) {
  ask.set({ title: "卸载插件", text: "删掉它的文件和设置，记下的数据留着。", action: "卸载", run: async () => { try { await call("DELETE", path(id)); openId.set(""); toast("已卸载 " + id); } catch (error) { fail(error); } await load(); } });
}

function Panel() {
  const plugin = () => listing()?.items.find((one) => one.id === openId());
  const actions = () => (plugin()?.manifest.action ?? []).filter((a) => !a.slot || a.slot === "page" || a.slot === "account");
  const needsAccount = () => actions().some((a) => a.slot === "account") || (plugin()?.manifest.view ?? []).some((v) => v.slot === "account");
  return (
    <Drawer open={!!plugin()} onClose={() => openId.set("")} title={said(plugin()?.manifest.name)} note={plugin() ? plugin()!.id + " " + plugin()!.version : ""}>
      <If when={plugin()}>
        {(one) => (
          <>
            <Label wrap text={said(one().manifest.about)} />
            <If when={one().stopped || one().last_error}><Label size="xs" wrap tone="red" text={one().stopped || "最近一次出错：" + one().last_error} /></If>
            <If when={one().warning}><Label size="xs" wrap tone="yellow" text={one().warning} /></If>
            <If when={one().manifest.setting?.length}>
              <Section title="设置"><Each of={one().manifest.setting ?? []} key={(s) => s.key}>{(s) => <Setting plugin={one()} spec={s()} />}</Each></Section>
            </If>
            <If when={actions().length}>
              <Section title="操作" note={one().enabled ? "" : "插件关着，开了才能用"}>
                <If when={needsAccount()}><Select label="账号" placeholder={accounts().length ? "先选账号" : "还没有账号"} searchable value={account()} options={accounts()} onChange={(value) => { account.set(value); answer.set(""); void readViews(one()); }} /></If>
                <View class="flex-row flex-wrap gap-2"><Each of={actions()} key={(a) => a.id}>{(a) => <Button size="sm" text={said(a().label)} disabled={!one().enabled || (a().slot === "account" && !account())} onPress={() => void press(one(), a())} />}</Each></View>
                <If when={answer()}><Label size="xs" wrap text={answer()} /></If>
              </Section>
            </If>
            <If when={views().length}>
              <Segmented label="时间范围" value={hours()} options={[{ value: "24", text: "24 小时" }, { value: "168", text: "7 天" }, { value: "720", text: "30 天" }]} onChange={(value) => { hours.set(value); void readViews(one()); }} />
            </If>
            <Results />
            <If when={notes(one().id).length}>
              <Section title="最近消息">
                <Each of={notes(one().id)} key={(_, at) => at}>
                  {(note) => <View class="border-b border-line pb-1"><Label size="xs" wrap tone={note().kind === "error" ? "red" : note().kind === "warn" ? "yellow" : "muted"} text={T.date(note().time_ms) + " " + T.clock(note().time_ms) + "  " + (note().title ? note().title + "：" : "") + note().text} /></View>}
                </Each>
              </Section>
            </If>
            <If when={one().form !== "builtin"}>
              <Button variant="danger" icon="trash" text="卸载" onPress={() => remove(one().id)} />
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
  const off = () => said(one().manifest.off);
  const halted = () => !!one().stopped && one().enabled;
  const configurable = () => !!(one().manifest.setting?.length || one().manifest.action?.length || one().manifest.view?.some((v) => v.slot !== "request") || one().last_error || notes(one().id).length);
  return (
    <View class={`min-h-13 border-t border-line px-4 py-2 ${narrow() ? "gap-1.5" : "flex-row items-center gap-4"}`}>
      <View class={narrow() ? "flex-row items-center gap-3" : COL.name}>
        <View class="min-w-0 flex-1">
          <Label strong text={said(one().manifest.name) || one().id} />
          <Label size="xs" tone="muted" text={(one().form === "builtin" ? "内置 " : "外部 ") + one().id} />
        </View>
        <If when={narrow()}><Actions plugin={one()} configurable={configurable()} /></If>
      </View>
      <View class={narrow() ? "" : COL.about}><Label size="xs" wrap tone={halted() ? "red" : "muted"} text={halted() ? one().stopped : said(one().manifest.about)} /></View>
      <View class={narrow() ? "" : COL.off}><Label size="xs" wrap tone="muted" text={(narrow() && off() ? "关掉后：" : "") + (off() || one().warning)} /></View>
      <View class={`flex-row flex-wrap items-center gap-1 ${narrow() ? "" : COL.marks}`}>
        <If when={halted()}><Pill text="已停用" tone="red" /></If>
        <If when={one().manifest.edits} else={<Pill text="只看" />}><Pill text="会改请求" /></If>
        <If when={one().manifest.spends}><Pill text="会花钱" tone="yellow" /></If>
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
      <Switch label={"启用 " + said(one().manifest.name)} on={one().enabled} onChange={(on) => toggle(one(), on)} />
      <View class="w-7 items-center"><If when={props.configurable}><IconButton icon="settings" label={"设置 " + said(one().manifest.name)} onPress={() => open(one())} /></If></View>
      <View class="w-7 items-center"><If when={one().form !== "builtin"}><IconButton icon="trash" tone="red" label={"卸载 " + said(one().manifest.name)} onPress={() => remove(one().id)} /></If></View>
    </View>
  );
}
function Head() {
  return (
    <View class="min-h-9 flex-row items-center gap-4 bg-muted px-4">
      <View class={COL.name}><Label size="xs" tone="muted" text="插件" /></View>
      <View class={COL.about}><Label size="xs" tone="muted" text="用处" /></View>
      <View class={COL.off}><Label size="xs" tone="muted" text="关掉后" /></View>
      <View class={COL.marks}><Label size="xs" tone="muted" text="特点" /></View>
      <View class={COL.act}><Label size="xs" tone="muted" text="开关" /></View>
    </View>
  );
}
const ICON = { route: "rotation", detect: "test", convert: "client", cost: "cost", record: "requests", notify: "info", client: "client", other: "plugins" } as const;

export function Plugins() {
  effect(() => untracked(() => void load()));
  const matches = (one: Plugin) => (shown() === "all" || (shown() === "on") === one.enabled) && (said(one.manifest.name) + one.id + said(one.manifest.about) + said(one.manifest.off)).toLowerCase().includes(query().trim().toLowerCase());
  const items = (group: string) => (listing()?.items ?? []).filter((one) => (GROUPS.some((g) => g.id === one.manifest.group) ? one.manifest.group : "other") === group && matches(one));
  const groups = () => GROUPS.filter((g) => items(g.id).length);
  const resume = async () => { try { await call("POST", "plugins/resume"); toast("已恢复外部插件"); } catch (error) { fail(error); } await load(); };
  return (
    <If when={listing()} else={<If when={problem()} else={<Empty icon="spin" title="正在读取插件" />}><Empty icon="warn" title="读不到插件" text={problem()}><Button text="重试" icon="refresh" variant="primary" onPress={load} /></Empty></If>}>
      <View class="w-full max-w-300 gap-3 self-center">
        <If when={listing()!.paused}><Card><Label wrap tone="yellow" text={listing()!.paused} /><Button text="恢复外部插件" onPress={resume} /></Card></If>
        <View class="flex-row flex-wrap items-center gap-2">
          <SearchField label="搜索插件" placeholder="搜索插件" value={query()} onChange={query.set} />
          <Segmented label="状态" value={shown()} options={[{ value: "all", text: "全部" }, { value: "on", text: "已启用" }, { value: "off", text: "已停用" }]} onChange={shown.set} />
        </View>
        <If when={groups().length} else={<Empty icon="search" title="没有符合的插件" />}>
          <Card flush>
            <If when={!narrow()}><Head /></If>
            <Each of={groups()} key={(g) => g.id}>
              {(group) => (
                <>
                  <View class="min-h-8 flex-row items-center gap-2 border-t border-line bg-muted px-4">
                    <Icon name={ICON[group().id as keyof typeof ICON]} size="sm" tone="muted" />
                    <Label strong size="xs" text={group().title + " " + items(group().id).length} />
                  </View>
                  <Each of={items(group().id)} key={(one) => one.id}>{(one) => <Item plugin={one()} />}</Each>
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
