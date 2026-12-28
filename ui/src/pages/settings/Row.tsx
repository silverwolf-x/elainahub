import { type JSX, View } from "nsh";
import { Label } from "../../ui";

/** 一行设置：左边名字和一句说明，右边控件。高度固定两条基线。 */
export function Row(props: { title: string; note?: string; tone?: "muted" | "red" | "yellow"; children?: JSX.Element }) {
  return (
    <View class="min-h-13 flex-row flex-wrap items-center gap-x-3 gap-y-1.5 border-t border-line px-4 py-2">
      <View class="min-w-40 flex-1 gap-0.5">
        <Label strong text={props.title} />
        <If when={props.note}><Label size="xs" wrap tone={props.tone ?? "muted"} text={props.note ?? ""} /></If>
      </View>
      {props.children}
    </View>
  );
}
