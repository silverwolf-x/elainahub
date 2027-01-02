import { t } from "nsh/i18n";
import { computed, signal, Text, View, windowSize } from "nsh";
import { paceOf, type Protocol } from "../../api";
import { FAILURES, toRequests } from "../../shell/routes";
import * as T from "../../text";
import { Amount, Brands, Card, type Column, DataTable, Empty, modelBrand, protocolPill, SearchField, Segmented, toast, type Tone } from "../../ui";
import { GROW } from "../../ui/tokens";
import { brandsOf } from "../channels/cells";
import { accountById, byId } from "../channels/state";
import { colorOf } from "./Chart";
import { cacheOf, calm, dim, DIMS, firstOf, type Group, groups, okRate, range, tokensOf, totals } from "./data";

const search = signal("");
const share = (row: Group) => (totals().cost ? row.cost / totals().cost : null);
const change = (row: Group) => (row.before ? (row.cost - row.before) / row.before : null);
/** 账号大多没起名，带上渠道才分得清。 */
function title(row: Group) {
  if (dim() === "protocol") return row.id === "search" ? t("requests.search_api") : protocolPill(row.id as Protocol).text;
  const found = dim() === "account" ? accountById().get(Number(row.id)) : undefined;
  if (found) return `${T.accountName(found.account)} · ${found.channel.name}`;
  if (row.name) return row.name;
  if (dim() === "account" && Number(row.id)) return t("common.deleted_account");
  if (dim() === "channel" && Number(row.id)) return byId().get(Number(row.id))?.name ?? t("common.deleted_channel");
  return row.id || t("board.unnamed");
}
const mark = (row: Group) => {
  if (dim() === "model") return [modelBrand(row.id)];
  const channel = dim() === "channel" ? byId().get(Number(row.id)) : dim() === "account" ? accountById().get(Number(row.id))?.channel : undefined;
  return channel && brandsOf(channel);
};
/** 没有名字的一行筛不出来，说一声，不带着空条件跳过去。 */
const see = (row: Group, more: Record<string, string> = {}) => { if (row.id) toRequests({ range: range(), [dim()]: row.id, ...more }); else toast(t("board.no_filter")); };
/** 渠道和账号看上游的首字，不把选路、排队和别家的重试算给它。 */
const upstream = () => dim() === "channel" || dim() === "account";
/** 三个快慢好坏的指标，只标差的，没有数据的不上色。 */
const toned = (value: (row: Group) => number | null, level: (value: number) => Tone) => (row: Group) => { const now = value(row); return now === null ? undefined : calm(level(now)); };

function Name(props: { row: Group }) {
  return (
    <View class="min-w-0 max-w-full flex-row items-center gap-2">
      <If when={mark(props.row)}>{(names) => <Brands names={names()} size="sm" />}</If>
      <Text class="truncate min-w-0 shrink text-sm font-semibold text-card-foreground">{title(props.row)}</Text>
    </View>
  );
}
/** 占花费多少。按模型看时，颜色和趋势图同一套。 */
function Share(props: { row: Group }) {
  return (
    <View class="w-full flex-row items-center gap-3">
      <View class="h-1 min-w-0 flex-1 overflow-hidden rounded-full bg-track"><View class={`h-full rounded-full ${GROW} ${dim() === "model" ? colorOf(props.row.id) : "bg-edge"}`} style={{ translate: [`${(share(props.row) ?? 0) * 100 - 100}%`, 0] }} /></View>
      <View class="w-13"><Amount kind="percent" value={share(props.row)} /></View>
    </View>
  );
}
const Change = (props: { value: number | null }) => <Text class={`text-right text-sm tabular-nums ${props.value === null ? "text-faint" : "text-muted-foreground"}`}>{props.value === null ? "–" : `${props.value >= 0 ? "▲" : "▼"}${(Math.abs(props.value) * 100).toFixed(1)}%`}</Text>;

const columns: Column<Group>[] = [
  { key: "name", get title() { return t("common.name"); }, width: 188, share: 2, sort: title, cell: (row) => <Name row={row()} /> },
  { key: "share", get title() { return t("board.share"); }, get width() { return windowSize().width < 1400 ? 116 : 180; }, sort: share, cell: (row) => <Share row={row()} /> },
  { key: "cost", get title() { return t("common.cost"); }, icon: "cost", width: 100, sort: (row) => row.cost_known ? row.cost : null, amount: { kind: "money", value: (row) => row.cost_known ? row.cost : null, strong: true } },
  { key: "change", get title() { return t("board.change"); }, get note() { return t("board.change_note"); }, width: 80, align: "end", sort: change, cell: (row) => <Change value={change(row())} /> },
  { key: "requests", get title() { return t("nav.requests"); }, icon: "requests", width: 80, sort: (row) => row.requests, amount: { kind: "count", value: (row) => row.requests } },
  { key: "tokens", get title() { return t("common.tokens"); }, icon: "tokens", width: 84, sort: tokensOf, amount: { kind: "tokens", value: tokensOf } },
  { key: "cache", get title() { return t("common.cache_rate"); }, icon: "cache", width: 108, sort: cacheOf, amount: { kind: "percent", value: cacheOf, tone: toned(cacheOf, T.level.cache) } },
  { key: "ok", get title() { return t("board.success"); }, icon: "ok", width: 88, sort: okRate, amount: { kind: "percent", value: okRate, tone: (row) => { const rate = okRate(row) ?? 1; return rate < 0.8 ? "red" : rate < 0.9 ? "yellow" : "default"; } },
    press: (row) => see(row, row.errors ? FAILURES : {}), hint: (row) => (!row.id ? t("board.no_filter") : row.errors ? t("board.see_failed") : t("board.see_these")) },
  { key: "first", get title() { return t(upstream() ? "common.upstream_ttft" : "common.ttft"); }, get note() { return t(upstream() ? "common.upstream_ttft_note" : "common.ttft_note"); }, icon: "firstToken", width: 88, sort: firstOf, amount: { kind: "time", digits: 1, value: firstOf, tone: toned(firstOf, T.level.first) } },
  { key: "speed", get title() { return t("board.speed"); }, icon: "speed", width: 88, sort: paceOf, amount: { kind: "speed", value: paceOf, tone: toned(paceOf, T.level.speed) } },
];

export function Rank() {
  const found = computed(() => { const text = search().trim().toLowerCase(); return text ? groups().filter((row) => title(row).toLowerCase().includes(text)) : groups(); });
  const wide = () => windowSize().width >= 760;
  return (
    <Card title={t("board.ranking")} icon="priority" flush actions={<><Segmented label={t("board.rank_by")} value={dim()} options={DIMS} onChange={dim.set} /><SearchField class={wide() ? "w-44" : "w-full"} value={search()} placeholder={t("common.name")} onChange={search.set} /></>}>
      <View style={{ height: wide() ? 38 + 44 * Math.min(12, Math.max(4, found().length)) : 400 }}>
        <DataTable label={t("board.ranking")} rows={found()} columns={columns} sort={{ key: "cost", asc: false }} onRow={(row) => see(row)}
          card={(row) => (
            <View class="gap-1.5">
              <View class="flex-row items-center justify-between gap-3"><Name row={row()} /><Amount strong kind="money" value={row().cost_known ? row().cost : null} /></View>
              <Share row={row()} />
              <Text class="text-xs tabular-nums text-muted-foreground">{t("board.row_counts", { n: T.count(row().requests), failed: T.count(row().errors) })}</Text>
            </View>
          )}
          empty={<Empty icon="requests" title={search() ? t("board.no_match") : t("common.no_requests_in_range")} />} />
      </View>
    </Card>
  );
}
