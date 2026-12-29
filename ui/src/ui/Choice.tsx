import { t } from "nsh/i18n";
import { type JSX, Text, View } from "nsh";
import { Select as BaseSelect, Toggle, ToggleGroup } from "nsh/base";
import { Icon, type IconName } from "./Icon";
import { OPTION, POPUP, POPUP_END, POPUP_START, RING, SEGMENT, SIZE, WASH } from "./tokens";

export interface Option {
  value: string;
  text: string;
  icon?: IconName;
  hint?: string;
  group?: string;
  disabled?: boolean;
}

/** 选一个。选项多时加 searchable。空字符串的 value 不能当选项，用 placeholder 表示没选，clearable 可以清掉。 */
export function Select(props: {
  value: string | null;
  options: Option[];
  onChange: (value: string | null) => void;
  label: string;
  placeholder?: string;
  searchable?: boolean;
  clearable?: boolean;
  disabled?: boolean;
  /** 用在筛选条里：选了就用强调色标出来。 */
  filter?: boolean;
  class?: string;
}) {
  const now = () => props.options.find((one) => one.value === props.value);
  const marked = () => !!props.filter && !!now();
  const find = (value: string) => props.options.find((one) => one.value === value);
  return (
    <BaseSelect
      items={props.options.map((one) => ({ value: one.value, title: one.text, group: one.group, disabled: one.disabled }))}
      value={props.value}
      onChange={({ value }) => props.onChange(value ?? null)}
      disabled={props.disabled}
      searchable={props.searchable}
      searchPlaceholder={t("common.search")}
      searchAccessibilityLabel={t("ui.search_in", { name: props.label })}
      searchClass="mb-1 h-8 border-b border-line px-2.5 text-sm text-popover-foreground placeholder:text-muted-foreground"
      cleanable={props.clearable}
      clearButtonAccessibilityLabel={t("ui.clear_of", { name: props.label })}
      clearButtonClass={`absolute right-1 top-1 size-6 items-center justify-center rounded-md bg-card hover:bg-accent active:bg-muted ${RING}`}
      clearButton={<Icon name="close" size="xs" tone="muted" />}
      accessibilityLabel={props.label}
      offset={5}
      margin={8}
      cover={false}
      popupClass={`max-h-80 p-1 ${POPUP}`}
      popupStartingClass={POPUP_START}
      popupEndingClass={POPUP_END}
      backdropClass="bg-scrim"
      groupClass="px-2.5 pb-0.5 pt-1.5 text-xs text-muted-foreground"
      itemClass={OPTION}
      empty={<Text class="px-2.5 py-4 text-center text-sm text-muted-foreground">{t("common.no_match")}</Text>}
      renderItem={(item) => (
        <View class="flex-1 flex-row items-center gap-2">
          <If when={find(item.value)?.icon}>{(name) => <Icon name={name()} tone="muted" />}</If>
          <Text class="truncate min-w-0 flex-1 text-sm text-popover-foreground">{item.title}</Text>
          <If when={find(item.value)?.hint}>{(hint) => <Text class="text-xs text-muted-foreground">{hint()}</Text>}</If>
          <View class="opacity-0 group-selected:opacity-100"><Icon name="check" tone="brand" /></View>
        </View>
      )}
      class={props.class}
      trigger={
        <View class={`min-w-0 flex-row items-center justify-between ${SIZE.field} border disabled:opacity-50 ${marked() ? "border-brand bg-brand-soft" : "border-input bg-card hover:border-edge active:bg-muted"} ${WASH} ${RING}`}>
          <If when={now()?.icon}>{(name) => <Icon name={name()} size="sm" tone="muted" />}</If>
          <Text class={`truncate min-w-0 shrink grow text-sm ${props.filter ? "max-w-40" : ""} ${now() ? "text-foreground" : "text-muted-foreground"}`}>{now()?.text ?? props.placeholder ?? props.label}</Text>
          {/* 能清掉时右边让给叉，叉不盖字，按钮也不变宽。 */}
          <If when={props.clearable && now()} else={<Icon name="down" size="xs" tone="muted" />}><View class="w-4.5 shrink-0" /></If>
        </View>
      }
    />
  );
}

/** 分段选择：两到五个互斥的选项，左右键切换。children 接在最后一段后面，例如 RangePicker。 */
export function Segmented<T extends string>(props: { value: string; options: { value: T; text: string; icon?: IconName }[]; onChange: (value: T) => void; label: string; children?: JSX.Element }) {
  return (
    <View class="h-8 shrink-0 flex-row self-start rounded-(--radius) border border-border bg-muted p-0.5">
      <ToggleGroup axis="horizontal" class="h-full flex-row">
        <Each of={props.options} key={(one) => one.value}>
          {(one) => (
            <Toggle pressed={one().value === props.value} accessibilityLabel={t("common.pair", { name: props.label, value: one().text })} onChange={({ pressed }) => { if (pressed) props.onChange(one().value); }}
              class={`${SEGMENT} aria-pressed:bg-segment aria-pressed:shadow-xs ${WASH} ${RING}`}>
              <If when={one().icon}>{(name) => <Icon name={name()} size="sm" tone="muted" />}</If>
              <Text class="text-sm text-muted-foreground group-hover:text-foreground group-aria-pressed:font-semibold group-aria-pressed:text-foreground">{one().text}</Text>
            </Toggle>
          )}
        </Each>
      </ToggleGroup>
      {props.children}
    </View>
  );
}
