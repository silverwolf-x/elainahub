import { t } from "nsh/i18n";
import type { JSX } from "nsh";
import { Label, PressArea, tip } from "../ui";
import { WASH } from "../ui/tokens";
import { toRequests } from "./routes";

/** 点了去请求页看对应的请求。放在能点的行里时，点它不算点那一行。before 是离开前要做的，比如关抽屉。class 换掉里面的排法。 */
export function Jump(props: { label: string; query: Record<string, string>; before?: () => void; class?: string; children?: JSX.Element }) {
  return (
    <PressArea role="link" accessibilityLabel={props.label} tooltip={tip(props.label)} onPress={() => { const query = props.query; props.before?.(); toRequests(query); }}
      class={`min-w-0 shrink rounded-sm hover:opacity-70 focus-visible:outline-2 focus-visible:-outline-offset-1 focus-visible:outline-ring ${WASH} ${props.class ?? "flex-row items-center gap-1"}`}>
      {props.children}
    </PressArea>
  );
}
/** 大数字下面那行右边的“查看”。 */
export const See = (props: { label: string; query: Record<string, string> }) => <Jump label={props.label} query={props.query} class="ml-auto"><Label size="xs" tone="brand" text={t("common.see")} tip={props.label} /></Jump>;
