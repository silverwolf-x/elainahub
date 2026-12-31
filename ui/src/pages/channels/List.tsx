import { t } from "nsh/i18n";
import { cleanup, computed, context, createMotion, effect, type JSX, keymap, List as Rows, type ListRef, reduceMotion, signal, Text, untracked, View, type ViewRef, windowSize } from "nsh";
import { type Account, type Channel, rediscover, say, type Site } from "../../api";
import { Jump } from "../../shell/Jump";
import { go, toRequests } from "../../shell/routes";
import * as T from "../../text";
import { Brand, BrandLead, BrandRest, Button, Card, Checkbox, createDrop, Dialog, DropLine, Empty, FACES_WIDTH, Field, FloatBar, Grip, Icon, IconButton, type IconName, keepOffset, Label, Mini, type MenuOption, MoreMenu, pageWidth, Pill, PressArea, PROTOCOLS, protocolPill, Protocols, SearchField, Select, share, Shown, StateMark, Switch, Tap, TextField, textWidth, tip, toast } from "../../ui";
import { accountMenu } from "./Account";
import { AliasDialog, ChannelsDrawer } from "./Batch";
import { AccountGuard, brandsOf, channelFaces, facesOf, Fleet, Gauge, groupLook, guardMark, host, Left, lowOf, marksOf, PrintIcon, printOf, pursesOf, ratioRange, ratioText, Recent, sharedBalance, sharedQuota, siteBrand, siteKind, StateMini, Today, usable, Windows, windowsOf } from "./cells";
import { gather, order, place, placeAt, placing, scattered, toSiteTop } from "./order";
import { pick } from "./Site";
import { pasteKeys, SiteStep, sync } from "./SiteLogin";
import { accountById, busy, byId, channels, groupOf, groupsIn, load, nameOf, place as where, prints, recentIn, recentOf, removeChannels, run, save, saveSite, type Seg, segs, sites, tally, today } from "./state";
import { counted } from "./submit";
import { keyOf, test, testable, testAll, testing } from "./test";

// ---- 版面：每种宽度一份列宽，表头和行共用
const SPAN = {
  wide: { accounts: 96, gauge: 60, gap: 14, today: 76, recent: 70, space: 20 },
  mid: { accounts: 60, gauge: 56, gap: 10, today: 60, recent: 70, space: 12 },
  slim: { accounts: 56, gauge: 56, gap: 10, today: 58, recent: 0, space: 12 },
};
/** 窗口多宽用哪份，card 是画卡片。渠道列表看 stacked，它放不下时更早换。 */
const size = computed(() => { const width = windowSize().width; return width < 1180 ? "card" as const : width < 1400 ? "slim" as const : width < 1700 ? "mid" as const : "wide" as const; });
export const cards = () => size() === "card";
/** 站点看不到余额时，余额那一格放登录或同步的按钮，要宽一点。 */
const stuck = (site: Site) => !!site.why.balance && site.why.balance !== "site.not_checked";
const span = computed(() => SPAN[size() as keyof typeof SPAN] ?? SPAN.slim);
const narrow = () => windowSize().width < 760;
const TOOLS = 90;
/** 账号列里有分组时要写“58/62 分组”和倍率。 */
const countWidth = () => (sites().length ? Math.max(span().accounts, 112) : span().accounts);
/** 一段占第几到第几位。 */
const range = (seg: Seg) => (seg.list.length > 1 ? `${seg.from + 1}–${seg.from + seg.list.length}` : seg.list.length ? String(seg.from + 1) : "");
const numberWidth = computed(() => Math.max(20, ...segs().map((seg) => Math.ceil(textWidth(range(seg)) * 0.86) + 2)));
const allWindows = computed(() => windowsOf(channels().flatMap((one) => one.accounts)), { equals: (a, b) => a.join() === b.join() });
/** 额度单格至少放得下窗口名、用量条、百分比。 */
const QUOTA = 104;
/** 表格的宽（页面减去边框 2 和行两头 32）先给名称列、接口和别的列，剩下多少。 */
const spare = computed(() => {
  const { today, recent, space } = span();
  const name = 194;
  const others = [16, 16, numberWidth(), name, FACES_WIDTH, countWidth(), today, recent, TOOLS].filter(Boolean);
  return pageWidth() - 34 - others.reduce((sum, one) => sum + one + space, -space);
});
/** 表格放不下固定列就画卡片。账号的所有周期始终放在同一格里。 */
const stacked = () => cards() || spare() < QUOTA + span().space;
/** 渠道汇总给前两个周期留空间，宽度够时再并列第三个。 */
const labels = computed(() => {
  const { gauge, gap, space } = span();
  return allWindows().slice(0, spare() - space >= 3 * gauge + 2 * gap ? 3 : 2);
});
const quotaCell = computed(() => share(Math.max(QUOTA, labels().length * (span().gauge + span().gap) - span().gap), 0));

/** 在站点自己的页里：只有它的分组，不用缩进，列表的筛选也管不到。 */
const Inside = context(false);

// ---- 筛选
type Tab = "all" | "fix" | "low" | "off";
const TABS: { id: Tab; icon: IconName }[] = [{ id: "all", icon: "channels" }, { id: "fix", icon: "warn" }, { id: "low", icon: "quota" }, { id: "off", icon: "cancel" }];
const tab = signal<Tab>("all");
const query = signal("");
const face = signal<string | null>(null);
const FACES = PROTOCOLS.map((value) => ({ value, text: protocolPill(value).text }));
/** 每个渠道算不算要处理、快用完，站点按它的全部分组算。键是渠道或站点的编号。O(账号数)。 */
const facts = computed(() => {
  const judge = (on: boolean, list: Channel[]) => ({ all: true, fix: on && list.some((one) => one.enabled && marksOf(one).some((mark) => mark.bad)), low: on && list.some((one) => one.enabled && lowOf(one)), off: !on });
  return new Map([...channels().filter((one) => !groupOf().has(one.id)).map((one) => [one.id, judge(one.enabled, [one])] as const), ...sites().map((one) => [one.id, judge(one.enabled, groupsIn(one.id))] as const)]);
});
/** 列表里的一段。id 是渠道或站点的编号，row 是它那一行。hits 是站点里搜到的分组，scope 是搜索后还算数的。alone 是被拆出来、只剩一个分组的段，直接画成这个分组。 */
interface Part extends Seg { id: number; row: string; hits: Channel[]; scope: Channel[]; alone: boolean }
/** 展开的渠道和站点。 */
const open = signal<ReadonlySet<number>>(new Set());
/** 搜到分组的站点自己展开，这里是又被收起的。换了搜索词就重来。 */
const shut = signal<ReadonlySet<number>>(new Set());
const isOpen = (one: Part) => (one.hits.length ? !shut().has(one.id) : open().has(one.id));
/** 搜一个渠道或分组时看哪些字：名字、模型、别名、账号。 */
const words = (one: Channel) => [nameOf(one), ...one.discovery.models, ...Object.keys(one.aliases), ...one.accounts.map(T.accountName)];
const shown = computed(() => {
  const word = query().trim().toLowerCase();
  const has = (texts: string[]) => texts.some((text) => text.toLowerCase().includes(word));
  return segs().flatMap((seg): Part[] => {
    const { site, list, main } = seg;
    const id = site?.id ?? list[0].id;
    if (!facts().get(id)![tab()] || (face() && !facesOf(list).some((one) => one === face()))) return [];
    const hits = site && word ? list.filter((one) => has(words(one))) : [];
    if (word && !hits.length && !has(site ? [site.name, site.base_url, site.user] : [list[0].base_url, ...words(list[0])])) return [];
    const alone = !!site && list.length === 1 && groupsIn(site.id).length > 1;
    return [{ ...seg, id, row: !site || alone ? `c${list[0].id}` : main ? `s${id}` : `s${id}/${list[0].id}`, hits, scope: hits.length ? hits : list, alone }];
  });
});
const parts = computed(() => new Map(shown().map((one) => [one.row, one])));
/** 筛选以后还算数的渠道和分组。 */
const visible = computed(() => shown().flatMap((one) => one.scope));
const filtered = () => tab() !== "all" || !!query() || !!face();
/** 只看失败分组的站点。一个失败的都没有了就照常全列。 */
const failing = signal<ReadonlySet<number>>(new Set());
const badIn = (one: Part) => (one.site!.enabled ? one.scope.filter((group) => groupLook(group).tone === "red") : []);
const onlyBad = (one: Part) => !!one.site && failing().has(one.id) && badIn(one).length > 0;
/** 筛选时看不到全部先后，不能挪。 */
const frozen = computed(() => filtered() || shown().some(onlyBad));
const search = (text: string) => { query.set(text); shut.set(new Set()); };
const clear = () => { tab.set("all"); search(""); face.set(null); };

// ---- 按内容算的列宽。computed 一建就算，要放在 shown 后面
/** 名称列：最长的名称或第二行（带小标记），加前面的箭头和品牌方块。 */
const nameWidth = computed(() => Math.min(344, Math.max(184, ...shown().map((one) => {
  if (one.site) return 74 + Math.max(textWidth(one.alone ? nameOf(one.list[0]) : one.site.name) + 20, textWidth(one.alone ? one.site.name : under(one)), ...(isOpen(one) ? one.list.map((group) => textWidth(nameOf(group)) + 36) : []));
  const channel = one.list[0];
  return (channel.preset ? 50 : 74) + Math.max(textWidth(channel.name) + 20, textWidth(host(channel.base_url) || t("channels.official_url")) + marksOf(channel).reduce((sum, mark) => sum + 26 + textWidth(mark.text), 0));
}))));
/** 名称列多分一份，放不下时也只有它缩。 */
const nameCell = () => share(nameWidth(), 1, 1);

// ---- 行：渠道是 c3，展开的账号是 a5；站点是 s7，拆开的另一段是 s7/3，展开的分组是 g3，没有分组的站点下面是 ms7。拍平在一张列表里
const toggle = <K,>(set: ReadonlySet<K>, one: K) => { const next = new Set(set); if (!next.delete(one)) next.add(one); return next; };
const rows = computed(() => shown().flatMap((one) => {
  if (one.alone || !isOpen(one)) return [one.row];
  if (!one.site) return [one.row, ...(one.list[0].accounts.length > 1 ? one.list[0].accounts.map((account) => `a${account.id}`) : [])];
  return [one.row, ...(one.list.length ? (onlyBad(one) ? badIn(one) : one.scope).map((group) => `g${group.id}`) : [`m${one.row}`])];
}), { equals: (a, b) => a.length === b.length && a.every((one, i) => one === b[i]) });
/** 每次进列表都清空，去了别的页再返回时留着。 */
const picked = signal<ReadonlySet<number>>(new Set());
const chosen = () => channels().filter((one) => picked().has(one.id));
const positions = computed(() => new Map(order().map((id, i) => [id, i])));

/** 拖的这一行在选中里，就整批走；站点那一行带着它这一段。 */
const carried = (row: string) => {
  const ids = row[0] === "s" ? parts().get(row)?.list.map((one) => one.id) ?? [] : [Number(row.slice(1))];
  const batch = ids.length > 0 && picked().size > ids.length && ids.every((id) => picked().has(id));
  return { ids: batch ? order().filter((id) => picked().has(id)) : ids, whole: row[0] === "s" && !batch };
};
/** 落在这一行的前面或后面，是总顺序里第几个前面。展开的站点那一行，后面就是它第一个分组前面。 */
const slotOf = (row: string, after: boolean) => {
  if (row[0] === "c" || row[0] === "g") return positions().get(Number(row.slice(1)))! + (after ? 1 : 0);
  const part = parts().get(row)!;
  return part.from + (after && !isOpen(part) ? part.list.length : 0);
};
const drop = createDrop((from, to, after) => { const load = carried(String(from)); if (load.ids.length) place(load, placeAt(load.ids, slotOf(String(to), after))); });
let spring: { row: string; timer: ReturnType<typeof setTimeout> } | undefined;
const settle = () => { clearTimeout(spring?.timer); spring = undefined; };
/** 拖着分组在收起的站点中间停半秒，就展开它。 */
function hover(row: string, at: { value: unknown; y: number; height: number }) {
  drop.over(row, at);
  const part = parts().get(row);
  const near = part?.site && !part.alone && part.list.length > 1 && !isOpen(part) && String(at.value)[0] !== "s" && Math.abs(at.y - at.height / 2) < at.height * 0.35;
  if (!near) settle();
  else if (spring?.row !== row) { settle(); spring = { row, timer: setTimeout(() => { spring = undefined; open.update((set) => new Set(set).add(part.id)); }, 500) }; }
}
const landing = (row: () => string) => ({
  onDragOver: (e: { value: unknown; y: number; height: number }) => hover(row(), e),
  onDragLeave: () => { settle(); drop.leave(row()); },
  onDrop: (e: { value: unknown; y: number; height: number }) => { settle(); drop.drop(row(), e); },
});
/** 键盘在哪一行。held 是在拖动柄上。 */
const cursor = signal<string | null>(null);
const held = signal(false);
/** 挪完以后键盘跟着走：同一个分组可能从站点里的一行变成单独一行，也可能反过来。 */
function follow(row: string, { ids }: { ids: number[] }) {
  // 单个分组并进了站点那一段：展开到看得见它。先放键盘位置，新画出来的这一行才会接住焦点。
  const merged = row[0] === "s" ? undefined : shown().find((one) => one.site && !one.alone && one.list.some((channel) => channel.id === ids[0]));
  if (merged) {
    cursor.set(`g${ids[0]}`);
    if (!isOpen(merged)) open.update((set) => new Set(set).add(merged.id));
    return;
  }
  const next = rows().includes(row) ? row : rows().find((one) => one === `g${ids[0]}` || one === `c${ids[0]}`) ?? shown().find((one) => one.list.some((channel) => channel.id === ids[0]))?.row;
  if (next) cursor.set(next);
}
/** 往上或往下一步。整段走，或者旁边是收起的站点时，跨过旁边一整段。inside 是在站点自己的页里，行不会换样子。 */
function step(row: string, way: -1 | 1, inside: boolean) {
  const load = carried(row);
  if ((!inside && frozen()) || !load.ids.length) return;
  const at = way < 0 ? positions().get(load.ids[0])! - 1 : positions().get(load.ids.at(-1)!)! + 1;
  if (at < 0 || at >= order().length) return;
  const beside = shown().find((one) => at >= one.from && at < one.from + one.list.length);
  const jump = beside && beside.site?.id !== groupOf().get(load.ids[0])?.site.id && (load.whole || !isOpen(beside));
  const slot = jump ? beside.from + (way < 0 ? 0 : beside.list.length) : at + (way < 0 ? 0 : 1);
  place(load, placeAt(load.ids, slot));
  if (inside) cursor.set(row); else follow(row, load);
}

export const flip = (channel: Channel, on: boolean) => void save([{ channel: channel.id, name: "enabled", value: on }], t(on ? "channels.enabled_name" : "channels.disabled_name", { name: nameOf(channel) }));
export const flipSite = (site: Site, on: boolean) => void saveSite(site, "enabled", on, t(on ? "channels.enabled_name" : "channels.site_off", { name: site.name }));
/** 登录的渠道接口固定，没有可检测的。 */
export const redetectable = (channel: Channel) => channel.accounts.some((one) => one.enabled && one.kind === "api_key");
export const redetect = (channel: Channel) => run(`detect${channel.id}`, async () => { await rediscover(channel.id); await load(); toast(t("channels.detected", { name: nameOf(channel) })); });
/** 只启用这一个分组，站点里别的都禁用。 */
const only = (channel: Channel, site: Site) => { const edits = groupsIn(site.id).filter((one) => one.enabled !== (one.id === channel.id)).map((one) => ({ channel: one.id, name: "enabled", value: one.id === channel.id })); if (edits.length) void save(edits, t("channels.only_done", { name: nameOf(channel) })); };
/** 渠道的更多菜单，站点的分组换成自己的几项。gone 是删成以后做的事。 */
export const channelMenu = (channel: Channel, gone?: (id: number) => void): (MenuOption | null)[] => {
  const site = groupOf().get(channel.id)?.site;
  const load = { ids: [channel.id], whole: false };
  return [
    { text: t("channels.see_requests"), icon: "requests", onSelect: () => toRequests({ channel: String(channel.id) }) },
    { text: t("channels.rediscover"), icon: "models", disabled: !redetectable(channel), onSelect: () => void redetect(channel) },
    null,
    ...(site ? [{ text: t("channels.site_top"), icon: "up" as const, onSelect: () => toSiteTop(channel.id, site) }] : []),
    { text: t(site ? "channels.all_top" : "channels.to_top"), icon: "up", onSelect: () => place(load, 1) },
    ...(site ? [] : [{ text: t("channels.to_bottom"), icon: "down" as const, onSelect: () => place(load, order().length) }]),
    { text: t("channels.to_place"), icon: "priority", onSelect: () => placing.set(load) },
    ...(site ? [{ text: t("channels.only_on"), icon: "ok" as const, onSelect: () => only(channel, site) }] : []),
    null,
    { text: t(site ? "channels.remove_group" : "common.delete"), icon: "trash", danger: true, onSelect: () => removeChannels([channel], [], gone && (() => gone(channel.id))) },
  ];
};
/** 整个站点的几项，改设置去它的页。part 是点的那一段，在它自己的页里不给，就是全部分组。gone 是删成以后做的事。 */
export const siteMenu = (site: Site, part?: Seg, gone?: (id: number) => void): (MenuOption | null)[] => {
  const load = { ids: (part?.list ?? groupsIn(site.id)).map((one) => one.id), whole: true };
  const some: MenuOption[] = [
    ...(part && site.can_sync ? [{ text: t("channels.site_sync"), icon: "refresh" as const, onSelect: () => void sync(site) }] : []),
    ...(load.ids.length ? [{ text: t("channels.to_top"), icon: "up" as const, onSelect: () => place(load, 1) }, { text: t("channels.to_place"), icon: "priority" as const, onSelect: () => placing.set(load) }] : []),
    ...(scattered(site) ? [{ text: t("channels.gather"), icon: "channels" as const, onSelect: () => gather(site, part?.from) }] : []),
  ];
  return [...some, ...(some.length ? [null] : []), { text: t("channels.delete_channel"), icon: "trash", danger: true, onSelect: () => removeChannels(groupsIn(site.id), [site], gone && (() => gone(site.id))) }];
};
export const siteTestable = (site: Site) => groupsIn(site.id).some((one) => one.enabled && testable(one));
export const testSite = (site: Site) => run(`test${site.id}`, () => testAll(groupsIn(site.id).filter((one) => one.enabled).map((channel) => ({ channel }))));

const usageOf = (id: number) => today().channel.get(String(id));
/** 标记不压缩，放不下的折到裁切区，整行悬停仍可查看。 */
function Notes(props: { channel: Channel }) {
  const url = () => host(props.channel.base_url) || t("channels.official_url");
  const marks = computed(() => marksOf(props.channel));
  const hint = () => [...marks().map((mark) => mark.tip), url()].join("\n");
  return (
    <View class="h-4 min-w-0 flex-row flex-wrap items-start gap-x-2 gap-y-4 overflow-hidden" tooltip={tip(hint())}>
      <Each of={marks()} key={(one) => one.key}>{(one, at) => (
        <If when={one().icon} else={<Pill text={one().text} tone="yellow" tip={one().tip} />}>
          {(icon) => <Mini icon={icon()} tone={one().tone} text={at() && size() !== "wide" ? "" : one().text} tip={one().tip} />}
        </If>
      )}</Each>
      <View class="min-w-16 flex-1 flex-row"><Label size="xs" tone="muted" text={url()} tip={url()} /></View>
    </View>
  );
}
function Tools(props: { channel: Channel }) {
  return (
    <View class="flex-row items-center justify-end gap-1" style={{ width: TOOLS }}>
      <IconButton icon="test" busy={testing(keyOf(props.channel.id))} disabled={!testable(props.channel)} label={t("channels.test_tip")} onPress={() => void test(props.channel)} />
      <MoreMenu label={t("channels.more")} items={channelMenu(props.channel)} />
      <Switch label={t("common.enable_name", { name: nameOf(props.channel) })} on={props.channel.enabled} onChange={(on) => flip(props.channel, on)} />
    </View>
  );
}
function Accounts(props: { channel: Channel }) {
  const total = () => props.channel.accounts.length;
  const good = () => usable(props.channel.accounts).length;
  return (
    <View accessibilityLabel={t("channels.accounts_of", { usable: good(), total: total() })} class="gap-1.5">
      <View class="h-5 flex-row items-center"><Text class="text-sm tabular-nums"><Text class={`font-semibold ${good() ? "text-foreground" : "text-destructive"}`}>{good()}</Text><Text class="text-muted-foreground">/{total()}</Text></Text></View>
      <Fleet accounts={props.channel.accounts} />
    </View>
  );
}
/** 展开的箭头，占品牌图标前面固定的一格，没有可展开的也占着，名字才对得齐。点它是就地展开，点这一行别处是进去。 */
const Arrow = (props: { on: boolean; groups?: boolean; onPress: () => void }) => {
  const label = () => t(props.groups ? (props.on ? "channels.fold_groups" : "channels.unfold_groups") : props.on ? "channels.fold_accounts" : "channels.unfold_accounts");
  return <PressArea focusable={false} accessibilityLabel={label()} tooltip={tip(label())} onPress={() => props.onPress()} class="-mx-1.5 h-8 w-7 items-center justify-center rounded-sm hover:bg-muted active:opacity-50"><Icon name={props.on ? "down" : "next"} size="xs" tone="muted" /></PressArea>;
};
/** 展开的行前面一条竖线，和上面的箭头对齐，看得出归谁。 */
const Rail = () => <View class="h-11 w-4 items-center"><View class="w-px flex-1 bg-border" /></View>;
const CardRail = () => <View class="absolute inset-y-0 left-17 w-px bg-border" />;

const ROW = "group flex-row items-center border-b border-line px-4";
/** 选中的底色压过悬停。 */
const paint = (on: boolean, base = "bg-card") => (on ? "bg-brand-soft" : `${base} hover:bg-accent active:bg-muted`);
const FOCUS = "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";
const DIM = "opacity-50";

/** 刚从它的页返回、或者刚导入的一行。亮一下就收，说明刚才看的是哪个。 */
const lit = signal<string | null>(null);
let unlight: ReturnType<typeof setTimeout> | undefined;
function light(row: string) {
  clearTimeout(unlight);
  lit.set(row);
  unlight = setTimeout(() => lit.set(null), 1400);
}
function Glow() {
  const fade = createMotion({ enter: { duration: 1400, keyframes: { opacity: [1, 1, 0] } } });
  return <View style={reduceMotion() ? undefined : fade.style} class="pointer-events-none absolute inset-0 border-l-2 border-brand bg-brand/10" />;
}
/** 键盘要去的那一行，画出来就接住。 */
const wanted = signal<string | null>(null);

/** 能挪的一行：键盘焦点、拖动柄、插入线。里面怎么画由 children 定。open 是展开没有，不能展开的不给。 */
function Movable(props: { row: string; name: string; label: string; open?: boolean; onPress: () => void; children: (grip: () => JSX.Element) => JSX.Element }) {
  const mark = drop.mark(() => props.row);
  const front = Shown();
  const inside = Inside();
  let view: ViewRef | undefined;
  let handle: ViewRef | undefined;
  // 挪了位置，这一行换到别的格子里画，键盘要跟着行走。
  effect(() => { const row = props.row; if (untracked(cursor) !== row) return; const grip = untracked(held); queueMicrotask(() => (grip ? handle : view)?.focus()); });
  effect(() => { if (front() && wanted() === props.row) queueMicrotask(() => { wanted.set(null); view?.focus(); }); });
  const many = () => carried(props.row).ids.length;
  const grip = () => (
    <If when={inside || !frozen()} else={<View class="w-4" />}>
      <Grip ref={(ref) => (handle = ref)} value={props.row} label={t("channels.drag", { name: props.name })} onStep={(way) => { held.set(true); step(props.row, way, inside); }}
        preview={many() > 1 ? (props.row[0] === "s" && !picked().size ? t("channels.groups_of", { name: props.name, n: many() }) : t("common.selected", { n: many() })) : props.name} />
    </If>
  );
  const body = props.children(grip);
  return (
    <View ref={(ref: ViewRef) => (view = ref)} focusable accessibilityLabel={props.label} accessibilityState={{ expanded: props.open }} onFocusIn={() => cursor.set(props.row)} onFocusOut={() => { if (cursor() === props.row) cursor.set(null); }} onPress={() => props.onPress()} {...landing(() => props.row)}>
      {body}
      <If when={lit() === props.row}><Glow /></If>
      <DropLine at={mark()} />
    </View>
  );
}
function Quota(props: { account?: Account; accounts?: Account[]; balance: JSX.Element; card?: boolean }) {
  const accounts = () => props.accounts ?? [];
  /** 账号行，或只有一个能估额度的账号的渠道，用同一种写法。 */
  const single = () => props.account ?? (accounts().length === 1 && accounts()[0].windows.some((w) => w.quota_source != null) ? accounts()[0] : undefined);
  const available = computed(() => windowsOf(accounts()));
  const visible = () => available().slice(0, props.card ? 3 : labels().length);
  return <View class="min-w-0 gap-0.5">
    <If when={single()} else={
      <If when={visible().length}>
        <View class="flex-row items-end" style={{ gap: span().gap }}>
          <Each of={visible()} key={(label) => label}>{(label) => <View class="min-w-0 flex-1"><Gauge accounts={accounts()} label={label()} named /></View>}</Each>
        </View>
      </If>
    }>{(account) => <Windows account={account()} compact={!props.card} />}</If>
    <View class={`gap-0.5 ${props.card ? "items-end" : "items-start"}`}>{props.balance}</View>
  </View>;
}
/** 宽屏的一行，每种行共用这一套列。 */
function Cells(props: { class: string; lead: JSX.Element; n: string; dim?: boolean; name: JSX.Element; api: JSX.Element; count: JSX.Element; accounts?: Account[]; account?: Account; balance: JSX.Element; today: JSX.Element; recent: JSX.Element; tools: JSX.Element }) {
  return (
    <View class={`${ROW} ${props.class}`} style={{ gap: span().space }}>
      {props.lead}
      <Text class="text-right text-xs tabular-nums text-muted-foreground" style={{ width: numberWidth() }}>{props.n}</Text>
      <View class={`flex-row items-center gap-2 ${props.account ? "self-stretch" : ""} ${props.dim ? DIM : ""}`} style={nameCell()}>{props.name}</View>
      <View style={share(FACES_WIDTH, 0)}>{props.api}</View>
      <View style={share(countWidth(), 0)}>{props.count}</View>
      <View style={quotaCell()}>
        <Quota account={props.account} accounts={props.accounts} balance={props.balance} />
      </View>
      <View style={share(span().today, 0)}>{props.today}</View>
      <If when={span().recent}><View class="items-end" style={share(span().recent, 0)}>{props.recent}</View></If>
      {props.tools}
    </View>
  );
}
const pickBox = (channel: () => Channel) => <Checkbox label={t("common.select_name", { name: nameOf(channel()) })} on={picked().has(channel().id)} onChange={() => picked.update((set) => toggle(set, channel().id))} />;
const spentOn = (id: number, account?: number) => { const usage = () => (account ? today().account.get(String(account)) : usageOf(id)); return <Today usd={usage()?.cost_usd} n={usage()?.requests} query={account ? { account: String(account) } : { channel: String(id) }} />; };
/** 分组的状态和倍率，写在账号列。站点关了它也不会用。 */
function GuardMark(props: { accounts: Account[] }) {
  return <If when={guardMark(props.accounts)}>{(mark) => <Pill text={mark().text} tone="yellow" tip={mark().tip} />}</If>;
}

function GroupState(props: { channel: Channel }) {
  const look = () => groupLook(props.channel, props.channel.enabled && groupOf().get(props.channel.id)?.site.enabled !== false);
  const ratio = () => ratioText(groupOf().get(props.channel.id)?.ratio ?? null);
  return <View class="min-w-0 gap-0.5"><StateMark shrink text={look().text} icon={look().icon} tone={look().tone} tip={look().note || undefined} /><Label size="xs" tone="muted" text={t("channels.ratio_of", { ratio: ratio() })} /></View>;
}

/** 卡片里的接口和今天的费用。一行放不下时接口单独一行，费用换到下面靠右。 */
const Front = (props: { list: Channel[]; today: JSX.Element; inset?: string }) => <View class={`flex-row flex-wrap items-center gap-x-4 gap-y-1 ${props.inset ?? "pl-13"}`}><Protocols list={channelFaces(props.list)} /><View class="min-w-16 grow items-end">{props.today}</View></View>;

/** 不是站点的渠道，或者从站点里拆出来的一个分组。 */
function ChannelRow(props: { id: number }) {
  let last = byId().get(props.id)!;
  // 别的渠道变了，这里取到的还是同一个对象，下面就都不重算。
  const one = computed(() => (last = byId().get(props.id) ?? last));
  const at = () => (positions().get(props.id) ?? 0) + 1;
  const group = computed(() => groupOf().get(props.id), { equals: (a, b) => a?.site === b?.site && a?.name === b?.name });
  const name = () => nameOf(one());
  const off = () => !one().enabled || group()?.site.enabled === false;
  const balance = () => group() ? <Left accounts={sharedQuota(group()!.site.id)} shared /> : <Left accounts={one().accounts} hasWindows={windowsOf(one().accounts).length > 0} />;
  const brands = computed(() => brandsOf(one()));
  const title = () => <View class="h-5 min-w-0 flex-row items-center gap-1.5"><Label strong text={name()} tip={name()} /><BrandRest names={brands()} /><PrintIcon print={printOf(one())} bad={false} run={keyOf(props.id)} /></View>;
  const note = () => <If when={group()} else={<Notes channel={one()} />}>{(group) => <View class="h-4 min-w-0 flex-row items-center gap-1.5"><GuardMark accounts={one().accounts} /><Label size="xs" tone="muted" text={group().site.name} /></View>}</If>;
  const count = () => (
    <If when={group()} else={<If when={one().accounts.length}><View style={sites().length ? { maxWidth: 96 } : {}}><Accounts channel={one()} /></View></If>}>
      {() => <GroupState channel={one()} />}
    </If>
  );
  const many = () => !group() && one().accounts.length > 1;
  const isOpen = () => open().has(props.id);
  const arrow = () => <If when={many()} else={<View class="w-4" />}><Arrow on={isOpen()} onPress={() => { const part = parts().get(`c${props.id}`); if (part) fold(part); }} /></If>;
  return (
    <Movable row={`c${props.id}`} name={name()} label={`${at()} ${name()}`} open={many() ? isOpen() : undefined} onPress={() => go("channels", String(props.id))}>
      {(grip) => (
        <If when={stacked()} else={
          <Cells class={`min-h-13 py-1 ${FOCUS} ${paint(picked().has(props.id))}`} lead={<>{pickBox(one)}{grip()}</>} n={String(at())} dim={off()}
            name={<>{arrow()}<BrandLead names={brands()} /><View class="min-w-0 flex-1 gap-0.5">{title()}{note()}</View></>}
            api={<Protocols list={channelFaces([one()])} />}
            count={count()} accounts={one().accounts} balance={balance()} today={spentOn(props.id)}
            recent={<Recent list={recentOf(one())} query={{ channel: String(props.id) }} />} tools={<Tools channel={one()} />} />
        }>
          <View class={`gap-2 border-b border-line py-3 pl-3 pr-3 ${FOCUS} ${paint(picked().has(props.id))}`}>
            <View class="flex-row items-center gap-2">
              {pickBox(one)}{grip()}{arrow()}<BrandLead names={brands()} />
              <View class={`min-w-0 flex-1 gap-0.5 ${off() ? DIM : ""}`}>{title()}{note()}</View>
              <Tools channel={one()} />
            </View>
            <Front list={[one()]} today={spentOn(props.id)} />
            <View class="flex-row items-end gap-4 pl-13">
              <View class="w-16 shrink-0">{count()}</View>
              <View class="min-w-0 flex-1"><Quota card accounts={one().accounts} balance={balance()} /></View>
            </View>
          </View>
        </If>
      )}
    </Movable>
  );
}

/** 用户能看到这个站点的余额：登录查的，或者粘贴来的密钥自己能查。 */
export const priced = (site: Site) => { const list = sharedBalance(site.id) ?? []; return pursesOf(list).length > 0 || list.some((one) => one.balance?.unlimited && !one.balance.error); };
/** 看不到余额是为什么。没登录的说清缺什么，登录失效、查失败的写站点的原话。 */
export const missing = (site: Site): { text: string; tone: "yellow" | "red" } | undefined => {
  const why = site.why.balance;
  if (!stuck(site) || !why) return;
  return why === "site.no_login" ? { text: t(priced(site) ? "channels.no_login_ratio" : "channels.no_login_note"), tone: "yellow" } : { text: say(site.balance?.error ?? { key: why }), tone: "red" };
};
/** 站点名下面的一行：正在检测的写进度，拆开的写这里有几个分组，其余写哪种站点、几时同步的。 */
const under = (part: Part) => {
  const site = part.site!, total = groupsIn(site.id).length, address = host(site.base_url);
  const left = part.list.filter((one) => one.check && one.check.state !== "failed").length;
  if (left) return t("channels.checking_n", { done: part.list.length - left, total: part.list.length });
  return part.list.length < total ? t("channels.part_of", { total, n: part.list.length }) : [site.name === address ? siteKind(site.kind) : address, site.synced_at_ms && t("channels.synced_ago", { ago: T.ago(site.synced_at_ms) })].filter(Boolean).join(" · ");
};
/** 刚展开的那一行，列表据此露出它下面的几行。 */
const grown = signal<string | null>(null);
/** 展开或收起。收起时不再只看失败的。 */
function fold(part: Part, on = !isOpen(part)) {
  if (on !== isOpen(part)) (part.hits.length ? shut : open).update((set) => toggle(set, part.id));
  if (on) grown.set(part.row);
  if (!on) failing.update((set) => { const next = new Set(set); next.delete(part.id); return next; });
}
/** 只看这个站点失败的几个分组，再点看全部。 */
function seeBad(part: Part) {
  failing.update((set) => toggle(set, part.id));
  fold(part, true);
}
/** 到列表里只看要处理的。 */
export function showTroubled() {
  clear();
  tab.set("fix");
}
/** 能用几个分组；下面是倍率范围，和点了只看失败的几个失败。 */
function Groups(props: { part: Part }) {
  const list = () => props.part.list;
  const good = () => list().filter((one) => one.enabled && usable(one.accounts).length).length;
  const bad = () => badIn(props.part).length;
  return (
    <View class="gap-0.5">
      <View class="h-5 flex-row items-center"><Text accessibilityLabel={t("channels.groups_usable", { usable: good(), total: list().length })} class="truncate min-w-0 shrink text-sm tabular-nums"><Text class={`font-semibold ${good() || !list().length ? "text-foreground" : "text-destructive"}`}>{good()}</Text><Text class="text-muted-foreground">/{list().length} {t("channels.groups_unit")}</Text></Text></View>
      <View class="h-4 flex-row items-center gap-1">
        <If when={!onlyBad(props.part)}>
          <If when={props.part.main && props.part.site!.why.ratio === "site.no_ratio"} else={<Label size="xs" tone="muted" text={t("channels.ratio_of", { ratio: ratioRange(list().filter((one) => one.enabled).map((one) => groupOf().get(one.id)?.ratio ?? null)) })} />}>
            <Label size="xs" tone="muted" text={t("channels.no_ratio")} tip={say({ key: "site.no_ratio" })} /><Tap label={t("channels.add_group")} onPress={() => pick(props.part.site!)}><Label size="xs" tone="brand" text={t("channels.add_group")} /></Tap>
          </If>
        </If>
        <If when={bad()}>{(n) => <Tap label={t(onlyBad(props.part) ? "channels.all_groups" : "channels.see_bad")} onPress={() => seeBad(props.part)}><Label size="xs" tone="red" text={onlyBad(props.part) ? t("channels.only_bad", { n: n() }) : `· ${t("channels.groups_bad", { n: n() })}`} /></Tap>}</If>
      </View>
    </View>
  );
}
/** 站点的一段分组收成一行。 */
function SiteRow(props: { row: string }) {
  let last = parts().get(props.row)!;
  const part = computed(() => (last = parts().get(props.row) ?? last));
  const site = () => part().site!;
  const ids = () => part().scope.map((one) => one.id);
  const every = () => ids().length > 0 && ids().every((id) => picked().has(id));
  const pickAll = () => { const on = !every(); picked.update((set) => { const next = new Set(set); for (const id of ids()) if (on) next.add(id); else next.delete(id); return next; }); };
  const box = () => <Checkbox disabled={!ids().length} label={t("common.select_name", { name: site().name })} on={every()} some={!every() && ids().some((id) => picked().has(id))} onChange={pickAll} />;
  const lead = () => <><Arrow groups on={isOpen(part())} onPress={() => fold(part())} /><Brand name={siteBrand(site().kind)} /></>;
  const note = () => (part().main ? missing(site()) : undefined); // 只写在站点最大的那段
  const wrapNote = () => part().main && site().why.balance === "site.no_login";
  const title = () => (
    <>
      <View class="h-5 min-w-0 flex-row items-center"><Label strong text={site().name} tip={site().name} /></View>
      <View class={`${wrapNote() ? "min-h-4" : "h-4"} min-w-0 flex-row items-center gap-1.5`}>
        <GuardMark accounts={part().list.flatMap((one) => one.accounts)} />
        <Label wrap={wrapNote()} size="xs" tone={note()?.tone ?? "muted"} text={note()?.text ?? under(part())} tip={note()?.text ?? under(part())} />
      </View>
    </>
  );
  const balance = () => (
    <>
      <If when={priced(site()) || !site().why.balance}><Left accounts={sharedQuota(site().id)} shared hasWindows={part().list.some((one) => one.accounts.some((account) => account.windows.length))} /></If>
      <If when={part().main}>
        <If when={stuck(site())}><SiteStep site={site()} /></If>
        <If when={site().why.balance === "site.not_checked"}><Label size="xs" tone="muted" text={t("channels.checking_balance")} tip={say({ key: "site.not_checked" })} /></If>
      </If>
    </>
  );
  const used = computed(() => part().list.reduce((sum, one) => { const usage = usageOf(one.id); return { usd: usage?.cost_usd == null ? sum.usd : (sum.usd ?? 0) + usage.cost_usd, n: sum.n + (usage?.requests ?? 0) }; }, { usd: null as number | null, n: 0 }));
  const tools = () => (
    <View class="flex-row items-center justify-end gap-1" style={{ width: TOOLS }}>
      <If when={part().main}><IconButton icon="test" busy={busy()[`test${site().id}`]} disabled={!siteTestable(site())} label={t("channels.test_many_tip")} onPress={() => void testSite(site())} /></If>
      <MoreMenu label={t("channels.more")} items={siteMenu(site(), part())} />
      <If when={part().main} else={<View class="w-7.5" />}><Switch label={t("common.enable_name", { name: site().name })} on={site().enabled} onChange={(on) => flipSite(site(), on)} /></If>
    </View>
  );
  return (
    <Movable row={props.row} name={site().name} label={`${range(part())} ${site().name}`} open={isOpen(part())} onPress={() => go("channels", String(site().id))}>
      {(grip) => (
        <If when={stacked()} else={
          <Cells class={`min-h-13 py-1 ${FOCUS} ${paint(every())}`} lead={<>{box()}{grip()}</>} n={range(part())} dim={!site().enabled}
            name={<>{lead()}<View class="min-w-0 flex-1 gap-0.5">{title()}</View></>} api={<Protocols list={channelFaces(part().list)} />} count={<Groups part={part()} />} accounts={part().list.flatMap((one) => one.accounts)}
            balance={balance()} today={<Today usd={used().usd} n={used().n} />} recent={<Recent list={recentIn(new Set(part().list.map((one) => one.id)))} />} tools={tools()} />
        }>
          <View class={`gap-2 border-b border-line py-3 pl-3 pr-3 ${FOCUS} ${paint(every())}`}>
            <View class="flex-row items-center gap-2">{box()}{grip()}{lead()}<View class={`min-w-0 flex-1 gap-0.5 ${site().enabled ? "" : DIM}`}>{title()}</View>{tools()}</View>
            <Front list={part().list} today={<Today usd={used().usd} n={used().n} />} />
            <View class="flex-row items-end justify-between gap-4 pl-13"><Groups part={part()} /><View class="min-w-0 flex-1"><Quota card accounts={part().list.flatMap((one) => one.accounts)} balance={balance()} /></View></View>
          </View>
        </If>
      )}
    </Movable>
  );
}
/** 站点展开后的一个分组，列和渠道对齐。一个站点常有几十个，不画最近的成败条，太密；进去看。 */
function GroupRow(props: { id: number }) {
  let last = byId().get(props.id)!;
  const one = computed(() => (last = byId().get(props.id) ?? last));
  const at = () => String((positions().get(props.id) ?? 0) + 1);
  const name = () => nameOf(one());
  const off = () => !one().enabled || groupOf().get(props.id)?.site.enabled === false;
  const inside = Inside();
  const back = inside ? "bg-card" : "bg-background";
  const balance = () => <Left accounts={sharedQuota(groupOf().get(props.id)?.site.id)} shared />;
  const title = () => <><BrandLead names={brandsOf(one())} /><Label text={name()} tip={name()} /><PrintIcon print={printOf(one())} run={keyOf(props.id)} /><GuardMark accounts={one().accounts} /></>;
  return (
    <Movable row={`g${props.id}`} name={name()} label={`${at()} ${name()}`} onPress={() => go("channels", String(props.id))}>
      {(grip) => (
        <If when={stacked()} else={
          <Cells class={`min-h-11 py-1 ${FOCUS} ${paint(picked().has(props.id), back)}`} lead={<>{pickBox(one)}{grip()}</>} n={at()} dim={off()} name={inside ? title() : <><Rail /><View class="min-w-0 flex-1 flex-row items-center gap-2 pl-4">{title()}</View></>}
            api={<Protocols list={channelFaces([one()])} />} count={<GroupState channel={one()} />} accounts={one().accounts} balance={balance()} today={spentOn(props.id)}
            recent={null} tools={<Tools channel={one()} />} />
        }>
          <View class={`gap-1 border-b border-line py-2 pl-3 pr-3 ${FOCUS} ${paint(picked().has(props.id), back)}`}>
            <If when={!inside}><CardRail /></If>
            <View class="flex-row items-center gap-2">{pickBox(one)}{grip()}<View class={`min-w-0 flex-1 flex-row items-center gap-2 ${inside ? "" : "pl-6"} ${off() ? DIM : ""}`}>{title()}</View><Tools channel={one()} /></View>
            <Front list={[one()]} today={spentOn(props.id)} inset={inside ? "pl-12" : "pl-18"} />
            <View class={`flex-row items-end gap-4 ${inside ? "pl-12" : "pl-18"}`}><GroupState channel={one()} /><View class="min-w-0 flex-1"><Quota card accounts={one().accounts} balance={balance()} /></View></View>
          </View>
        </If>
      )}
    </Movable>
  );
}
/** 展开了，但是还没有分组的站点。 */
function EmptyRow(props: { row: string }) {
  let last = parts().get(props.row)!;
  const part = computed(() => (last = parts().get(props.row) ?? last));
  return <View class="h-11 flex-row items-center gap-2 border-b border-line bg-background pl-19 pr-4"><Label tone="muted" text={t("channels.no_groups")} /><Button variant="ghost" size="sm" icon="plus" text={t("channels.add_group")} onPress={() => pick(part().site!)} /><If when={part().site!.can_sync}><Button variant="ghost" size="sm" icon="key" text={t("channels.site_paste")} onPress={() => pasteKeys(part().site!.base_url)} /></If></View>;
}
/** 展开后的一个账号，列和渠道对齐。改设置去详情。 */
function AccountRow(props: { id: number }) {
  let last = accountById().get(props.id)!;
  const found = computed(() => (last = accountById().get(props.id) ?? last), { equals: (a, b) => a.account === b.account && a.channel.id === b.channel.id });
  const one = () => found().account;
  const act = () => (
    <View class="flex-row items-center justify-end gap-1" style={{ width: TOOLS }}>
      <If when={one().kind !== "client_login"}><IconButton icon="test" busy={testing(keyOf(found().channel.id, props.id))} label={t("channels.test_tip")} onPress={() => void test(found().channel, one())} /></If>
      <MoreMenu label={t("channels.more")} items={accountMenu(found().channel, one())} />
      <Switch label={t("common.enable_name", { name: T.accountName(one()) })} on={one().enabled} onChange={(on) => void save([{ channel: found().channel.id, account: props.id, name: "enabled", value: on }], t(on ? "channels.enabled_name" : "channels.disabled_name", { name: T.accountName(one()) }))} />
    </View>
  );
  const accountName = () => T.accountName(one());
  const displayName = () => accountName() === one().email ? accountName().replace(/[@.]/g, "$&\u200b") : accountName();
  const see = () => t("common.see_of", { name: accountName() });
  const rail = () => windowSize().width >= 360;
  const balance = () => <Left accounts={[one()]} hasWindows={one().windows.length > 0} />;
  const name = () => (
    <View class={`min-w-0 flex-1 flex-row items-center gap-1.5 ${one().enabled ? "" : DIM}`}>
      <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-x-1.5 gap-y-0.5">
        <Jump label={see()} query={{ account: String(props.id) }} class="max-w-full"><Label wrap text={displayName()} tip={see()} /></Jump>
        <If when={!stacked() && one().plan}><Pill text={one().plan} /></If>
      </View>
      <PrintIcon print={prints().get(props.id)} run={keyOf(found().channel.id, props.id)} /><AccountGuard account={one()} />
    </View>
  );
  return (
    <If when={stacked()} else={
      <Cells class="min-h-11 bg-background py-1.5" lead={<><View class="w-4" /><View class="w-4" /></>} n="" name={<><View class="w-4 shrink-0 items-center self-stretch"><View class="w-px flex-1 bg-border" /></View>{name()}</>}
        api={<StateMini account={one()} />} count={<View class="items-start"><Mini icon="priority" text={String(one().priority)} tip={t("channels.priority_help")} /></View>} account={one()}
        balance={balance()} today={spentOn(found().channel.id, props.id)} recent={<Recent list={one().recent} query={{ account: String(props.id) }} />} tools={act()} />
    }>
      <View class={`relative border-b border-line bg-background py-2 pr-3 ${rail() ? "pl-22" : "pl-3"}`}>
        <If when={rail()}><CardRail /></If>
        <View class="min-h-7 flex-row items-center gap-2">{name()}<StateMini account={one()} />{act()}</View>
        <Quota card account={one()} balance={balance()} />
      </View>
    </If>
  );
}
/** 一行是哪种就画哪种。格子会换给别的行用，种类变了才重画。 */
function Row(props: { row: string }) {
  const kind = computed(() => props.row[0]);
  const id = () => Number(props.row.slice(1));
  return <>{kind() === "s" ? <SiteRow row={props.row} /> : kind() === "g" ? <GroupRow id={id()} /> : kind() === "m" ? <EmptyRow row={props.row.slice(1)} /> : kind() === "a" ? <AccountRow id={id()} /> : <ChannelRow id={id()} />}</>;
}

/** ids 是全选选哪些。 */
function Head(props: { ids: number[] }) {
  const inside = Inside();
  const every = () => props.ids.length > 0 && props.ids.every((id) => picked().has(id));
  const pickAll = () => picked.set(every() ? new Set() : new Set(props.ids));
  const word = (text: string) => <Text class="text-xs text-muted-foreground">{text}</Text>;
  return (
    <View class="h-9 shrink-0 flex-row items-center border-b border-border bg-head px-4" style={{ gap: stacked() ? 12 : span().space }}>
      <Checkbox label={t("common.select_every")} on={every()} some={!every() && picked().size > 0} onChange={pickAll} />
      <If when={!stacked()} else={word(t("common.select_every"))}>
        <View class="w-4" /><Text class="text-right text-xs text-muted-foreground" style={{ width: numberWidth() }}>#</Text>
        <View class={inside ? "pl-6.5" : "pl-12.5"} style={nameCell()}>{word(t(inside ? "channels.site_group" : "common.channel"))}</View>
        <View style={share(FACES_WIDTH, 0)}>{word(t("common.api"))}</View>
        <View style={share(countWidth(), 0)}>{word(t(inside ? "common.status" : sites().length ? "channels.groups_or_accounts" : "channels.accounts"))}</View>
        <View style={quotaCell()} tooltip={tip(t("channels.list_quota_note"))}>{word(t("common.quota"))}</View>
        <View class="items-end" style={share(span().today, 0)}>{word(t("common.today"))}</View>
        <If when={span().recent}><View class="items-end" style={share(span().recent, 0)}><If when={!inside}>{word(t("channels.recent_short"))}</If></View></If>
        <View style={{ width: TOOLS }} />
      </If>
    </View>
  );
}

/** 四个能点的数字，和今天一共多少。 */
function Tabs() {
  const count = (id: Tab) => [...facts().values()].filter((one) => one[id]).length;
  const sum = (pick: "requests" | "cost_usd") => [...today().channel.values()].reduce((all, one) => all + (one[pick] ?? 0), 0);
  const total = (icon: IconName, text: string, value: string, sign = "") => (
    <View class="items-end gap-1 px-2 py-2"><View class="flex-row items-center gap-1.5"><Icon name={icon} size="sm" tone="muted" /><Text class="text-xs text-muted-foreground">{text}</Text></View>
      <Text class="text-2xl font-semibold tabular-nums text-foreground"><Text class="text-base font-normal text-muted-foreground">{sign}</Text>{value}</Text></View>
  );
  return (
    <View class="shrink-0 flex-row items-center gap-1">
      <Each of={TABS} key={(one) => one.id}>
        {(one) => (
          <PressArea role="tab" selected={tab() === one().id} accessibilityLabel={`${t(`channels.tab_${one().id}`)} ${count(one().id)}`} onPress={() => tab.set(one().id)}
            class={`gap-1 rounded-lg border py-2 focus-visible:outline-2 focus-visible:outline-ring ${narrow() ? "grow px-2.5" : "min-w-23 px-3"} ${tab() === one().id ? "border-border bg-card" : "border-transparent hover:bg-accent active:bg-muted"}`}>
            <View class="flex-row items-center gap-1.5"><If when={!narrow() || (one().id === "fix" && count("fix"))}><Icon name={one().icon} size="sm" tone={one().id === "fix" && count("fix") ? "yellow" : "muted"} /></If><Text class="text-xs text-muted-foreground">{t(`channels.tab_${one().id}`)}</Text></View>
            <Text class="text-2xl font-semibold tabular-nums text-foreground">{String(count(one().id))}</Text>
          </PressArea>
        )}
      </Each>
      <If when={!narrow()}><View class="flex-1" />{total("requests", t("channels.requests_today"), T.count(sum("requests")))}{total("cost", t("channels.cost_today"), T.cash(sum("cost_usd")), "$")}</If>
    </View>
  );
}
const Filters = () => (
  <View class="shrink-0 flex-row flex-wrap items-center gap-2">
    <SearchField class={narrow() ? "w-full" : "w-72"} value={query()} placeholder={t("channels.search")} onChange={search} />
    <Select class={narrow() ? "w-full" : "w-44"} filter clearable label={t("common.api")} value={face()} options={FACES} onChange={face.set} />
    <If when={filtered()}><Label size="xs" tone="muted" text={t("channels.showing", { shown: new Set(shown().map((one) => one.id)).size, total: facts().size })} /></If>
    <If when={!narrow()}><View class="min-w-0 flex-1 items-end"><Label size="xs" tone="muted" text={t(frozen() ? "channels.order_frozen" : "channels.order_hint")} /></View></If>
  </View>
);

// ---- 批量
/** 菜单打开的，列表和详情都用。 */
export function PlaceDialog() {
  const text = signal("");
  const load = () => placing()?.ids ?? [];
  const max = () => order().length - load().length + 1;
  const n = () => { const value = /^\d{1,6}$/.test(text().trim()) ? Number(text().trim()) : 0; return value >= 1 && value <= max() ? value : null; };
  const close = () => { placing.set(null); text.set(""); };
  const apply = () => { const now = placing(), to = n(); if (!now || to === null) return; place(now, to); close(); };
  const full = (id: number) => { const group = groupOf().get(id); return group ? `${group.name} · ${group.site.name}` : byId().get(id)!.name; };
  /** 放在谁后面、谁前面。 */
  const between = () => {
    const at = n();
    if (at === null) return "";
    const moving = new Set(load());
    const left = order().filter((id) => !moving.has(id));
    return T.list([at > 1 ? t("channels.place_after", { name: full(left[at - 2]) }) : "", at <= left.length ? t("channels.place_before", { name: full(left[at - 1]) }) : ""].filter(Boolean));
  };
  return (
    <Dialog open={!!placing()} onClose={close} title={t("channels.move")} note={load().length === 1 ? full(load()[0]) : tally(load())} footer={<><Button text={t("common.cancel")} onPress={close} /><Button text={t("channels.move")} variant="primary" disabled={n() === null} onPress={apply} /></>}>
      <Field label={t("channels.place_of", { total: max() })}><TextField number label={t("channels.to_place")} value={text()} onChange={text.set} onSubmit={apply} /></Field>
      <Label size="xs" wrap tone={text().trim() && n() === null ? "red" : "muted"} text={text().trim() && n() === null ? t("channels.place_bad", { n: max() }) : between()} />
    </Dialog>
  );
}
/** 勾选以后的操作条。gone 是删掉了整个站点以后做的事。 */
export function Batch(props: { gone?: (id: number) => void }) {
  /** 打开时勾着的。 */
  const ids = signal<number[]>([]);
  const open = signal<"settings" | "alias" | null>(null);
  const show = (what: "settings" | "alias") => { ids.set([...picked()]); open.set(what); };
  /** 分组全选中的站点整个删掉，不留空的。 */
  const removeAll = () => {
    const whole = sites().filter((one) => { const list = groupsIn(one.id); return list.length > 0 && list.every((group) => picked().has(group.id)); });
    const gone = props.gone;
    removeChannels(chosen(), whole, gone && whole.length ? () => whole.forEach((one) => gone(one.id)) : undefined);
  };
  const all = (value: boolean) => { const edits = chosen().map((one) => ({ channel: one.id, name: "enabled", value })); void save(edits, t("channels.batch_saved", { what: counted(edits) })); };
  return (
    <>
      <FloatBar n={picked().size} onClear={() => picked.set(new Set())}>
        <Button variant="ghost" icon="priority" text={t("channels.to_place")} onPress={() => placing.set({ ids: chosen().map((one) => one.id), whole: false })} />
        <Button variant="ghost" icon="power" text={t("common.enable")} onPress={() => all(true)} />
        <Button variant="ghost" icon="pause" text={t("common.disable")} onPress={() => all(false)} />
        <Button variant="ghost" icon="test" text={t("common.test")} tip={t("channels.test_many_tip")} busy={busy().test_many} onPress={() => void run("test_many", () => testAll(chosen().map((channel) => ({ channel }))))} />
        <Button variant="ghost" icon="settings" text={t("nav.settings")} onPress={() => show("settings")} />
        <Button variant="ghost" icon="plus" text={t("channels.add_alias")} onPress={() => show("alias")} />
        <Button variant="ghost" icon="trash" text={t("common.delete")} onPress={removeAll} />
      </FloatBar>
      <ChannelsDrawer ids={ids()} open={open() === "settings"} onClose={() => open.set(null)} />
      <AliasDialog ids={ids()} open={open() === "alias"} onClose={() => open.set(null)} />
    </>
  );
}

/** 列表的键盘：焦点在里面时 alt 加方向键挪动，挪出画面就跟着滚；右键展开，左键收起，在分组上按左键回到它的站点。ids 是筛选后还看得见的，筛掉了、删掉了的不再算选中。站点自己的页也用。 */
function createKeys(rows: () => string[], ids: () => number[], inside = false) {
  const front = Shown();
  let list: ListRef | undefined;
  const within = signal(false);
  const seen = signal({ first: 0, last: 0 });
  effect(() => {
    if (!front()) return; // 被站点的页盖着时，勾的是那一页的
    const now = new Set(ids());
    if ([...picked()].some((id) => !now.has(id))) picked.set(new Set([...picked()].filter((id) => now.has(id))));
  });
  /** 不在画面里就滚过去。 */
  const show = (row: string) => {
    const index = rows().indexOf(row);
    if (index >= 0 && (index <= seen().first || index >= seen().last)) list?.scrollToIndex({ index, viewPosition: 0.5, animated: false });
  };
  /** 在底边展开的，下面的行都在画面外，像没反应。往上滚一点，至少看得见四行。 */
  const reveal = (row: string) => {
    const index = rows().indexOf(row);
    const last = index + rows().slice(index + 1, index + 5).filter((one) => "gam".includes(one[0])).length;
    if (index >= 0 && last >= seen().last) list?.scrollToIndex({ index: last, viewPosition: 1 });
  };
  const shift = (go: (row: string) => void) => () => {
    const row = cursor();
    if (row === null || row[0] === "a" || (!inside && frozen())) return;
    held.set(false);
    go(row);
    show(cursor() ?? row);
  };
  const jump = (n: () => number) => shift((row) => { const load = carried(row); if (load.ids.length) { place(load, n()); if (inside) cursor.set(row); else follow(row, load); } });
  const turn = (on: boolean) => () => {
    const row = cursor();
    const part = row === null ? undefined : parts().get(row);
    if (part && (part.site ? !part.alone : part.list[0].accounts.length > 1)) return fold(part, on);
    const home = !on && row?.[0] === "g" ? shown().find((one) => one.list.some((group) => group.id === Number(row.slice(1))))?.row : undefined;
    if (home && rows().includes(home)) { show(home); wanted.set(home); }
  };
  effect(() => {
    if (!within()) return;
    return keymap.bind({ right: turn(true), left: turn(false) }, { when: "notEditing" });
  });
  effect(() => {
    if (!within()) return;
    return keymap.bind({ "alt+up": shift((row) => step(row, -1, inside)), "alt+down": shift((row) => step(row, 1, inside)), "alt+home": jump(() => 1), "alt+end": jump(() => order().length) }, { repeat: true, when: "notEditing" });
  });
  return {
    area: { onFocusIn: () => within.set(true), onFocusOut: () => within.set(false) },
    list: {
      ref: (ref: ListRef) => { list = ref; },
      onViewableItemsChange: ({ viewableItems }: { viewableItems: { index: number }[] }) => { if (viewableItems.length) seen.set({ first: viewableItems[0].index, last: viewableItems.at(-1)!.index }); },
    },
    show,
    reveal,
  };
}
/** 从一个渠道、站点或分组返回：亮一下它那一行，焦点也回去；新加的可能在画面外，滚过去。home 是回到了这一页。 */
function createReturn(rows: () => string[], show: (row: string) => void, home: (now: ReturnType<typeof where>) => boolean) {
  const front = Shown();
  let from: number | undefined;
  effect(() => {
    const now = where();
    untracked(() => {
      if (!home(now)) { if ("id" in now) from = now.id; return; }
      const row = from === undefined ? undefined : rows().find((one) => ["g", "c", "s"].some((kind) => one === `${kind}${from}`));
      from = undefined;
      if (row) { light(row); wanted.set(row); }
    });
  });
  effect(() => { const row = lit(); if (row && front()) setTimeout(() => show(row)); });
}
export function ChannelList() {
  const kept = keepOffset();
  picked.set(new Set());
  const keys = createKeys(rows, () => visible().map((one) => one.id));
  createReturn(rows, keys.show, (now) => now.at === "list");
  effect(() => { const row = grown(); if (row) setTimeout(() => { grown.set(null); keys.reveal(row); }); });
  return (
    <>
      <Tabs />
      <Filters />
      <View class="min-h-0 flex-1 overflow-hidden rounded-lg border border-border bg-card" {...keys.area}>
        <If when={shown().length} else={
          <If when={filtered()} else={<Empty icon="channels" title={t("channels.empty")} text={t("channels.empty_hint")}><Button text={t("channels.add")} icon="plus" variant="primary" onPress={() => go("channels", "new")} /></Empty>}>
            <Empty title={t("channels.no_match")}><Button text={t("common.clear_filters")} onPress={clear} /></Empty>
          </If>
        }>
          <Head ids={visible().map((one) => one.id)} />
          <Rows {...keys.list} {...kept} each={rows()} keyExtractor={(row) => row} estimatedItemSize={stacked() ? 96 : 52} accessibilityLabel={t("common.channel")} class="min-h-0 flex-1" contentClass={picked().size ? "pb-18" : ""}>
            {(row) => <Row row={row()} />}
          </Rows>
        </If>
        <Batch />
      </View>
    </>
  );
}
/** 一屏最多画几个分组，多的在里面滚。卡片窄屏时费用另占一行，高一些。 */
const most = () => (stacked() ? 6 : 12);
const tall = () => (stacked() ? (narrow() ? 137 : 115) : 44);
/** 站点自己的页里的全部分组，和列表里展开的是同一种行。勾选另算，走的时候把列表里勾着的放回去。 */
export function SiteGroups(props: { site: Site }) {
  const before = untracked(picked);
  picked.set(new Set());
  cleanup(() => picked.set(before));
  const list = () => groupsIn(props.site.id);
  const ids = computed(() => list().map((one) => one.id), { equals: (a, b) => a.join() === b.join() });
  const rows = computed(() => ids().map((id) => `g${id}`));
  const keys = createKeys(rows, ids, true);
  createReturn(rows, keys.show, (now) => "id" in now && now.id === props.site.id);
  const left = () => list().filter((one) => one.check && one.check.state !== "failed").length;
  return (
    <Inside.Provider value={true}>
      <Card flush icon="channels" title={t("channels.site_groups_n", { n: ids().length })} note={left() ? t("channels.checking_n", { done: ids().length - left(), total: ids().length }) : undefined} actions={
        <>
          <If when={props.site.can_sync}><Button size="sm" icon="plus" text={t("channels.add_group")} busy={busy()[`look${props.site.id}`]} onPress={() => pick(props.site)} /></If>
          <Button size="sm" icon="key" text={t("channels.site_paste")} onPress={() => pasteKeys(props.site.base_url)} />
        </>
      }>
        <If when={ids().length} else={<Empty icon="channels" title={t("channels.no_groups")} />}>
          <View {...keys.area}>
            <Head ids={ids()} />
            <View style={{ height: tall() * Math.min(most(), ids().length) }}>
              <Rows {...keys.list} each={rows()} keyExtractor={(row) => row} estimatedItemSize={tall()} accessibilityLabel={t("channels.site_group")} class="flex-1">{(row) => <GroupRow id={Number(row().slice(1))} />}</Rows>
            </View>
          </View>
        </If>
      </Card>
    </Inside.Provider>
  );
}
