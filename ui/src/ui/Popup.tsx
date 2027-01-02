import type { JSX } from "nsh";
import { Text, View, type ViewRef } from "nsh";
import { Popover } from "nsh/base";
import { Icon, type IconName } from "./Icon";
import { tip } from "./Tip";
import { POPUP, POPUP_END, POPUP_START, RING, SIZE, WASH } from "./tokens";

/** 按钮下面弹出的一小块面板。给 text 是带字的按钮，不给就只有图标。n 是里面有几项生效，大于 0 时按钮标出来。 */
export function Popup(props: { label: string; icon?: IconName; text?: string; n?: number; children?: JSX.Element }) {
  const on = () => !!props.n;
  let button: ViewRef | undefined;
  return (
    <Popover onOpenChange={({ open }) => { if (!open) button?.focus(); }} align="end" offset={5} margin={8} popupClass={`p-3 ${POPUP}`} popupStartingClass={POPUP_START} popupEndingClass={POPUP_END}
      trigger={
        <View ref={(ref: ViewRef) => (button = ref)} accessibilityLabel={props.label} tooltip={props.text ? undefined : tip(props.label)}
          class={`shrink-0 flex-row items-center justify-center border ${props.text || on() ? SIZE.field : SIZE.iconButton} ${on() ? "border-brand bg-brand-soft" : "border-input bg-card hover:border-edge hover:bg-accent active:bg-muted aria-expanded:bg-accent"} ${WASH} ${RING}`}>
          <If when={props.icon}>{(name) => <Icon name={name()} tone={on() ? "brand" : "muted"} />}</If>
          <If when={!props.text && on()}><Text class="text-sm tabular-nums text-brand">{String(props.n)}</Text></If>
          <If when={props.text}><Text class={`text-sm tabular-nums ${on() ? "text-brand" : "text-foreground"}`}>{`${props.text}${on() ? ` ${props.n}` : ""}`}</Text><Icon name="down" size="xs" tone="muted" /></If>
        </View>
      }>
      {props.children}
    </Popover>
  );
}
