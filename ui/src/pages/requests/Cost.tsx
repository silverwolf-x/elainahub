import { t } from "nsh/i18n";
import { View } from "nsh";
import type { CostCounts, CostState } from "../../api";
import * as T from "../../text";
import { Amount, FilterPill, Label, Pill } from "../../ui";

export const COST_FILTERS = ["ok", "unpriced", "off", "pending"] as const;
export type CostFilter = (typeof COST_FILTERS)[number];
const [, ...TAGS] = COST_FILTERS;
const LABELS = {
  ok: "common.cost_known", unpriced: "common.unpriced", off: "common.cost_off", pending: "common.cost_pending",
} as const;
/** 这个状态对应的筛选项；部分、缺用量和未分类没有，列表里不单独标。 */
export const filterOf = (state: CostState) => COST_FILTERS.find((one) => one === state);
export const costName = (filter: CostFilter) => t(LABELS[filter]);
/** 有金额但不准，金额前加“≈”。合计不用它。 */
export const approximate = (state: CostState, amount: number | null) => amount !== null && (state === "partial" || state === "unclassified");

/** 合计里不准的部分。能点的是明细还在的，明细清理了的只写个数，不上警告色。 */
export function CostBreakdown(props: { counts: CostCounts; listed?: CostCounts; active?: string; note?: string; onPick: (filter: CostFilter) => void }) {
  const open = (tag: CostFilter) => (props.listed ?? props.counts)[tag] ?? 0;
  const gone = (tag: CostFilter) => (props.counts[tag] ?? 0) - open(tag);
  const shown = () => TAGS.filter((tag) => open(tag) || gone(tag));
  return <If when={shown().length > 0}><View class="min-w-0 flex-row flex-wrap items-center gap-x-2 gap-y-1">
    <Each of={shown()} key={(tag) => tag}>{(tag) => {
      const listed = () => open(tag());
      const text = (n: number) => `${costName(tag())} ${T.count(n)}`;
      const tip = () => [tag() === "unpriced" ? t("common.unpriced_tip") : "", props.note].filter(Boolean).join("\n") || undefined;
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
    <If when={props.amount === null && filter()} else={<Amount kind="money" digits={4} strong value={props.amount} approx={approximate(props.state, props.amount)} />}>
      <Pill text={costName(filter()!)} tone={props.state === "unpriced" ? "yellow" : "default"} />
    </If>
    <If when={props.pending && props.state !== "pending"}><Label size="xs" tone="muted" text={costName("pending")} /></If>
  </View>;
}
