import { t } from "nsh/i18n";
import { View } from "nsh";
import type { CostCounts, CostState } from "../../api";
import * as T from "../../text";
import { Amount, Label, Pill, Tap } from "../../ui";

export const COST_FILTERS = ["ok", "partial", "unpriced", "unknown", "off", "pending"] as const;
const COUNTS = ["partial", "unpriced", "unknown", "off", "pending", "unclassified"] as const;
const LABELS = {
  ok: "common.cost_known", partial: "common.cost_estimated", unpriced: "common.unpriced",
  unknown: "common.cost_no_usage", off: "common.cost_off", pending: "common.cost_pending", unclassified: "common.cost_unclassified",
} as const;
export const costName = (state: CostState) => t(LABELS[state]);

export function CostBreakdown(props: { counts: CostCounts; listed?: CostCounts; onPick: (state: CostState) => void }) {
  const shown = () => COUNTS.filter((state) => props.counts[state]);
  return <If when={shown().length > 0}><View class="min-w-0 flex-row flex-wrap items-center gap-x-2 gap-y-1">
    <Each of={shown()} key={(state) => state}>{(state) => {
      const count = () => props.counts[state()] ?? 0;
      const listed = () => state() === "unclassified" ? 0 : (props.listed ? props.listed[state()] ?? 0 : count());
      const text = (n: number) => `${costName(state())} ${T.count(n)}`;
      return <>
        <If when={listed() > 0}><Tap label={t("requests.filter", { name: text(listed()) })} onPress={() => props.onPick(state())}>
          <Pill text={text(listed())} tone={state() === "partial" || state() === "unpriced" ? "yellow" : "default"} />
        </Tap></If>
        <If when={count() > listed()}><Label size="xs" tone="muted" text={text(count() - listed())}
          tip={state() === "unclassified" ? undefined : t("common.cost_details_unavailable")} /></If>
      </>;
    }}</Each>
  </View></If>;
}

export function CostValue(props: { amount: number | null; state: CostState; pending: boolean }) {
  return <View class="shrink-0 flex-row items-center gap-1">
    <If when={props.amount !== null || props.state === "unknown" || props.state === "partial"} else={<Pill text={costName(props.state)} tone={props.state === "unpriced" ? "yellow" : "default"} />}>
      <Amount kind="money" digits={4} strong tone={props.state === "partial" ? "yellow" : undefined} value={props.amount} />
    </If>
    <If when={props.amount !== null && props.state === "unclassified"}><Label size="xs" tone="muted" text={costName("unclassified")} /></If>
    <If when={props.pending && props.state !== "pending"}><Label size="xs" tone="muted" text={costName("pending")} /></If>
  </View>;
}
