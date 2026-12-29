import { t } from "nsh/i18n";
import { cleanup, computed, effect, signal, untracked, View, windowSize } from "nsh";
import { importSite, lookSite, say, type Site, type SiteKey, type SiteSource } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Amount, Brand, BrandLead, BrandRest, brandTitle, Button, Card, Checkbox, type Column, complain, DataTable, Empty, Field, isBrand, Label, Mini, modelBrand, modelBrands, Pill, SearchField, Segmented, Tap, TextField } from "../../ui";
import { host, siteKind } from "./cells";
import { importing, Progress, reload, watch } from "./Importing";
import { withScheme } from "./paste";
import { changed, filled, needsLogin, pasteKeys, SiteStep, tell, TokenFields } from "./SiteLogin";
import { busy, load, place, run, sites } from "./state";

const narrow = () => windowSize().width < 760;

/** 列出来等着选的密钥。from 是导入时再用的：新站点是填的那些，导过的是编号，粘贴来的是那几行。 */
const found = signal<{ from: SiteSource; kind: Site["kind"]; url: string; keys: SiteKey[]; keyless: number } | null>(null);
const picked = signal<ReadonlySet<number>>(new Set<number>());
export const choosing = () => !!found() && !importing();
/** 还在导入站点那一页。走开了就不留列出来的密钥，里面可能有粘贴的明文。 */
const here = () => { const now = place(); return now.at === "new" && now.preset === "site"; };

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
  found.set({ from, kind: got.kind, url: got.base_url, keys: got.keys, keyless: got.keyless });
});
/** 会加进哪个已有的渠道，和网关一样认：编号；粘贴来的看地址；登录来的先看账号，没有就升级同地址粘贴来的。用访问令牌登录时不知道账号，只看地址。 */
const target = computed(() => {
  const now = found();
  if (!now) return undefined;
  const { from, url } = now;
  if ("id" in from) return sites().find((one) => one.id === from.id);
  const here = sites().filter((one) => one.base_url === url);
  return "keys" in from ? here[0] : here.find((one) => one.can_sync && (!from.user || one.user === from.user)) ?? here.find((one) => !one.can_sync);
});
const groupCount = (id: number | undefined) => Object.keys(sites().find((one) => one.id === id)?.groups ?? {}).length;
const added = (groups: number, keys: number) => (groups ? t("channels.site_groups_n", { n: groups }) : t("channels.site_keys_n", { n: keys }));
const bring = () => run("siteImport", async () => {
  const { from, keys, url } = found()!;
  const old = new Map(sites().map((one) => [one.id, groupCount(one.id)]));
  const chosen = picked();
  importing.set({ done: 0, total: chosen.size, failed: 0 });
  void watch();
  try {
    const got = await importSite("keys" in from ? { ...from, keys: from.keys.split("\n").filter((_, at) => chosen.has(at)).join("\n") } : { ...from, tokens: [...chosen] });
    found.set(null);
    await load();
    const site = sites().find((one) => one.id === got.id);
    const was = site && old.get(site.id);
    const fresh = !!site && was === undefined;
    if (site && (got.added || got.linked || fresh) && here()) go("channels", String(site.id));
    const said = !site || !(got.added || fresh) ? t("channels.site_imported", { n: got.added }) : !got.added ? t("channels.site_bare", { name: site.name }) : fresh ? t("channels.site_made", { name: site.name, n: groupCount(site.id) }) : t("channels.site_grew", { what: added(groupCount(site.id) - was!, got.added) });
    tell({ id: site?.id ?? 0, name: site?.name ?? host(url), url, logged: !!site?.can_sync }, got.linked ? [t("channels.site_signed", { name: site?.name ?? host(url) }), got.added && said, ...changed({ ...got, added: [] })].filter((one): one is string => !!one) : [said], got, got.added || got.linked ? "green" : "red", (name) => keys.find((one) => one.name === name)?.group ?? "");
  } finally {
    // 中途断开了，网关还在导：以它说的为准，选过的不再适用。
    try { await reload(); } finally { if (importing() || !here()) found.set(null); }
  }
});
/** 给一个站点添加分组：登录过的直接列出密钥来选，粘贴来的再粘贴一次。 */
export function pick(site: Site) {
  if (!site.can_sync) return pasteKeys(site.base_url);
  filled.set("");
  go("channels", "new", "site");
  void list(`look${site.id}`, { id: site.id });
}
/** 登录一个新站点，或者直接粘贴密钥。 */
function SignIn() {
  const url = signal("");
  const by = signal<"password" | "token" | "keys">("password");
  const user = signal("");
  const secret = signal("");
  const userId = signal("");
  const token = () => by() === "token";
  // 别处点了“粘贴密钥”，可能已经在这一页。
  effect(() => { const to = filled(); if (to) untracked(() => { url.set(to); by.set("keys"); secret.set(""); filled.set(""); }); });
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
      <If when={!paste()} else={<><Label size="xs" tone="muted" wrap text={t("channels.site_paste_note")} /><Field label={t("common.key")} help={t("channels.keys_help")}><TextField mono multiline label={t("common.key")} placeholder="sk-…" value={secret()} onChange={secret.set} /></Field></>}>
        <If when={!token()} else={<TokenFields kind={null} userId={userId()} onUserId={userId.set} secret={secret()} onSecret={secret.set} onSubmit={look} />}>
          <Field label={t("channels.site_user")}><TextField label={t("channels.site_user")} value={user()} onChange={user.set} onSubmit={look} /></Field>
          <Field label={t("channels.site_password")}><TextField secret label={t("channels.site_password")} value={secret()} onChange={secret.set} onSubmit={look} /></Field>
        </If>
      </If>
      <View class="flex-row justify-end"><Button text={t("channels.site_list")} icon="next" variant="primary" busy={busy().siteLook} disabled={!ready()} onPress={look} /></View>
    </Card>
  );
}

/** 还没列密钥时：登录一个新的，或接着导以前的。 */
export function SiteHome() {
  void reload().then(watch, complain);
  return (
    <View class="gap-3">
      <If when={importing()} else={<SignIn />}>{(now) => <Card><Progress now={now()} title={t("channels.site_running")} note={t("channels.site_stay")} /></Card>}</If>
      <If when={sites().length}>
        <Card title={t("channels.site_done")} flush>
          <Each of={sites()} key={(one) => one.id}>{(one) => (
            <View class="gap-1.5 border-t border-line px-4 py-2.5">
              <View class="flex-row flex-wrap items-center gap-2">
                <View class="min-w-40 flex-1 gap-0.5"><Label strong text={one().name} tip={one().base_url} /><Label size="xs" tone="muted" text={[siteKind(one().kind), one().user, t("channels.site_groups_n", { n: Object.keys(one().groups).length }), one().can_sync && t("channels.site_keys_n", { n: one().keys }), needsLogin(one()) && t(one().can_sync ? "channels.mark_expired" : "channels.not_signed")].filter(Boolean).join(" · ")} /></View>
                <SiteStep site={one()} />
                <Button size="sm" icon="plus" text={t(one().can_sync ? "channels.site_pick" : "channels.site_paste")} busy={busy()[`look${one().id}`]} disabled={!!importing()} onPress={() => pick(one())} />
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
/** 会建出几个分组：同一分组一个；粘贴来的没有分组，模型一样的一个。渠道里已经有的不算；粘贴到登录过的站点时，进哪个分组由网关对，也不算。 */
const groups = computed(() => { const have = target()?.groups ?? {}; if (!found()?.kind && target()?.can_sync) return 0; return new Set(keys().filter((one) => picked().has(one.id) && !(one.group && one.group in have)).map((one) => one.group || one.models.join())).size; });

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
