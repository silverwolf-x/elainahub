import { t } from "nsh/i18n";
import { cleanup, computed, signal, untracked, View, windowSize } from "nsh";
import { importSite, getImporting, type Importing, lookSite, say, type Site, type SiteKey, type SiteSource, type Skipped, stopImport, type Synced, syncSite } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Amount, Bar, Brand, BrandLead, BrandRest, brandTitle, Button, Card, Checkbox, type Column, complain, DataTable, Empty, Field, isBrand, Label, Mini, modelBrand, modelBrands, Pill, SearchField, Segmented, Tap, TextField, toast } from "../../ui";
import { host, ratioText, siteKind } from "./cells";
import { withScheme } from "./paste";
import { accountById, busy, load, place, run, sites } from "./state";

const narrow = () => windowSize().width < 760;

// ---- 放在页面外面：导入要好几分钟，离开再回来还接得上
const importing = signal<Importing | null>(null);
const stopping = signal(false);
/** 列出来等着选的密钥。from 是导入时再用的：新站点是填的那些，导过的是编号，粘贴来的是那几行。 */
const found = signal<{ from: SiteSource; kind: Site["kind"]; url: string; keys: SiteKey[]; keyless: number } | null>(null);
const picked = signal<ReadonlySet<number>>(new Set<number>());
/** 上次导入里没成的。 */
const skipped = signal<Skipped[]>([]);
export const choosing = () => !!found() && !importing();
/** 还在导入站点那一页。走开了就不留列出来的密钥，里面可能有粘贴的明文。 */
const here = () => { const now = place(); return now.at === "new" && now.preset === "site"; };

const reload = async () => importing.set(await getImporting());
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
  for (const one of list) { const text = say(one.why); const names = out.get(text); if (names) names.push(one.name); else out.set(text, [one.name]); }
  return [...out];
}
/** 同步的结果。没有任何改动时说已与站点一致，加不了的另起一行。 */
function changed(got: Synced) {
  const account = (one: { id: number; label: string }) => T.accountName(accountById().get(one.id)?.account ?? one);
  const done = [
    got.added.length && t("channels.site_added", { names: T.list(got.added.map((one) => `${one.group} · ${one.name}`)) }),
    got.moved.length && t("channels.site_moved", { list: T.list(got.moved.map((one) => `${account(one)} ${one.from} → ${one.to}`)) }),
    got.restored_groups.length && t("channels.site_groups_on", { names: T.list(got.restored_groups) }),
    got.restored.length && t("channels.site_keys_on", { names: T.list(got.restored.map((one) => `${one.channel} · ${account(one)}`)) }),
    got.removed.length && t("channels.site_removed", { names: T.list(got.removed) }),
    got.ratios.length && t("channels.site_ratios", { list: T.list(got.ratios.map((one) => `${one.group} ${ratioText(one.from)} → ${ratioText(one.to)}`)) }),
    got.groups.length && t("channels.site_groups_off", { names: T.list(got.groups) }),
    got.accounts.length && t("channels.site_keys_off", { names: T.list(got.accounts.map((one) => `${one.channel} · ${account(one)}`)) }),
  ].filter(Boolean);
  return [
    done.length ? done.join("\n") : t("channels.site_same"),
    got.kept.length && t("channels.site_kept", { names: T.list(got.kept) }),
    got.keyless.length && t("channels.site_keyless_named", { names: T.list(got.keyless) }),
    got.skipped.length && t("channels.site_left", { n: got.skipped.length, why: reasons(got.skipped).map((one) => one[0]).join(" ") }),
    got.unimported && t("channels.site_unimported", { n: got.unimported }),
  ].filter(Boolean).join("\n");
}

/** 一行一把，重复的只留第一把。交给网关的就是这几行，它回的编号是第几行。O(字数)。 */
function linesOf(text: string) {
  const out = new Map<string, string>();
  for (const line of text.split("\n").map((one) => one.trim())) { const key = line.split(/[,，\t]/)[0].trim(); if (line && !out.has(key)) out.set(key, line); }
  return [...out.values()];
}
const list = (key: string, from: SiteSource) => run(key, async () => {
  const got = await lookSite(from);
  if (!here()) return;
  picked.set(new Set<number>());
  query.set("");
  tab.set("all");
  skipped.set([]);
  found.set({ from, kind: got.kind, url: got.base_url, keys: got.keys, keyless: got.keyless });
});
/** 会加进哪个已有的渠道，和网关一样认：编号；粘贴来的看地址；登录来的再看账号。用访问令牌登录时不知道账号，只看地址。 */
const target = computed(() => {
  const now = found();
  if (!now) return undefined;
  const { from, url } = now;
  if ("id" in from) return sites().find((one) => one.id === from.id);
  return sites().find((one) => one.base_url === url && ("keys" in from ? !one.can_sync : one.can_sync && (!from.user || one.user === from.user)));
});
const groupCount = (id: number | undefined) => Object.keys(sites().find((one) => one.id === id)?.groups ?? {}).length;
const added = (groups: number, keys: number) => (groups ? t("channels.site_groups_n", { n: groups }) : t("channels.site_keys_n", { n: keys }));
const bring = () => run("siteImport", async () => {
  const { from } = found()!;
  const old = new Map(sites().map((one) => [one.id, groupCount(one.id)]));
  const chosen = picked();
  skipped.set([]);
  importing.set({ done: 0, total: chosen.size, failed: 0 });
  void watch();
  try {
    const got = await importSite("keys" in from ? { ...from, keys: from.keys.split("\n").filter((_, at) => chosen.has(at)).join("\n") } : { ...from, tokens: [...chosen] });
    found.set(null);
    skipped.set(got.skipped);
    await load();
    const site = sites().find((one) => one.id === got.id);
    const was = site && old.get(site.id);
    const said = [
      !site || !got.added ? t("channels.site_imported", { n: got.added }) : was === undefined ? t("channels.site_made", { name: site.name, n: groupCount(site.id) }) : t("channels.site_grew", { what: added(groupCount(site.id) - was, got.added) }),
      got.skipped.length ? t("channels.site_left", { n: got.skipped.length, why: reasons(got.skipped).map((one) => one[0]).join(" ") }) : "",
    ].filter(Boolean).join("\n");
    toast({ text: said, tone: got.added && !got.skipped.length ? "green" : "red" });
    if (site && got.added && here()) go("channels", String(site.id));
  } finally {
    // 中途断开了，网关还在导：以它说的为准，选过的不再适用。
    try { await reload(); } finally { if (importing() || !here()) found.set(null); }
  }
});
export const sync = (id: number) => run(`site${id}`, async () => {
  const got = await syncSite(id);
  await load();
  const site = sites().find((one) => one.id === id);
  // 有没导入的密钥时，直接给打开“选择 API 密钥”的按钮。
  const action = got.unimported && site ? { text: t("channels.site_pick"), onPress: () => pick(site) } : undefined;
  toast({ text: changed(got), tone: got.skipped.length ? "red" : "default", action });
});

/** 从粘贴来的站点点“添加分组”时，先填好的地址。 */
const filled = signal("");
/** 给一个站点添加分组：登录过的直接列出密钥来选，粘贴来的再粘贴一次。 */
export function pick(site: Site) {
  filled.set(site.can_sync ? "" : site.base_url);
  go("channels", "new", "site");
  if (site.can_sync) void list(`look${site.id}`, { id: site.id });
}
/** 登录一个新站点，或者直接粘贴密钥。 */
function SignIn() {
  const start = untracked(filled);
  filled.set("");
  const url = signal(start);
  const by = signal<"password" | "token" | "keys">(start ? "keys" : "password");
  const user = signal("");
  const secret = signal("");
  const userId = signal("");
  const token = () => by() === "token";
  const paste = () => by() === "keys";
  const ready = () => !!url().trim() && !!secret().trim() && (by() !== "password" || !!user().trim());
  const look = () => { if (ready()) void list("siteLook", paste() ? { base_url: withScheme(url()), keys: linesOf(secret()).join("\n") } : { base_url: withScheme(url()), user: token() ? "" : user().trim(), secret: secret().trim(), user_id: token() ? Number(userId()) || undefined : undefined }); };
  return (
    <Card>
      <View class="flex-row items-center gap-3">
        <Brand name="site" size="lg" />
        <View class="min-w-0 flex-1"><Label strong size="base" text={t("channels.site_tile")} /><Label size="xs" tone="muted" text={t("channels.site_note")} /></View>
      </View>
      <Field label={t("channels.url")}><TextField mono clearable label={t("channels.url")} placeholder="api.example.com" value={url()} onChange={url.set} onSubmit={look} /></Field>
      <Segmented label={t("channels.way")} value={by()} options={[{ value: "password", text: t("channels.site_password") }, { value: "token", text: t("channels.site_token") }, { value: "keys", text: t("channels.site_paste") }]} onChange={(value) => { by.set(value); secret.set(""); }} />
      <If when={!paste()} else={<Field label={t("common.key")} help={t("channels.keys_help")}><TextField mono multiline label={t("common.key")} placeholder="sk-…" value={secret()} onChange={secret.set} /></Field>}>
        <If when={token()} else={<Field label={t("channels.site_user")}><TextField label={t("channels.site_user")} value={user()} onChange={user.set} onSubmit={look} /></Field>}>
          <Field label={t("channels.site_user_id")} help={t("channels.site_user_id_help")}><TextField label={t("channels.site_user_id")} value={userId()} onChange={userId.set} onSubmit={look} /></Field>
        </If>
        <Field label={t(token() ? "channels.site_token" : "channels.site_password")}><TextField secret label={t(token() ? "channels.site_token" : "channels.site_password")} value={secret()} onChange={secret.set} onSubmit={look} /></Field>
      </If>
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

/** 还没列密钥时：登录一个新的，或接着导以前的。 */
export function SiteHome() {
  void reload().then(watch, complain);
  return (
    <View class="gap-3">
      <If when={importing()} else={<SignIn />}>{(now) => <Progress now={now()} />}</If>
      <If when={skipped().length}>
        <Card title={t("channels.site_part")} flush><Each of={reasons(skipped())} key={(one) => one[0]}>{(one) => <View class="gap-0.5 border-t border-line px-4 py-2.5"><Label wrap tone="red" text={one()[0]} /><Label wrap size="xs" tone="muted" text={one()[1].join(", ")} /></View>}</Each></Card>
      </If>
      <If when={sites().some((one) => one.can_sync)}>
        <Card title={t("channels.site_done")} flush>
          <Each of={sites().filter((one) => one.can_sync)} key={(one) => one.id}>{(one) => (
            <View class="gap-1.5 border-t border-line px-4 py-2.5">
              <View class="flex-row flex-wrap items-center gap-2">
                <View class="min-w-40 flex-1 gap-0.5"><Label strong text={one().name} tip={one().base_url} /><Label size="xs" tone="muted" text={[siteKind(one().kind), one().user, t("channels.site_groups_n", { n: Object.keys(one().groups).length }), t("channels.site_keys_n", { n: one().keys })].filter(Boolean).join(" · ")} /></View>
                <Button size="sm" icon="refresh" text={t("channels.site_sync")} tip={t("channels.site_sync_tip")} busy={busy()[`site${one().id}`]} disabled={!!importing()} onPress={() => sync(one().id)} />
                <Button size="sm" icon="plus" text={t("channels.site_pick")} busy={busy()[`look${one().id}`]} disabled={!!importing()} onPress={() => void list(`look${one().id}`, { id: one().id })} />
              </View>
            </View>
          )}</Each>
        </Card>
      </If>
    </View>
  );
}

// ---- 选密钥
/** 一行一把。图标和平台先算好，排序和重画都不用再数模型。 */
type Row = SiteKey & { title: string; brands: string[]; from: string };
type Tab = "all" | "free" | "picked";
const query = signal("");
const tab = signal<Tab>("all");
/** 有模型就看模型是哪几家的；没有才看站点写的平台，它说的只是接口种类。 */
function rowOf(one: SiteKey): Row {
  const platform = modelBrand(one.platform);
  const brands = one.models.length ? modelBrands(one.models) : isBrand(platform) ? [platform] : [];
  return { ...one, title: one.name || t("common.key_tail", { tail: one.key_tail }), brands: brands.length ? brands : ["site"], from: brands.map(brandTitle).join(", ") || one.platform };
}
const free = (one: SiteKey) => one.usable && one.channel == null;
const keys = computed(() => (found()?.keys ?? []).map(rowOf));
const matching = computed(() => { const text = query().trim().toLowerCase(); return keys().filter((one) => !text || [one.title, one.group, one.from, ...one.models].some((word) => word.toLowerCase().includes(text))); });
const shown = computed(() => matching().filter((one) => tab() === "all" || (tab() === "free" ? free(one) : picked().has(one.id))));
const selectable = computed(() => shown().filter(free));
const flip = (one: SiteKey) => { if (free(one)) picked.update((all) => { const next = new Set(all); if (!next.delete(one.id)) next.add(one.id); return next; }); };
/** 会建出几个分组：同一分组一个；粘贴来的没有分组，模型一样的一个。渠道里已经有的不算。 */
const groups = computed(() => { const have = target()?.groups ?? {}; return new Set(keys().filter((one) => picked().has(one.id) && !(one.group && one.group in have)).map((one) => one.group || one.models.join())).size; });

const box = (row: () => Row) => <Checkbox focusable={false} disabled={!free(row())} label={t("common.select_name", { name: row().title })} on={picked().has(row().id)} onChange={() => flip(row())} />;
const Name = (props: { row: Row }) => <View class="min-w-0 max-w-full flex-row items-center gap-2"><BrandLead names={props.row.brands} /><Label strong tone={free(props.row) ? "default" : "muted"} text={props.row.title} tip={props.row.title} /><BrandRest names={props.row.brands} /></View>;
const Tail = (props: { row: Row }) => <Label mono size="xs" tone="muted" text={props.row.name && props.row.key_tail ? `…${props.row.key_tail}` : ""} />;
/** 导过的点进渠道；不能导的、没问到模型的写为什么。 */
const State = (props: { row: Row }) => (
  <If when={props.row.channel == null} else={<Tap label={t("channels.site_open")} onPress={() => go("channels", String(props.row.channel))}><Pill text={t("channels.site_have")} /></Tap>}>
    <Label size="xs" tone={props.row.usable ? "muted" : "red"} text={say(props.row.why)} tip={say(props.row.why)} />
  </If>
);
// 多出来的宽度主要给名称；平台后面是数字列，表格不分给它，所以一开始就放得下三家。
const COLUMNS: Column<Row>[] = [
  { key: "pick", title: "", width: 44, share: 0, cell: box },
  { key: "name", get title() { return t("common.name"); }, width: 200, share: 4, sort: (row) => row.title, cell: (row) => <Name row={row()} />, second: (row) => <Tail row={row()} /> },
  { key: "group", get title() { return t("channels.site_group"); }, width: 120, sort: (row) => row.group, text: (row) => row.group },
  { key: "platform", get title() { return t("channels.site_platform"); }, width: 190, sort: (row) => row.from || null, text: (row) => row.from || "–" },
  { key: "ratio", get title() { return t("channels.site_ratio"); }, width: 90, share: 0, sort: (row) => row.ratio, amount: { kind: "ratio", value: (row) => row.ratio } },
  { key: "models", get title() { return t("common.model"); }, width: 80, share: 0, sort: (row) => row.models.length, amount: { kind: "count", value: (row) => row.models.length || null } },
  { key: "state", get title() { return t("common.status"); }, width: 130, share: 0, cell: (row) => <State row={row()} /> },
];
/** 粘贴来的不知道分组和倍率。 */
const columns = computed(() => (found()?.kind ? COLUMNS : COLUMNS.filter((one) => one.key !== "group" && one.key !== "ratio")));
const card = (row: () => Row) => (
  <View class="flex-row items-center gap-3">
    {box(row)}
    <View class="min-w-0 flex-1 gap-0.5">
      <Name row={row()} />
      <View class="flex-row items-center gap-2"><Tail row={row()} /><Label size="xs" tone="muted" text={[row().group, row().from].filter(Boolean).join(" · ")} /></View>
      <If when={row().channel != null || row().why}><View class="flex-row"><State row={row()} /></View></If>
    </View>
    <View class="items-end"><If when={row().ratio != null}><Amount kind="ratio" value={row().ratio} /></If><If when={row().models.length}><Mini icon="models" text={String(row().models.length)} tip={t("common.model")} /></If></View>
  </View>
);

/** 选要导的密钥，占满整页。只画看得见的行，搜索 O(密钥数 + 模型数)。 */
export function SiteKeys() {
  // 开始导入也会换掉这张表，那时留着，没导成还能接着选。
  cleanup(() => { if (!importing()) found.set(null); });
  const every = () => selectable().length > 0 && selectable().every((one) => picked().has(one.id));
  const all = (on: boolean) => picked.update((set) => { const next = new Set(set); for (const one of selectable()) if (on) next.add(one.id); else next.delete(one.id); return next; });
  const plan = () => (picked().size ? (target() ? t("channels.site_into", { what: added(groups(), picked().size) }) : t("channels.site_new", { n: groups() })) : narrow() ? "" : t("channels.site_plan_none"));
  const kind = () => siteKind(found()?.kind ?? null);
  return (
    <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">
      <View class="shrink-0 gap-2 border-b border-line px-4 py-3">
        <View class="flex-row flex-wrap items-center gap-2">
          <Brand name="site" /><Label strong text={host(found()?.url ?? "")} /><Label size="xs" tone="muted" text={kind()} />
          <View class="flex-1" />
          <SearchField class={narrow() ? "w-full" : "w-60"} placeholder={t("channels.site_search")} value={query()} onChange={query.set} />
          <Segmented label={t("common.status")} value={tab()} onChange={tab.set} options={[{ value: "all", text: `${t("common.all")} ${T.count(matching().length)}` }, { value: "free", text: `${t("channels.site_free")} ${T.count(matching().filter(free).length)}` }, { value: "picked", text: `${t("channels.site_picked")} ${T.count(picked().size)}` }]} />
        </View>
        <If when={found()?.keyless}>{(n) => <Label size="xs" tone="muted" wrap text={t("channels.site_keyless", { n: n() })} />}</If>
      </View>
      <DataTable twoLines label={t("channels.site_tile")} rows={shown()} columns={columns()} sort={{ key: "", asc: true }} onRow={flip} card={card} empty={<Empty title={t(keys().length ? "common.no_match" : "channels.site_no_keys")} />} />
      <View class="shrink-0 flex-row flex-wrap items-center gap-x-4 gap-y-2 border-t border-line px-4 py-3">
        <If when={narrow() && plan()}><View class="w-full"><Label size="xs" tone="muted" wrap text={plan()} /></View></If>
        <Checkbox label={t("common.select_every")} text={t("common.select_every")} disabled={!selectable().length} on={every()} some={!every() && selectable().some((one) => picked().has(one.id))} onChange={all} />
        <View class="min-w-0 flex-1"><If when={!narrow()}><Label size="xs" tone="muted" wrap text={plan()} /></If></View>
        <Button text={t("common.cancel")} onPress={() => found.set(null)} />
        <Button text={t("channels.site_import")} icon="import" variant="primary" busy={busy().siteImport} disabled={!picked().size} onPress={bring} />
      </View>
    </View>
  );
}
