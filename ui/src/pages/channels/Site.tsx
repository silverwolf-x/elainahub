import { t } from "nsh/i18n";
import { computed, signal, View, windowSize } from "nsh";
import { importSite, type Importing, listSites, lookSite, say, type Site, type SiteGroup, type SiteLogin, type Skipped, stopImport, type Synced, syncSite } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Amount, Bar, Brand, Button, Card, Checkbox, type Column, complain, DataTable, Empty, Field, Label, Mini, Pill, SearchField, Segmented, Tap, TextField, toast } from "../../ui";
import { host } from "./cells";
import { withScheme } from "./paste";
import { busy, load, run } from "./state";

const KIND = { new_api: "New API", sub2api: "Sub2API" };
const narrow = () => windowSize().width < 760;

// ---- 放在页面外面：导入要好几分钟，离开再回来还接得上
const sites = signal<Site[]>([]);
const importing = signal<Importing | null>(null);
const stopping = signal(false);
/** 列出来等着选的分组。login 是再连它时用的：新站点是填的那些，导过的是编号。 */
const found = signal<{ login: SiteLogin; kind: Site["kind"]; url: string; groups: SiteGroup[] } | null>(null);
const picked = signal<ReadonlySet<string>>(new Set<string>());
/** 上次导入里没成的。 */
const skipped = signal<Skipped[]>([]);
/** 站点编号对上次同步的结果。 */
const synced = signal<Record<number, string>>({});
export const choosing = () => !!found() && !importing();

async function reload() {
  const got = await listSites();
  sites.set(got.items);
  importing.set(got.importing);
}
let watching = false;
/** 正在导入时每秒问一次到哪了，完了就重读渠道。 */
async function watch() {
  if (watching) return;
  watching = true;
  try {
    while (importing()) {
      await new Promise((done) => setTimeout(done, 1000));
      await reload();
    }
    stopping.set(false);
    await load();
  } catch (error) {
    complain(error);
  } finally {
    watching = false;
  }
}

/** 原因一样的合成一条。O(条数)。 */
function reasons(list: Skipped[]) {
  const out = new Map<string, string[]>();
  for (const one of list) { const text = say(one.why); const names = out.get(text); if (names) names.push(one.group); else out.set(text, [one.group]); }
  return [...out];
}
const skippedText = (list: Skipped[]) => reasons(list).map(([why, names]) => t("common.pair", { name: why, value: names.join(", ") })).join("\n");
const changed = (got: Synced) => [
  got.disabled.length && t("channels.site_disabled", { names: got.disabled.join(", ") }),
  got.new.length && t("channels.site_new", { n: got.new.length }),
  got.rekeyed.length && t("channels.site_rekeyed", { names: got.rekeyed.join(", ") }),
  got.deleted_here.length && t("channels.site_deleted_here", { names: got.deleted_here.join(", ") }),
  skippedText(got.skipped),
].filter(Boolean).join("\n") || t("channels.site_same");

const list = (key: string, login: SiteLogin) => run(key, async () => {
  const got = await lookSite(login);
  picked.set(new Set<string>());
  query.set("");
  tab.set("all");
  skipped.set([]);
  found.set({ login, kind: got.kind, url: got.base_url, groups: got.groups });
});
const bring = () => run("siteImport", async () => {
  const mine = found()!;
  skipped.set([]);
  importing.set({ done: 0, total: picked().size, failed: 0 });
  void watch();
  try {
    const got = await importSite(mine.login, [...picked()]);
    found.set(null);
    skipped.set(got.skipped);
    const n = Object.keys(got.channels).length;
    toast({ text: t("channels.site_imported", { n }), tone: n ? "green" : "red" });
  } finally {
    // 中途断开了，网关还在导：以它说的为准，选过的分组不再适用。
    await reload();
    if (importing()) found.set(null);
  }
});
const sync = (id: number) => run(`site${id}`, async () => {
  const got = await syncSite(id);
  synced.update((all) => ({ ...all, [id]: changed(got) }));
  await Promise.all([load(), reload()]);
});

/** 登录一个新站点。 */
function SignIn() {
  const url = signal("");
  const by = signal<"password" | "token">("password");
  const user = signal("");
  const secret = signal("");
  const userId = signal("");
  const token = () => by() === "token";
  const ready = () => !!url().trim() && !!secret().trim() && (token() || !!user().trim());
  const look = () => { if (ready()) void list("siteLook", { base_url: withScheme(url()), user: token() ? "" : user().trim(), secret: secret().trim(), user_id: token() ? Number(userId()) || undefined : undefined }); };
  return (
    <Card>
      <View class="flex-row items-center gap-3">
        <Brand name="site" size="lg" />
        <View class="min-w-0 flex-1"><Label strong size="base" text={t("channels.site_tile")} /><Label size="xs" tone="muted" text={t("channels.site_note")} /></View>
      </View>
      <Field label={t("channels.url")}><TextField mono clearable label={t("channels.url")} placeholder="api.example.com" value={url()} onChange={url.set} onSubmit={look} /></Field>
      <Segmented label={t("channels.way")} value={by()} options={[{ value: "password", text: t("channels.site_password") }, { value: "token", text: t("channels.site_token") }]} onChange={(value) => { by.set(value); secret.set(""); }} />
      <If when={token()} else={<Field label={t("channels.site_user")}><TextField label={t("channels.site_user")} value={user()} onChange={user.set} onSubmit={look} /></Field>}>
        <Field label={t("channels.site_user_id")} help={t("channels.site_user_id_help")}><TextField label={t("channels.site_user_id")} value={userId()} onChange={userId.set} onSubmit={look} /></Field>
      </If>
      <Field label={t(token() ? "channels.site_token" : "channels.site_password")}><TextField secret label={t(token() ? "channels.site_token" : "channels.site_password")} value={secret()} onChange={secret.set} onSubmit={look} /></Field>
      <View class="flex-row justify-end"><Button text={t("channels.site_list")} icon="next" variant="primary" busy={busy().siteLook} disabled={!ready()} onPress={look} /></View>
    </Card>
  );
}

function Progress(props: { now: Importing }) {
  const now = () => props.now;
  const halt = async () => { stopping.set(true); try { await stopImport(); } catch (error) { stopping.set(false); complain(error); } };
  return (
    <Card>
      <View class="flex-row items-end gap-2">
        <Label strong size="base" text={t("channels.site_running")} />
        <Label tone="muted" grow text={now().total ? t("channels.site_progress", { done: now().done, total: now().total }) : ""} />
        <If when={now().failed}><Label tone="red" text={t("common.failed_n", { n: now().failed })} /></If>
      </View>
      <View class="flex-row"><Bar label={t("channels.site_running")} tone="blue" value={now().total ? now().done / now().total : 0} /></View>
      <View class="flex-row items-center gap-3">
        <Label size="xs" tone="muted" wrap grow text={t("channels.site_stay")} />
        <Button text={t(stopping() ? "channels.site_stopping" : "channels.site_stop")} disabled={stopping()} onPress={() => void halt()} />
      </View>
    </Card>
  );
}

/** 还没列分组时：登录一个新的，或接着导以前的。 */
export function SiteHome() {
  void reload().then(watch, complain);
  return (
    <View class="gap-3">
      <If when={importing()} else={<SignIn />}>{(now) => <Progress now={now()} />}</If>
      <If when={skipped().length}>
        <Card title={t("channels.site_part")} flush><Each of={reasons(skipped())} key={(one) => one[0]}>{(one) => <View class="gap-0.5 border-t border-line px-4 py-2.5"><Label wrap tone="red" text={one()[0]} /><Label wrap size="xs" tone="muted" text={one()[1].join(", ")} /></View>}</Each></Card>
      </If>
      <If when={sites().length}>
        <Card title={t("channels.site_done")} flush>
          <Each of={sites()} key={(one) => one.id}>{(one) => (
            <View class="gap-1.5 border-t border-line px-4 py-2.5">
              <View class="flex-row flex-wrap items-center gap-2">
                <View class="min-w-40 flex-1 gap-0.5"><Label strong text={host(one().base_url)} tip={one().base_url} /><Label size="xs" tone="muted" text={[KIND[one().kind], one().user, t("channels.site_groups_n", { n: Object.keys(one().groups).length })].filter(Boolean).join(" · ")} /></View>
                <Button size="sm" icon="refresh" text={t("channels.site_sync")} tip={t("channels.site_sync_tip")} busy={busy()[`site${one().id}`]} disabled={!!importing()} onPress={() => sync(one().id)} />
                <Button size="sm" icon="plus" text={t("channels.site_pick")} busy={busy()[`look${one().id}`]} disabled={!!importing()} onPress={() => void list(`look${one().id}`, { id: one().id })} />
              </View>
              <If when={synced()[one().id]}>{(text) => <Label size="xs" tone="muted" wrap text={text()} />}</If>
            </View>
          )}</Each>
        </Card>
      </If>
    </View>
  );
}

// ---- 选分组
type Row = SiteGroup & { id: string };
type Tab = "all" | "free" | "picked";
const query = signal("");
const tab = signal<Tab>("all");
/** 导过的不能再导；New API 说没有模型的导进来也用不了。Sub2API 不给模型列表，导入后才探测。 */
const free = (one: SiteGroup) => one.channel == null && (found()?.kind === "sub2api" || !!one.models.length);
const groups = computed<Row[]>(() => (found()?.groups ?? []).map((one) => ({ ...one, id: one.name })));
const matching = computed(() => { const text = query().trim().toLowerCase(); return groups().filter((one) => !text || one.name.toLowerCase().includes(text) || one.description.toLowerCase().includes(text) || one.models.some((model) => model.toLowerCase().includes(text))); });
const shown = computed(() => matching().filter((one) => tab() === "all" || (tab() === "free" ? free(one) : picked().has(one.name))));
const selectable = computed(() => shown().filter(free));
const flip = (one: SiteGroup) => { if (free(one)) picked.update((all) => { const next = new Set(all); if (!next.delete(one.name)) next.add(one.name); return next; }); };
const fresh = () => groups().filter((one) => picked().has(one.name) && !one.keys).length;

const box = (row: () => Row) => <Checkbox focusable={false} disabled={!free(row())} label={t("common.select_name", { name: row().name })} on={picked().has(row().name)} onChange={() => flip(row())} />;
/** 会用哪把密钥；不能导的写为什么。 */
const Key = (props: { row: Row }) => (
  <If when={props.row.channel == null} else={<Tap label={t("channels.site_open")} onPress={() => go("channels", String(props.row.channel))}><Pill text={t("channels.site_have")} /></Tap>}>
    <If when={free(props.row)} else={<Label size="xs" tone="muted" text={t("channels.site_no_models")} />}>
      <If when={props.row.keys} else={<Mini icon="plus" text={t("channels.site_new_key")} tip={t("channels.site_new_key_tip")} />}><Mini icon="key" text={String(props.row.keys)} tip={t("channels.site_keys_n", { n: props.row.keys })} /></If>
    </If>
  </If>
);
const COLUMNS: Column<Row>[] = [
  { key: "pick", title: "", width: 44, cell: box },
  { key: "name", get title() { return t("channels.site_group"); }, width: 200, name: true, sort: (row) => row.name, cell: (row) => <Label strong tone={free(row()) ? "default" : "muted"} text={row().name} tip={row().name} />, second: (row) => <Label size="xs" tone="muted" text={row().description || row().models.join(", ")} /> },
  { key: "ratio", get title() { return t("channels.site_ratio"); }, width: 100, sort: (row) => row.ratio, amount: { kind: "ratio", value: (row) => row.ratio } },
  { key: "models", get title() { return t("common.model"); }, get note() { return found()?.kind === "sub2api" ? t("channels.site_models_later") : undefined; }, width: 100, sort: (row) => row.models.length, amount: { kind: "count", value: (row) => (found()?.kind === "sub2api" ? null : row.models.length) } },
  { key: "keys", get title() { return t("common.key"); }, width: 120, align: "end", sort: (row) => row.keys, cell: (row) => <Key row={row()} /> },
];
const card = (row: () => Row) => (
  <View class="flex-row items-center gap-3">
    {box(row)}
    <View class="min-w-0 flex-1"><Label strong tone={free(row()) ? "default" : "muted"} text={row().name} /><Label size="xs" tone="muted" text={row().description || row().models.join(", ")} /></View>
    <View class="items-end"><Amount kind="ratio" value={row().ratio} /><View class="h-5 flex-row items-center gap-2"><If when={row().models.length}><Mini icon="models" text={String(row().models.length)} tip={t("common.model")} /></If><Key row={row()} /></View></View>
  </View>
);

/** 选要导的分组，占满整页。只画看得见的行，搜索 O(分组数 + 模型数)。 */
export function SiteGroups() {
  const every = () => selectable().length > 0 && selectable().every((one) => picked().has(one.name));
  const all = (on: boolean) => picked.update((set) => { const next = new Set(set); for (const one of selectable()) if (on) next.add(one.name); else next.delete(one.name); return next; });
  const plan = () => (!picked().size ? narrow() ? "" : t("channels.site_plan_none") : fresh() ? t("channels.site_plan_keys", { n: picked().size, keys: fresh() }) : t("channels.site_plan", { n: picked().size }));
  return (
    <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
      <View class="shrink-0 flex-row flex-wrap items-center gap-2 border-b border-line px-4 py-3">
        <Brand name="site" /><Label strong text={host(found()?.url ?? "")} /><Label size="xs" tone="muted" text={found() ? KIND[found()!.kind] : ""} />
        <View class="flex-1" />
        <SearchField class={narrow() ? "w-full" : "w-60"} placeholder={t("channels.site_search")} value={query()} onChange={query.set} />
        <Segmented label={t("common.status")} value={tab()} onChange={tab.set} options={[{ value: "all", text: `${t("common.all")} ${T.count(matching().length)}` }, { value: "free", text: `${t("channels.site_free")} ${T.count(matching().filter(free).length)}` }, { value: "picked", text: `${t("channels.site_picked")} ${T.count(picked().size)}` }]} />
      </View>
      <DataTable twoLines label={t("channels.site_tile")} rows={shown()} columns={COLUMNS} sort={{ key: "", asc: true }} onRow={flip} card={card} empty={<Empty title={t("common.no_match")} />} />
      <View class="shrink-0 flex-row flex-wrap items-center gap-x-4 gap-y-2 border-t border-line px-4 py-3">
        <If when={narrow() && plan()}><View class="w-full"><Label size="xs" tone="muted" wrap text={plan()} /></View></If>
        <Checkbox label={t("common.select_every")} text={t("common.select_every")} disabled={!selectable().length} on={every()} some={!every() && selectable().some((one) => picked().has(one.name))} onChange={all} />
        <View class="min-w-0 flex-1"><If when={!narrow()}><Label size="xs" tone="muted" wrap text={plan()} /></If></View>
        <Button text={t("common.cancel")} onPress={() => found.set(null)} />
        <Button text={t("channels.site_import")} icon="import" variant="primary" busy={busy().siteImport} disabled={!picked().size} onPress={bring} />
      </View>
    </View>
  );
}
