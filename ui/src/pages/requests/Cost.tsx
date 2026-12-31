import { t } from "nsh/i18n";
import { View } from "nsh";
import type { CostCounts, CostState } from "../../api";
import * as T from "../../text";
import { Amount, FilterPill, Label, Pill } from "../../ui";

/** 合成“费用不全”的几个状态，和接口的 cost_state=incomplete 一致。 */
const INCOMPLETE: readonly CostState[] = ["partial", "unknown", "unclassified"];
export const COST_FILTERS = ["ok", "incomplete", "unpriced", "off", "pending"] as const;
export type CostFilter = (typeof COST_FILTERS)[number];
const TAGS: readonly Exclude<CostFilter, "ok">[] = ["unpriced", "incomplete", "off", "pending"];
const LABELS = {
  ok: "common.cost_known", incomplete: "common.cost_incomplete", unpriced: "common.unpriced",
  off: "common.cost_off", pending: "common.cost_pending",
} as const;
const TIPS = { unpriced: "common.unpriced_tip", incomplete: "common.cost_incomplete_tip" } as const;
/** 这个状态归到哪个筛选项。 */
export const filterOf = (state: CostState): CostFilter => (INCOMPLETE.includes(state) ? "incomplete" : state as CostFilter);
export const costName = (filter: CostFilter) => t(LABELS[filter]);

/** 合计里不准的部分。能点的是明细还在的，明细清理了的只写个数，不上警告色。 */
export function CostBreakdown(props: { counts: CostCounts; listed?: CostCounts; active?: string; note?: string; onPick: (filter: CostFilter) => void }) {
  const sum = (counts: CostCounts, tag: CostFilter) => (tag === "incomplete" ? INCOMPLETE : [tag]).reduce((all, state) => all + (counts[state] ?? 0), 0);
  const open = (tag: CostFilter) => sum(props.listed ?? props.counts, tag);
  const lost = (tag: CostFilter) => sum(props.counts, tag) - open(tag);
  // 明细清理了的缺价填了价也算不了，和费用不全记在一起。
  const gone = (tag: CostFilter) => (tag === "unpriced" ? 0 : tag === "incomplete" ? lost(tag) + lost("unpriced") : lost(tag));
  const shown = () => TAGS.filter((tag) => open(tag) || gone(tag));
  return <If when={shown().length > 0}><View class="min-w-0 flex-row flex-wrap items-center gap-x-2 gap-y-1">
    <Each of={shown()} key={(tag) => tag}>{(tag) => {
      const listed = () => open(tag());
      const text = (n: number) => `${costName(tag())} ${T.count(n)}`;
      const tip = () => { const one = tag(); return [one === "unpriced" || one === "incomplete" ? t(TIPS[one]) : "", props.note].filter(Boolean).join("\n") || undefined; };
      return <>
        <If when={listed() > 0}><FilterPill label={t("requests.filter", { name: text(listed()) })} text={text(listed())} tip={tip()}
          tone={tag() === "unpriced" ? "yellow" : "default"} on={props.active === tag()} onPress={() => props.onPick(tag())} /></If>
        <If when={gone(tag()) > 0}><Label size="xs" tone="muted" text={text(gone(tag()))} tip={t("common.cost_details_unavailable")} /></If>
      </>;
    }}</Each>
  </View></If>;
}

export function CostValue(props: { amount: number | null; state: CostState; pending: boolean }) {
  const filter = () => filterOf(props.state);
  return <View class="shrink-0 flex-row items-center gap-1">
    <If when={props.amount !== null || filter() === "incomplete"} else={<Pill text={costName(filter())} tone={props.state === "unpriced" ? "yellow" : "default"} />}>
      <Amount kind="money" digits={4} strong value={props.amount} />
    </If>
    <If when={props.pending && props.state !== "pending"}><Label size="xs" tone="muted" text={costName("pending")} /></If>
  </View>;
}
