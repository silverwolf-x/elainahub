import { cleanup, View, type ViewRef } from "nsh";
import { Menu, MenuItem, MenuSeparator } from "nsh/base";
import { Icon, type IconName } from "./Icon";
import { Label } from "./Line";
import { pressed } from "./opener";
import { tip } from "./Tip";
import { OPTION, POPUP, POPUP_END, POPUP_START, RING, SIZE, WASH } from "./tokens";

export interface MenuOption { text: string; icon: IconName; danger?: boolean; disabled?: boolean; onSelect: () => void }

/** 三个点的菜单。null 是分隔线。选项在打开时才算。 */
export function MoreMenu(props: { label: string; items: (MenuOption | null)[]; large?: boolean }) {
  let dots: ViewRef | undefined;
  cleanup(() => { dots = undefined; });
  return (
    <Menu onOpenChange={({ open }) => { if (!open) dots?.focus(); }} accessibilityLabel={props.label} align="end" offset={5} margin={8} popupClass={`min-w-44 p-1 ${POPUP}`} popupStartingClass={POPUP_START} popupEndingClass={POPUP_END}
      trigger={<View ref={(ref: ViewRef) => (dots = ref)} accessibilityLabel={props.label} tooltip={tip(props.label)} class={`shrink-0 items-center justify-center ${props.large ? `${SIZE.iconButton} border border-border bg-card` : SIZE.iconButtonSmall} hover:bg-accent active:bg-muted aria-expanded:bg-accent ${WASH} ${RING}`}><Icon name="more" tone="muted" /></View>}>
      <Each of={props.items} key={(_, at) => at}>
        {(one) => (
          <If when={one()} else={<MenuSeparator class="my-1 h-px bg-line" />}>
            {(item) => (
              <MenuItem disabled={item().disabled} destructive={item().danger} onSelect={() => pressed(() => dots, item().onSelect)} class={OPTION}>
                <Icon name={item().icon} size="sm" tone={item().danger ? "red" : "muted"} /><Label text={item().text} tone={item().danger ? "red" : "default"} />
              </MenuItem>
            )}
          </If>
        )}
      </Each>
    </Menu>
  );
}
