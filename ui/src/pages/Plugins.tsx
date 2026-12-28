import { effect, signal, untracked, View } from "nsh";
import { call } from "../api";
import * as T from "../text";
import { Button, Card, Confirm, Drawer, Empty, Label, Pill, Section, Select, Switch, TextField, toast } from "../ui";
import { type Action, type Account, type Plugin, facts, GROUPS, groupOf, said, type Spec, type Table, why } from "./plugins/data";

interface Listing { items: Plugin[]; paused: string }
const listing = signal<Listing | null>(null);
const accounts = signal<Account[]>([]);
const revision = signal(0);
const problem = signal("");
const openId = signal("");
const account = signal<string | null>(null);
const views = signal<{ label: string; table: Table | null; error: string }[]>([]);
const answer = signal("");
const ask = signal<{ title: string; text: string; action: string; run: () => Promise<unknown> } | null>(null);

const fail = (error: unknown) => toast({ text: why(error), tone: "red" });
const path = (id: string) => "plugins/" + encodeURIComponent(id);
async function load() {
  try {
    const [list, state] = await Promise.all([call<Listing>("GET", "plugins"), call<{ revision: number; channels: { name: string; accounts: { id: number; label: string }[] }[] }>("GET", "state")]);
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
  const since = Date.now() - 7 * 86400000;
  const got = await Promise.all(wanted.map(async ({ view, at }) => {
    const subject = view.slot === "account" ? "&subject=" + account() : "";
    try {
      return { label: said(view.label), table: await call<Table>("GET", `${path(plugin.id)}/view/${at}?since=${since}${subject}`), error: "" };
    } catch (error) {
      return { label: said(view.label), table: null, error: why(error) };
    }
  }));
  if (openId() === plugin.id) views.set(got);
}

async function press(plugin: Plugin, action: Action) {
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

function Setting(props: { plugin: Plugin; spec: Spec }) {
  const spec = () => props.spec;
  const value = () => props.plugin.settings?.[spec().key] ?? spec().default;
  const shown = () => (spec().type === "map" ? Object.entries(value() as object).map(([k, v]) => k + "=" + v).join(", ") : Array.isArray(value()) ? (value() as unknown[]).join(", ") : String(value() ?? ""));
  const draft = signal<string | null>(null);
  const commit = async () => {
    const text = draft()?.trim();
    if (text === undefined || text === shown()) return;
    const type = spec().type;
    const parts = text.split(/[,，]+/).map((s) => s.trim()).filter(Boolean);
    const next = type === "int" || type === "num" ? Number(text) : type === "list" ? parts.map((p) => (/^\d+$/.test(p) ? Number(p) : p)) : type === "map" ? Object.fromEntries(parts.map((p) => { const [k, v = ""] = p.split("="); return [k.trim(), v.trim() !== "" && !isNaN(Number(v)) ? Number(v) : v.trim()]; })) : text;
    if (typeof next === "number" && !Number.isFinite(next)) toast({ text: "要填数字", tone: "red" });
    else await set(props.plugin, spec().key, next);
    draft.set(null);
  };
  return (
    <View class="gap-1.5 border-b border-line pb-2.5">
      <View class="flex-row items-center gap-3">
        <Label wrap grow text={said(spec().label) || spec().key} />
        <If when={spec().type === "bool"}><Switch label={said(spec().label)} on={!!value()} onChange={(on) => void set(props.plugin, spec().key, on)} /></If>
        <If when={spec().type === "choice"}><Select class="w-32" label={said(spec().label)} value={String(value())} options={(spec().choices ?? []).map((c) => ({ value: c, text: CHOICE[c] ?? c }))} onChange={(c) => { if (c) void set(props.plugin, spec().key, c); }} /></If>
      </View>
      <If when={spec().type !== "bool" && spec().type !== "choice"}>
        <View class="flex-row items-center gap-2">
          <TextField class="min-w-0 flex-1" label={said(spec().label)} number={spec().type === "int"} placeholder={spec().type === "map" ? "名字=值，逗号隔开" : ""} value={draft() ?? shown()} onChange={draft.set} onSubmit={commit} />
          <Button size="sm" text="保存" disabled={draft() === null || draft() === shown()} onPress={commit} />
        </View>
      </If>
    </View>
  );
}
const CHOICE: Record<string, string> = { audio: "音频", both: "两种都测", drop: "去掉后继续", refuse: "换一个渠道", none: "不出错" };

function Results() {
  return (
    <Each of={views()} key={(one) => one.label}>
      {(one) => (
        <Section title={one().label}>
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
        </Section>
      )}
    </Each>
  );
}
function cell(column: Table["columns"][number], value: unknown) {
  if (value == null || value === "") return "";
  const n = Number(value);
  const text = column.kind === "time" ? T.date(n) + " " + T.clock(n) : column.kind === "money" ? T.money(n) : column.kind === "percent" ? T.percent(n, 1) : said(column.values?.[String(value)]) || String(value);
  return said(column.label) + " " + text;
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
            <Results />
            <If when={one().form !== "builtin"}>
              <Button variant="danger" text="卸载" onPress={() => { const id = one().id; ask.set({ title: "卸载插件", text: "删掉它的文件和设置，记下的数据留着。", action: "卸载", run: async () => { try { await call("DELETE", path(id)); openId.set(""); } catch (error) { fail(error); } await load(); } }); }} />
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
function Item(props: { plugin: Plugin }) {
  const one = () => props.plugin;
  const info = () => groupOf(one().id);
  const configurable = () => !!(one().manifest.setting?.length || one().manifest.action?.length || one().manifest.view?.some((v) => v.slot !== "request") || one().form !== "builtin");
  return (
    <View class="min-h-16 flex-row flex-wrap items-center gap-x-3 gap-y-1.5 border-t border-line px-4 py-2">
      <View class="min-w-56 flex-1 gap-0.5">
        <View class="flex-row flex-wrap items-center gap-1.5">
          <Label strong text={said(one().manifest.name) || one().id} />
          <If when={info().edits}><Pill text="改请求" /></If>
          <If when={info().spends}><Pill text="会花钱" tone="yellow" /></If>
          <If when={one().stopped && one().enabled}><Pill text="已停用" tone="red" /></If>
        </View>
        <Label size="xs" wrap tone="muted" text={said(one().manifest.about)} />
        <Label size="xs" wrap tone={one().stopped && one().enabled ? "red" : "muted"} text={(one().stopped && one().enabled ? one().stopped : info().off ? "关掉后：" + info().off : one().warning)} />
      </View>
      <View class="flex-row items-center gap-3">
        <View class={configurable() ? "" : "opacity-0"}><Button size="sm" text="打开" disabled={!configurable()} onPress={() => open(one())} /></View>
        <Switch label={"启用 " + said(one().manifest.name)} on={one().enabled} onChange={(on) => toggle(one(), on)} />
      </View>
    </View>
  );
}

export function Plugins() {
  effect(() => untracked(() => void load()));
  const items = (group: string) => (listing()?.items ?? []).filter((one) => (GROUPS.some((g) => g.id === one.manifest.group) ? one.manifest.group : "other") === group);
  const resume = async () => { try { await call("POST", "plugins/resume"); toast("已恢复外部插件"); } catch (error) { fail(error); } await load(); };
  return (
    <If when={listing()} else={<If when={problem()} else={<Empty icon="spin" title="正在读取插件" />}><Empty icon="warn" title="读不到插件" text={problem()}><Button text="重试" icon="retry" variant="primary" onPress={load} /></Empty></If>}>
      <View class="w-full max-w-200 gap-3 self-center">
        <If when={listing()!.paused}><Card><Label wrap tone="yellow" text={listing()!.paused} /><Button text="恢复外部插件" onPress={resume} /></Card></If>
        <If when={!listing()!.items.length}><Empty icon="plugins" title="没有插件" text="这个版本没有带内置插件。" /></If>
        <Each of={GROUPS.filter((g) => items(g.id).length)} key={(g) => g.id}>
          {(group) => <Card title={group().title} flush><Each of={items(group().id)} key={(one) => one.id}>{(one) => <Item plugin={one()} />}</Each></Card>}
        </Each>
      </View>
      <Panel />
      <Confirm open={!!ask()} onClose={() => ask.set(null)} title={ask()?.title ?? ""} text={ask()?.text ?? ""} action={ask()?.action ?? ""} onConfirm={() => { const run = ask()?.run; ask.set(null); void run?.(); }} />
    </If>
  );
}
