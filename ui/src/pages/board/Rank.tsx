import { signal, Text, View } from "nsh";
import { Amount, Brand, Card, Client, type Column, DataTable, Empty, SearchField, Segmented } from "../../ui";
import { brandOf } from "../requests/cells";
import { dim, DIMS, type Group, groups, toRequests, totals } from "./data";

const search = signal("");
const tokens = (row: Group) => row.input + row.output;
const share = (row: Group) => (totals().cost ? row.cost / totals().cost : null);
const change = (row: Group) => (row.before?.cost ? (row.cost - row.before.cost) / row.before.cost : null);
const cache = (row: Group) => (row.input ? row.cacheRead / row.input : null);
const okRate = (row: Group) => (row.requests ? 1 - row.errors / row.requests : null);
const arrow = (value: number | null) => (!value ? "" : value > 0 ? "▲" : "▼");
const moved = (row: Group) => (row.move ? `${arrow(row.move)}${Math.abs(row.move)}` : "");
const only = (row: Group) => toRequests({ [dim()]: row.id });

function Name(props: { row: Group }) {
  return (
    <If when={dim() !== "client"} else={<Client name={props.row.name} />}>
      <View class="min-w-0 flex-row items-center gap-1.5">
        <If when={dim() === "model"}><Brand name={brandOf(props.row.name)} size="sm" /></If>
        <Text class="truncate min-w-0 shrink text-sm text-card-foreground">{props.row.name}</Text>
      </View>
    </If>
  );
}
const number = (key: string, title: string, kind: "money" | "count" | "tokens" | "percent" | "time" | "speed", value: (row: Group) => number | null, width: number): Column<Group> =>
  ({ key, title, width, grow: 1, text: (row) => String(value(row) ?? ""), sort: value, amount: { kind, value } });
const COLUMNS: Column<Group>[] = [
  { key: "rank", title: "#", width: 72, text: (row) => `${row.rank} ${moved(row)}`, sort: (row) => row.rank, hint: () => "名次和上一个同样长的时段比" },
  { key: "name", title: "名称", width: 220, text: (row) => row.name, sort: (row) => row.name, cell: (row) => <Name row={row()} /> },
  number("cost", "花费", "money", (row) => row.cost, 110),
  number("share", "占比", "percent", share, 84),
  { key: "change", title: "环比", width: 84, grow: 1, align: "end", text: (row) => { const v = change(row); return v === null ? "–" : `${arrow(v)} ${Math.round(Math.abs(v) * 100)}%`; }, sort: change },
  number("requests", "请求", "count", (row) => row.requests, 80),
  number("tokens", "Token", "tokens", tokens, 90),
  number("cache", "缓存率", "percent", cache, 84),
  { ...number("ok", "成功率", "percent", okRate, 84), press: (row) => toRequests({ [dim()]: row.id, ...(row.errors ? { result: "error" } : {}) }), hint: (row) => (row.errors ? "看失败的请求" : "看这些请求") },
  number("first", "首字", "time", (row) => row.ttft, 84),
  number("speed", "t/s", "speed", (row) => row.speed, 84),
];

export function Rank() {
  const found = () => groups().filter((row) => row.name.toLowerCase().includes(search().trim().toLowerCase()));
  return (
    <Card title="排行" flush actions={<><Segmented label="排行维度" value={dim()} options={DIMS} onChange={dim.set} /><SearchField class="w-44" value={search()} placeholder="名称" onChange={search.set} /></>}>
      <View class="h-96">
        <DataTable label="排行" rows={found()} columns={COLUMNS} onRow={only}
          card={(row) => (
            <View class="gap-1">
              <View class="flex-row items-center justify-between gap-2"><Name row={row()} /><Amount kind="money" value={row().cost} /></View>
              <Text class="text-xs tabular-nums text-muted-foreground">{`${row().requests} 请求，${row().errors} 失败`}</Text>
            </View>
          )}
          empty={<Empty icon="requests" title={search() ? "没有符合的名称" : "这段时间没有请求"} />} />
      </View>
    </Card>
  );
}
