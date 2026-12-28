import { t } from "nsh/i18n";
import { signal, Text, View } from "nsh";
import { Amount, Brand, Card, type Column, DataTable, Empty, SearchField, Segmented } from "../../ui";
import { brandOf, protocolName } from "../requests/cells";
import type { Protocol } from "../../api";
import { dim, DIMS, type Group, groups, toRequests, totals } from "./data";

const search = signal("");
const tokens = (row: Group) => row.input + row.output;
/** 花费表里没有接口这一列，按接口分时没有花费，不能写 0。 */
const cost = (row: Group) => (dim() === "protocol" ? null : row.cost);
const share = (row: Group) => (dim() !== "protocol" && totals().cost ? row.cost / totals().cost : null);
const change = (row: Group) => (dim() !== "protocol" && row.before?.cost ? (row.cost - row.before.cost) / row.before.cost : null);
const title = (row: Group) => (dim() === "protocol" ? protocolName(row.id as Protocol) : row.name);
const cache = (row: Group) => (row.input ? row.cacheRead / row.input : null);
const okRate = (row: Group) => (row.requests ? 1 - row.errors / row.requests : null);
const arrow = (value: number | null) => (!value ? "" : value > 0 ? "▲" : "▼");
const moved = (row: Group) => (row.move ? `${arrow(row.move)}${Math.abs(row.move)}` : "");
const only = (row: Group) => toRequests({ [dim()]: row.id });

function Name(props: { row: Group }) {
  return (
    <View class="min-w-0 flex-row items-center gap-1.5">
      <If when={dim() === "model"}><Brand name={brandOf(props.row.name)} size="sm" /></If>
      <Text class="truncate min-w-0 shrink text-sm text-card-foreground">{title(props.row)}</Text>
    </View>
  );
}
const number = (key: string, title: string, kind: "money" | "count" | "tokens" | "percent" | "time" | "speed", value: (row: Group) => number | null, width: number): Column<Group> =>
  ({ key, title, width, grow: 1, text: (row) => String(value(row) ?? ""), sort: value, amount: { kind, value } });
const columns = (): Column<Group>[] => [
  { key: "rank", title: "#", width: 72, text: (row) => `${row.rank} ${moved(row)}`, sort: (row) => row.rank, hint: () => t("board.rank_hint") },
  { key: "name", get title() { return t("common.name"); }, width: 220, text: title, sort: title, cell: (row) => <Name row={row()} /> },
  number("cost", t("common.cost"), "money", cost, 110),
  number("share", t("board.share"), "percent", share, 84),
  { key: "change", get title() { return t("board.change"); }, width: 84, grow: 1, align: "end", text: (row) => { const v = change(row); return v === null ? "–" : `${arrow(v)} ${Math.round(Math.abs(v) * 100)}%`; }, sort: change },
  number("requests", t("nav.requests"), "count", (row) => row.requests, 80),
  number("tokens", "Token", "tokens", tokens, 90),
  number("cache", t("common.cache_rate"), "percent", cache, 84),
  { ...number("ok", t("board.success"), "percent", okRate, 84), press: (row) => toRequests({ [dim()]: row.id, ...(row.errors ? { result: "error" } : {}) }), hint: (row) => (row.errors ? t("board.see_failed") : t("board.see_these")) },
  number("first", t("common.ttft"), "time", (row) => row.ttft, 84),
  number("speed", "t/s", "speed", (row) => row.speed, 84),
];

export function Rank() {
  const found = () => groups().filter((row) => title(row).toLowerCase().includes(search().trim().toLowerCase()));
  return (
    <Card title={t("board.ranking")} flush actions={<><Segmented label={t("board.rank_by")} value={dim()} options={DIMS} onChange={dim.set} /><SearchField class="w-44" value={search()} placeholder={t("common.name")} onChange={search.set} /></>}>
      <View class="h-96">
        <DataTable label={t("board.ranking")} rows={found()} columns={columns()} onRow={only}
          card={(row) => (
            <View class="gap-1">
              <View class="flex-row items-center justify-between gap-2"><Name row={row()} /><Amount kind="money" value={cost(row())} /></View>
              <Text class="text-xs tabular-nums text-muted-foreground">{t("board.row_counts", { n: row().requests, failed: row().errors })}</Text>
            </View>
          )}
          empty={<Empty icon="requests" title={search() ? t("board.no_match") : t("common.no_requests_in_range")} />} />
      </View>
    </Card>
  );
}
