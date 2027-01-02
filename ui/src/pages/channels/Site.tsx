import { t } from "nsh/i18n";
import { cleanup, computed, effect, type JSX, type Signal, signal, untracked, View, windowSize } from "nsh";
import { importSite, lookSite, say, type Site, type SiteKey, type SiteListing, type SiteSource, why } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Amount, Brand, BrandLead, BrandRest, brandTitle, Button, Card, Checkbox, type Column, complain, DataTable, Empty, Field, isBrand, Label, Mini, modelBrand, modelBrands, Pill, SearchField, Segmented, Tap, TextField, toast } from "../../ui";
import { host, siteKind } from "./cells";
import { importing, Progress, reload, watch } from "./Importing";
import { withScheme } from "./paste";
import { changed, few, filled, needsLogin, pick, signIn, SiteStep, take, tell, TokenFields } from "./SiteLogin";
import { busy, load, place, run, sites } from "./state";

const narrow = () => windowSize().width < 760;

/** 列出来等着选的密钥。from 是导入时再用的：新站点是填的那些，导过的是编号，粘贴来的是那几行。只归列它的那一页。 */
type Listed = SiteListing & { from: SiteSource };
/** 一行一把，重复的只留第一把。交给网关的就是这几行，它回的编号是第几行。O(字数)。 */
function linesOf(text: string) {
  const out = new Map<string, string>();
  for (const line of text.split("\n").map((one) => one.trim())) { const key = line.split(/[,，\t]/)[0].trim(); if (line && !out.has(key)) out.set(key, line); }
  return [...out.values()];
}
/** 会加进哪个已有的渠道，和网关一样认：编号；粘贴来的看地址；登录来的先看账号，没有就升级同地址粘贴来的。用访问令牌登录时不知道账号，只看地址。 */
function target({ from, base_url }: Listed) {
  if ("id" in from) return sites().find((one) => one.id === from.id);
  const here = sites().filter((one) => one.base_url === base_url);
  return "keys" in from ? here[0] : here.find((one) => one.can_sync && (!from.user || one.user === from.user)) ?? here.find((one) => !one.can_sync);
}
const groupCount = (id: number | undefined) => Object.keys(sites().find((one) => one.id === id)?.groups ?? {}).length;
const added = (groups: number, keys: number) => (groups ? t("channels.site_groups_n", { n: groups }) : t("channels.site_keys_n", { n: keys }));
const where = () => { const now = place(); return `${now.at} ${"id" in now ? now.id : ""} ${"preset" in now ? now.preset : ""}`; };
/** 记下现在在哪一页；做完以后问还在不在，走开了就不把人拽走。 */
const staying = () => { const started = where(); return () => where() === started; };
/** 导入勾中的几把。还在发起它的那一页上才跳去站点页。 */
const bring = ({ from, keys, base_url: url }: Listed, chosen: ReadonlySet<number>) => run("siteImport", async () => {
  const old = new Map(sites().map((one) => [one.id, groupCount(one.id)]));
  const still = staying();
  importing.set({ done: 0, total: chosen.size, failed: 0 });
  void watch();
  try {
    const got = await importSite("keys" in from ? { ...from, keys: from.keys.split("\n").filter((_, at) => chosen.has(at)).join("\n") } : { ...from, tokens: [...chosen] });
    await load();
    const site = sites().find((one) => one.id === got.id);
    const was = site && old.get(site.id);
    const fresh = !!site && was === undefined;
    if (site && (got.added || got.linked) && still()) go("channels", String(site.id));
    const said = !site || !(got.added || fresh) ? t("channels.site_imported", { n: got.added }) : !got.added ? t("channels.site_bare", { name: site.name }) : fresh ? t("channels.site_made", { name: site.name, n: groupCount(site.id) }) : t("channels.site_grew", { what: added(groupCount(site.id) - was!, got.added) });
    tell({ id: site?.id ?? 0, name: site?.name ?? host(url), url, logged: !!site?.can_sync }, got.linked ? [t("channels.site_signed", { name: site?.name ?? host(url) }), got.added && said, ...changed({ ...got, added: [] })].filter((one): one is string => !!one) : [said], got, got.added || got.linked ? "green" : "red", (name) => keys.find((one) => one.name === name)?.group ?? "");
  } finally {
    await reload();
  }
});
const Running = () => <If when={importing()}>{(now) => <Card><Progress now={now()} title={t("channels.site_running")} note={t("channels.site_stay")} /></Card>}</If>;

/** 登录一个新站点，或者直接粘贴密钥。 */
function SignIn(props: { listed: Signal<Listed | null> }) {
  const url = signal("");
  const by = signal<"password" | "token" | "keys">("password");
  const user = signal("");
  const secret = signal("");
  const userId = signal("");
  const token = () => by() === "token";
  // 别处点了“添加分组”（没登录的站点靠粘贴），可能已经在这一页。
  effect(() => { const to = filled(); if (to) untracked(() => { url.set(to); by.set("keys"); secret.set(""); filled.set(""); }); });
  const paste = () => by() === "keys";
  /** 填的地址上已经登录着站点：粘贴的密钥照样有余额和倍率。 */
  const signedIn = () => !!url().trim() && sites().some((one) => one.can_sync && host(one.base_url) === host(withScheme(url())));
  const ready = () => !!url().trim() && !!secret().trim() && (by() !== "password" || !!user().trim());
  const look = () => {
    if (!ready()) return;
    const from: SiteSource = paste() ? { base_url: withScheme(url()), keys: linesOf(secret()).join("\n") } : { base_url: withScheme(url()), user: token() ? "" : user().trim(), secret: secret().trim(), user_id: token() ? Number(userId()) || undefined : undefined };
    void run("siteLook", async () => { props.listed.set({ ...await lookSite(from), from }); });
  };
  return (
    <Card>
      <View class="flex-row items-center gap-3">
        <Brand name="site" size="lg" />
        <View class="min-w-0 flex-1"><Label strong size="base" text={t("channels.site_tile")} /><Label size="xs" tone="muted" text={t("channels.site_note")} /></View>
      </View>
      <Field label={t("channels.url")}><TextField mono clearable label={t("channels.url")} placeholder="api.example.com" value={url()} onChange={url.set} onSubmit={look} /></Field>
      <Segmented label={t("channels.way")} value={by()} options={[{ value: "password", text: t("channels.site_password") }, { value: "token", text: t("channels.site_token") }, { value: "keys", text: t("channels.site_paste") }]} onChange={(value) => { by.set(value); secret.set(""); }} />
      <If when={!paste()} else={<><If when={!signedIn()}><Label size="xs" tone="muted" wrap text={t("channels.site_paste_note")} /></If><Field label={t("common.key")} help={t("channels.keys_help")}><TextField mono multiline label={t("common.key")} placeholder="sk-…" value={secret()} onChange={secret.set} /></Field></>}>
        <If when={!token()} else={<TokenFields kind={null} userId={userId()} onUserId={userId.set} secret={secret()} onSecret={secret.set} onSubmit={look} />}>
          <Field label={t("channels.site_user")}><TextField label={t("channels.site_user")} value={user()} onChange={user.set} onSubmit={look} /></Field>
          <Field label={t("channels.site_password")}><TextField secret label={t("channels.site_password")} value={secret()} onChange={secret.set} onSubmit={look} /></Field>
        </If>
      </If>
      <View class="flex-row justify-end"><Button text={t("channels.site_list")} icon="next" variant="primary" busy={busy().siteLook} disabled={!ready()} onPress={look} /></View>
    </Card>
  );
}

/** 还没列密钥时：给导过的站点添加分组，或者登录一个新的。 */
function SiteHome(props: { listed: Signal<Listed | null> }) {
  return (
    <View class="gap-3">
      <If when={sites().length}>
        <Card title={t("channels.site_done")} flush>
          <Each of={sites()} key={(one) => one.id}>{(one) => (
            <View class="gap-1.5 border-t border-line px-4 py-2.5">
              <View class="flex-row flex-wrap items-center gap-2">
                <View class="min-w-40 flex-1 gap-0.5"><Label strong text={one().name} tip={one().base_url} /><Label size="xs" tone="muted" text={[siteKind(one().kind), one().user, t("channels.site_groups_n", { n: Object.keys(one().groups).length }), one().can_sync && t("channels.site_keys_n", { n: one().keys }), needsLogin(one()) && t(one().can_sync ? "channels.mark_expired" : "channels.not_signed")].filter(Boolean).join(" · ")} /></View>
                <SiteStep site={one()} />
                <Button size="sm" icon="plus" text={t("channels.add_group")} disabled={!!importing()} onPress={() => pick(one())} />
              </View>
            </View>
          )}</Each>
        </Card>
      </If>
      <If when={importing()} else={<SignIn listed={props.listed} />}><Running /></If>
    </View>
  );
}

/** 导入站点那一页。列出来的密钥只在这一页里，走开就丢，里面可能有粘贴的明文。 */
export function SiteImport(props: { pane: (home: () => JSX.Element) => JSX.Element }) {
  const listed = signal<Listed | null>(null);
  void reload().then(watch, complain);
  return (
    <If when={listed()} else={props.pane(() => <SiteHome listed={listed} />)}>
      {(now) => (
        <If when={now().reveal === false && now().keys.some(free)} else={<SiteKeys listed={now()} cancel={() => listed.set(null)} />}>
          <NoReveal listed={now()} cancel={() => listed.set(null)} />
        </If>
      )}
    </If>
  );
}

// ---- 选密钥
/** 一行一把。图标和平台先算好，排序和重画都不用再数模型。 */
type Row = SiteKey & { title: string; brands: string[]; from: string; ready?: boolean };
/** 有模型就看模型是哪几家的；没有才看站点写的平台，它说的只是接口种类。 */
function rowOf(one: SiteKey): Row {
  const platform = modelBrand(one.platform);
  const brands = one.models.length ? modelBrands(one.models) : isBrand(platform) ? [platform] : [];
  return { ...one, title: one.name || t("common.key_tail", { tail: one.key_tail }), brands: brands.length ? brands : ["site"], from: brands.map(brandTitle).join(", ") || one.platform };
}
type Tab = "free" | "all" | "picked" | "keyless";
const free = (one: SiteKey) => one.usable && one.channel == null;
const keyText = (row: Row) => (row.name && row.key_tail ? `${row.title} …${row.key_tail}` : row.title);

/** 分组名在第一行，密钥名和末四位在第二行；粘贴来、不知道分组的只有密钥。 */
const Name = (props: { row: Row }) => <View class="min-w-0 max-w-full flex-row items-center gap-2"><BrandLead names={props.row.brands} /><Label strong tone={free(props.row) ? "default" : "muted"} text={props.row.group || props.row.title} tip={props.row.group || props.row.title} /><BrandRest names={props.row.brands} /></View>;
const Second = (props: { row: Row }) => <Label size="xs" tone="muted" text={props.row.group ? keyText(props.row) : props.row.name && props.row.key_tail ? `…${props.row.key_tail}` : ""} />;
/** 导过的点进渠道；不能导的、没问到模型的写为什么。 */
const State = (props: { row: Row }) => (
  <View class="min-w-0 max-w-full flex-row items-center gap-2">
    <If when={props.row.ready}><Pill text={t("channels.site_free")} /></If>
    <If when={props.row.channel != null}><Tap label={t("channels.site_open")} onPress={() => go("channels", String(props.row.channel))}><Pill text={t("channels.site_have")} /></Tap></If>
    <Label size="xs" tone={props.row.usable ? "muted" : "red"} text={say(props.row.why)} tip={say(props.row.why)} />
  </View>
);
// 多出来的宽度主要给名称；平台后面是数字列，表格不分给它，所以一开始就放得下三家。
const COLUMNS: Column<Row>[] = [
  { key: "name", get title() { return t("channels.site_group"); }, width: 240, share: 4, sort: (row) => row.group || row.title, cell: (row) => <Name row={row()} />, second: (row) => <Second row={row()} /> },
  { key: "platform", get title() { return t("channels.site_platform"); }, width: 190, sort: (row) => row.from || null, text: (row) => row.from || "–" },
  { key: "ratio", get title() { return t("channels.site_ratio"); }, width: 90, share: 0, sort: (row) => row.ratio, amount: { kind: "ratio", value: (row) => row.ratio } },
  { key: "models", get title() { return t("common.model"); }, width: 80, share: 0, sort: (row) => row.models.length, amount: { kind: "count", value: (row) => row.models.length || null } },
  { key: "state", get title() { return t("common.status"); }, width: 180, share: 0, cell: (row) => <State row={row()} /> },
];
/** 粘贴到没登录过的站点，不知道倍率。 */
const columnsOf = (kind: Site["kind"]) => (kind ? COLUMNS : COLUMNS.filter((one) => one.key !== "ratio"));
function card(row: () => Row, box?: JSX.Element) {
  return (
    <View class="flex-row items-center gap-3">
      {box}
      <View class="min-w-0 flex-1 gap-0.5">
        <Name row={row()} />
        <Second row={row()} />
        <If when={row().ready || row().channel != null || row().why}><State row={row()} /></If>
      </View>
      <View class="items-end"><If when={row().ratio != null}><Amount kind="ratio" value={row().ratio} /></If><If when={row().models.length}><Mini icon="models" text={String(row().models.length)} tip={t("common.model")} /></If></View>
    </View>
  );
}
type Keyless = SiteListing["keyless"][number] & { id: string };
const KEYLESS: Column<Keyless>[] = [
  { key: "group", get title() { return t("channels.site_group"); }, width: 240, share: 4, sort: (row) => row.group, text: (row) => row.group },
  { key: "platform", get title() { return t("channels.site_platform"); }, width: 190, sort: (row) => row.platform || null, text: (row) => row.platform || "–" },
  { key: "ratio", get title() { return t("channels.site_ratio"); }, width: 90, share: 0, sort: (row) => row.ratio, amount: { kind: "ratio", value: (row) => row.ratio } },
];
const keylessCard = (row: () => Keyless) => (
  <View class="flex-row items-center gap-3">
    <View class="min-w-0 flex-1"><Label text={row().group} tip={row().group} /><Label size="xs" tone="muted" text={row().platform} /></View>
    <If when={row().ratio != null}><Amount kind="ratio" value={row().ratio} /></If>
  </View>
);
const KeylessList = (props: { rows: Keyless[] }) => <DataTable label={t("channels.site_keyless")} rows={props.rows} columns={KEYLESS} sort={{ key: "", asc: true }} card={keylessCard} empty={<Empty title={t("common.no_match")} />} />;
/** 按名字找没有密钥的分组。O(分组数)。 */
const keylessOf = (listed: Listed, query: string) => { const text = query.trim().toLowerCase(); return listed.keyless.filter((one) => !text || one.group.toLowerCase().includes(text)).map((one) => ({ ...one, id: one.group })); };
const Frame = (props: { children?: JSX.Element }) => <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card">{props.children}</View>;
const Head = (props: { listed: Listed; children?: JSX.Element }) => (
  <View class="flex-row flex-wrap items-center gap-2">
    <Brand name="site" /><Label strong text={host(props.listed.base_url)} /><Label size="xs" tone="muted" text={siteKind(props.listed.kind)} />
    <View class="flex-1" />
    {props.children}
  </View>
);

/** 没有能加的密钥时的空表：说清楚不是出错；还有没密钥的分组，就能一下切过去。 */
const NothingLeft = (props: { listed: Listed; show: () => void }) => (
  <Empty title={t(props.listed.keys.length ? "channels.site_all_imported" : "channels.site_no_keys")} text={props.listed.keyless.length ? t("channels.site_make_first", { n: props.listed.keyless.length }) : undefined}>
    <If when={props.listed.keyless.length}><Button text={`${t("channels.site_keyless")} ${T.count(props.listed.keyless.length)}`} onPress={props.show} /></If>
  </Empty>
);

/** 选要导的密钥，占满整页。只画看得见的行，搜索 O(密钥数 + 模型数 + 分组数)。 */
function SiteKeys(props: { listed: Listed; cancel: () => void; reload?: () => void }) {
  const picked = signal<ReadonlySet<number>>(new Set<number>());
  const query = signal("");
  // 站点已经导过，来这里多半是添新的。
  const tab = signal<Tab>(untracked(() => (target(props.listed) ? "free" : "all")));
  const keys = computed(() => props.listed.keys.map(rowOf));
  const needle = () => query().trim().toLowerCase();
  const matching = computed(() => { const text = needle(); return keys().filter((one) => !text || [one.title, one.group, one.from, ...one.models].some((word) => word.toLowerCase().includes(text))); });
  const keyless = computed(() => keylessOf(props.listed, query()));
  const shown = computed(() => matching().filter((one) => tab() === "all" || (tab() === "free" ? free(one) : picked().has(one.id))));
  const selectable = computed(() => shown().filter(free));
  const flip = (one: SiteKey) => { if (free(one)) picked.update((all) => { const next = new Set(all); if (!next.delete(one.id)) next.add(one.id); return next; }); };
  const box = (row: () => Row) => <Checkbox focusable={false} disabled={!free(row())} label={t("common.select_name", { name: row().group || row().title })} on={picked().has(row().id)} onChange={() => flip(row())} />;
  const columns = computed((): Column<Row>[] => [{ key: "pick", title: "", width: 44, share: 0, cell: box }, ...columnsOf(props.listed.kind)]);
  /** 会建出几个分组：同一分组一个；粘贴来、不知道分组的，模型一样的一个。渠道里已经有的不算。 */
  const groups = computed(() => { const have = target(props.listed)?.groups ?? {}; return new Set(keys().filter((one) => picked().has(one.id) && !(one.group && one.group in have)).map((one) => one.group || one.models.join())).size; });
  const every = () => selectable().length > 0 && selectable().every((one) => picked().has(one.id));
  const all = (on: boolean) => picked.update((set) => { const next = new Set(set); for (const one of selectable()) if (on) next.add(one.id); else next.delete(one.id); return next; });
  const plan = () => (picked().size ? (target(props.listed) ? t("channels.site_into", { what: added(groups(), picked().size) }) : t("channels.site_new", { n: groups() })) : narrow() ? "" : t("channels.site_plan_none"));
  const none = () => tab() === "keyless";
  const tabs = () => [
    { value: "free" as const, text: `${t("channels.site_free")} ${T.count(matching().filter(free).length)}` },
    { value: "all" as const, text: `${t("common.all")} ${T.count(matching().length)}` },
    { value: "picked" as const, text: `${t("channels.site_picked")} ${T.count(picked().size)}` },
    ...(props.listed.keyless.length ? [{ value: "keyless" as const, text: `${t("channels.site_keyless")} ${T.count(keyless().length)}` }] : []),
  ];
  return (
    <If when={!importing()} else={<Running />}>
      <Frame>
        <View class="shrink-0 gap-2 border-b border-line px-4 py-3">
          <Head listed={props.listed}>
            <SearchField class={narrow() ? "w-full" : "w-60"} placeholder={t(none() ? "channels.site_search_group" : "channels.site_search")} value={query()} onChange={query.set} />
            <Segmented label={t("common.status")} value={tab()} onChange={tab.set} options={tabs()} />
            <If when={props.reload}><Button size="sm" icon="refresh" text={t("channels.site_reload")} onPress={() => props.reload!()} /></If>
          </Head>
          <If when={none()}><Label size="xs" tone="muted" wrap text={t("channels.site_keyless_note")} /></If>
        </View>
        <If when={!none()} else={<KeylessList rows={keyless()} />}>
          <DataTable twoLines label={t("channels.site_tile")} rows={shown()} columns={columns()} sort={{ key: "", asc: true }} onRow={flip} card={(row) => card(row, box(row))} empty={<If when={!needle() && (!keys().length || (tab() === "free" && !keys().some(free)))} else={<Empty title={t("common.no_match")} />}><NothingLeft listed={props.listed} show={() => tab.set("keyless")} /></If>} />
        </If>
        <View class="shrink-0 flex-row flex-wrap items-center gap-x-4 gap-y-2 border-t border-line px-4 py-3">
          <If when={!none()} else={<><View class="flex-1" /><Button text={t("common.cancel")} onPress={props.cancel} /></>}>
            <If when={narrow() && plan()}><View class="w-full"><Label size="xs" tone="muted" wrap text={plan()} /></View></If>
            <Checkbox label={t("common.select_every")} text={t("common.select_every")} disabled={!selectable().length} on={every()} some={!every() && selectable().some((one) => picked().has(one.id))} onChange={all} />
            <View class="min-w-0 flex-1"><If when={!narrow()}><Label size="xs" tone="muted" wrap text={plan()} /></If></View>
            <Button text={t("common.cancel")} onPress={props.cancel} />
            <Button text={t("channels.site_import")} icon="import" variant="primary" busy={busy().siteImport} disabled={!picked().size} onPress={() => void bring(props.listed, picked())} />
          </If>
        </View>
      </Frame>
    </If>
  );
}

/** 站点不让读完整密钥：在这里粘贴。粘完停一下就对分组，对上的点一次就导入。 */
function PasteKeys(props: { listed: Listed; cancel: () => void; reload: () => void }) {
  const text = signal("");
  const matched = signal<Listed | null>(null);
  const fault = signal("");
  const matching = signal(false);
  const view = signal<"paste" | "keyless">("paste");
  const query = signal("");
  const keyless = computed(() => keylessOf(props.listed, query()));
  let round = 0, later = 0;
  cleanup(() => { round++; clearTimeout(later); });
  const type = (value: string) => {
    text.set(value);
    matched.set(null); fault.set(""); matching.set(false);
    clearTimeout(later);
    const mine = ++round, lines = linesOf(value);
    if (!lines.length) return;
    matching.set(true);
    later = setTimeout(async () => {
      const from = { base_url: props.listed.base_url, keys: lines.join("\n") };
      try { const got = await lookSite(from); if (mine === round) matched.set({ ...got, from }); }
      catch (error) { if (mine === round) fault.set(why(error)); }
      finally { if (mine === round) matching.set(false); }
    }, 600);
  };
  const waiting = computed(() => props.listed.keys.filter(free).map(rowOf));
  /** 名单一直是要粘贴的那些：贴上的原地标成可导入、排到前面，对不上的和导过的放最后。粘贴来的编号是行号，和名单的编号对不上，按分组、名称、末几位认。O(名单 + 行数)。 */
  const list = computed(() => {
    const key = (one: SiteKey) => JSON.stringify([one.group, one.name, one.key_tail]);
    const at = new Map<string, number[]>();
    waiting().forEach((one, i) => { const had = at.get(key(one)); if (had) had.push(i); else at.set(key(one), [i]); });
    const hit = new Set<number>(), ready: Row[] = [], rest: Row[] = [];
    for (const one of matched()?.keys ?? []) {
      const i = free(one) ? at.get(key(one))?.shift() : undefined;
      if (i !== undefined) { hit.add(i); ready.push({ ...waiting()[i], ready: true }); }
      // 名单里没有的行换成负数编号，免得和名单撞上。
      else (free(one) ? ready : rest).push({ ...rowOf(one), id: -1 - one.id, ready: free(one) });
    }
    const left = waiting().filter((_, i) => !hit.has(i));
    return { rows: [...ready, ...left, ...rest], left: left.length };
  });
  const ready = computed(() => new Set((matched()?.keys ?? []).filter(free).map((one) => one.id)));
  /** 不能导的行，原因一样的合成一条，整句写全：对不上时这句话是唯一的线索。O(行数)。 */
  const problems = computed(() => {
    const out = new Map<string, string[]>();
    for (const one of matched()?.keys ?? []) if (!one.usable) { const text = say(one.why), tail = `…${one.key_tail}`; const had = out.get(text); if (had) had.push(tail); else out.set(text, [tail]); }
    return [...out].map(([text, tails]) => ({ text, tails: few(tails) }));
  });
  const status = () => fault() || (matching() ? t("channels.site_matching") : matched() ? t("channels.site_ready_left", { n: ready().size, m: list().left }) : waiting().length ? t("channels.site_waiting", { n: waiting().length }) : "");
  return (
    <If when={!importing()} else={<Running />}>
      <Frame>
        <View class="shrink-0 gap-2 border-b border-line px-4 py-3">
          <Head listed={props.listed}>
            <If when={view() === "keyless"}><SearchField class={narrow() ? "w-full" : "w-60"} placeholder={t("channels.site_search_group")} value={query()} onChange={query.set} /></If>
            <If when={props.listed.keyless.length}><Segmented label={t("common.status")} value={view()} onChange={view.set} options={[{ value: "paste", text: `${t("channels.site_to_paste")} ${T.count(waiting().length)}` }, { value: "keyless", text: `${t("channels.site_keyless")} ${T.count(props.listed.keyless.length)}` }]} /></If>
            <Button size="sm" icon="refresh" text={t("channels.site_reload")} onPress={props.reload} />
          </Head>
          <Label size="xs" tone="muted" wrap text={t(view() === "paste" ? "channels.site_no_reveal" : "channels.site_keyless_note")} />
        </View>
        <If when={view() === "paste"} else={<KeylessList rows={keyless()} />}>
          <View class={`min-h-0 flex-1 ${narrow() ? "" : "flex-row"}`}>
            <View class={`shrink-0 gap-2 p-4 ${narrow() ? "border-b border-line" : "w-80 border-r border-line"}`}>
              <Field label={t("common.key")} help={t("channels.keys_help")}><TextField mono multiline label={t("common.key")} placeholder="sk-…" value={text()} onChange={type} /></Field>
              <Each of={problems()} key={(one) => one.text}>{(one) => <View role="alert" class="gap-0.5"><Label size="xs" tone="red" wrap text={one().text} /><Label size="xs" tone="muted" wrap text={one().tails} /></View>}</Each>
            </View>
            <View class="min-h-0 min-w-0 flex-1">
              <DataTable twoLines label={t("channels.site_waiting_list")} rows={list().rows} columns={columnsOf(props.listed.kind)} sort={{ key: "", asc: true }} card={(row) => card(row)} empty={<NothingLeft listed={props.listed} show={() => view.set("keyless")} />} />
            </View>
          </View>
        </If>
        <View class="shrink-0 flex-row flex-wrap items-center gap-x-4 gap-y-2 border-t border-line px-4 py-3">
          <View class="min-w-0 flex-1"><If when={view() === "paste"}><Label size="xs" tone={fault() ? "red" : "muted"} wrap text={status()} /></If></View>
          <Button text={t("common.cancel")} onPress={props.cancel} />
          <If when={view() === "paste"}><Button text={t("channels.site_import")} icon="import" variant="primary" busy={busy().siteImport} disabled={!ready().size} onPress={() => void bring(matched()!, ready())} /></If>
        </View>
      </Frame>
    </If>
  );
}

/** 第一次登录就知道读不到完整密钥：不给导入预告。点一次存下登录，直接到它的粘贴页。 */
function NoReveal(props: { listed: Listed; cancel: () => void }) {
  const waiting = computed(() => props.listed.keys.filter(free).map(rowOf));
  /** 带上能导的编号，网关读不到明文时照样存下登录；一个编号都不带就不会存。 */
  const save = () => run("siteImport", async () => {
    // from 里有刚填的密码或令牌，不往下带。
    const { from, ...listed } = props.listed;
    if ("keys" in from) return;
    const still = staying();
    importing.set({ done: 0, total: waiting().length, failed: 0 });
    void watch();
    try {
      const got = await importSite({ ...from, tokens: waiting().map((one) => one.id) });
      await load();
      const site = sites().find((one) => one.id === got.id);
      if (!site) throw new Error(got.skipped.map((one) => say(one.why))[0] ?? t("channels.site_read_failed"));
      if (still()) pick(site, true, got.added ? undefined : listed);
      else toast({ text: t("channels.site_bare", { name: site.name }), tone: "green" });
    } finally {
      await reload();
    }
  });
  return (
    <If when={!importing()} else={<Running />}>
      <Frame>
        <View class="shrink-0 gap-2 border-b border-line px-4 py-3">
          <Head listed={props.listed} />
          <Label wrap text={t("channels.site_no_reveal_first")} />
        </View>
        <DataTable twoLines label={t("channels.site_waiting_list")} rows={waiting()} columns={columnsOf(props.listed.kind)} sort={{ key: "", asc: true }} card={(row) => card(row)} />
        <View class="shrink-0 flex-row flex-wrap items-center justify-end gap-2 border-t border-line px-4 py-3">
          <Button text={t("common.cancel")} onPress={props.cancel} />
          <Button text={t("channels.site_save_paste")} icon="next" variant="primary" busy={busy().siteImport} onPress={() => void save()} />
        </View>
      </Frame>
    </If>
  );
}

/** 给一个登录过的站点添加分组，自己一页。读到的东西跟着这一页走。 */
export function SiteAdd(props: { site: Site }) {
  const listed = signal<Listed | null>(null);
  const fault = signal("");
  const handed = take(untracked(() => props.site.id));
  let round = 0;
  cleanup(() => { round++; });
  const back = () => go("channels", String(props.site.id));
  const read = async () => {
    const mine = ++round, from = { id: props.site.id };
    listed.set(null); fault.set("");
    try { const got = await lookSite(from); if (mine === round) listed.set({ ...got, from }); }
    catch (error) {
      // 登录过期是网关读的时候才发现的：先重读站点，页上才知道该给重试还是重新登录。
      await load().catch(complain);
      if (mine === round) fault.set(why(error));
    }
  };
  // 在失败页重新登录成功了，接着读。
  let expired = false;
  effect(() => { const now = needsLogin(props.site); if (expired && !now) untracked(() => void read()); expired = now; });
  void reload().then(watch, complain);
  if (handed?.listed) listed.set({ ...handed.listed, from: { id: untracked(() => props.site.id) } });
  else if (untracked(() => props.site.can_sync)) void read();
  return (
    <If when={props.site.can_sync} else={<Empty icon="channels" title={t("channels.not_signed")}><Button text={t("channels.add_group")} icon="plus" variant="primary" onPress={() => pick(props.site)} /></Empty>}>
      <If when={listed()} else={
        <If when={fault()} else={<Empty icon="spin" title={t("channels.site_reading", { name: props.site.name })} text={t("channels.site_reading_note")}><Button text={t("common.cancel")} onPress={back} /></Empty>}>
          <Empty icon="warn" title={t("channels.site_read_failed")} text={needsLogin(props.site) ? say({ key: props.site.why.balance!, args: {} }) : fault()}><View class="flex-row gap-2"><Button text={t("common.cancel")} onPress={back} /><If when={needsLogin(props.site)} else={<Button text={t("common.retry")} icon="refresh" variant="primary" onPress={() => void read()} />}><Button text={t("channels.site_login")} variant="primary" onPress={() => signIn(props.site)} /></If></View></Empty>
        </If>
      }>
        {(now) => (
          <If when={!!handed || now().reveal === false} else={<SiteKeys listed={now()} cancel={back} reload={() => void read()} />}>
            <PasteKeys listed={now()} cancel={back} reload={() => void read()} />
          </If>
        )}
      </If>
    </If>
  );
}
