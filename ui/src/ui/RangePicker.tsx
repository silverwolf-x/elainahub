import { t } from "nsh/i18n";
import { batch, locale, signal, Text, View } from "nsh";
import { type CalendarEntry, DatePicker, TimeField } from "nsh/base";
import { clock, date } from "../text";
import { Button } from "./Button";
import { Icon } from "./Icon";
import { POPUP, POPUP_END, POPUP_START, RING, SEGMENT, SIZE, WASH } from "./tokens";

const MINUTE = 60000;
/** 从哪一刻起（含）到哪一刻止（不含），毫秒。没有 until 就是到现在。 */
export interface Stretch { since: number; until?: number }

const dayOf = (at: number) => `${new Date(at).getFullYear()}-${date(at)}`;
const timeOf = (at: number) => clock(at).slice(0, 5);
const momentOf = (day: string, time: string) => new Date(`${day}T${time}`).getTime();

/** 日历里的一格：箭头、星期、日、月、年。选中的底色由外面的格子画。 */
function item(one: CalendarEntry) {
  if (one.kind === "previous" || one.kind === "next") return <Icon name={one.kind === "next" ? "next" : "back"} size="sm" tone="muted" />;
  // 2023-01-01 是星期日，和 value 的 0 对上。
  const name = (at: Date, part: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat(locale(), part).format(at);
  if (one.kind === "weekday") return <Text class="text-xs text-muted-foreground">{name(new Date(2023, 0, 1 + one.value), { weekday: "narrow" })}</Text>;
  const text = one.kind === "month" || one.kind === "monthToggle" ? name(new Date(2023, one.value - 1, 1), { month: "short" }) : String(one.value);
  return <Text class={`text-sm tabular-nums group-data-range-start:text-primary-foreground group-data-range-end:text-primary-foreground group-data-range-preview-start:text-primary-foreground ${one.today ? "font-semibold" : ""} ${one.outside ? "text-faint" : "text-popover-foreground"}`}>{text}</Text>;
}

/** 分段控件最后那一段：选起止日期和时间。终点那一分钟也算在内。选着时段时 text 是那段时间，平时是“自定义”。 */
export function RangePicker(props: { value: Stretch | null; text: string; onChange: (value: Required<Stretch>) => void }) {
  const open = signal(false);
  const days = signal<[string | null, string | null]>([null, null]);
  const from = signal("00:00");
  const to = signal("23:59");
  const start = () => {
    const { since, until = Date.now() } = props.value ?? { since: new Date().setHours(0, 0, 0, 0), until: new Date().setHours(24, 0, 0, 0) };
    batch(() => { days.set([dayOf(since), dayOf(until - 1)]); from.set(timeOf(since)); to.set(timeOf(until - 1)); open.set(true); });
  };
  /** 只点了一天，就是那一天。 */
  const picked = () => { const [first, last] = days(); return first ? { since: momentOf(first, from()), until: momentOf(last ?? first, to()) + MINUTE } : null; };
  const problem = () => { const now = picked(); return !now ? t("ui.pick_date") : now.until <= now.since ? t("ui.end_before_start") : ""; };
  const apply = () => { const now = picked(); if (!now || problem()) return; open.set(false); props.onChange(now); };
  const line = (label: string, day: () => string | null, time: typeof from) => (
    <View class="h-8 flex-row items-center gap-2">
      <Text class="w-10 text-xs text-muted-foreground">{label}</Text>
      <Text class="flex-1 text-sm tabular-nums text-popover-foreground">{day() ?? "–"}</Text>
      <TimeField value={time()} onChange={({ value }) => time.set(value)} accessibilityLabel={label} class={`flex-row items-center border border-input bg-card ${SIZE.field}`}
        segmentClass={`rounded-sm px-0.5 text-sm tabular-nums text-foreground focus:bg-primary focus:text-primary-foreground ${WASH}`} separatorClass="text-sm text-muted-foreground" />
    </View>
  );
  return (
    <DatePicker range value={days()} open={open()} firstDayOfWeek={1} presentation="popover" align="end" offset={5} margin={8} accessibilityLabel={t("ui.custom_range")}
      onOpenChange={(event) => { if (event.open) start(); else if (event.reason !== "select") open.set(false); }}
      onChange={({ value }) => { if (Array.isArray(value)) days.set(value); }} onChangeStart={({ value }) => { if (Array.isArray(value)) days.set(value); }}
      popupClass={`p-3 ${POPUP}`} popupStartingClass={POPUP_START} popupEndingClass={POPUP_END}
      calendarClass="w-63" headerClass="flex-row pb-1" bodyClass="flex-row" monthClass="flex-1" rowClass="flex-row"
      previousAccessibilityLabel={t("ui.month_prev")} nextAccessibilityLabel={t("ui.month_next")} renderItem={item}
      itemClass={`group h-8 flex-1 items-center justify-center rounded-md hover:opacity-70 disabled:opacity-50 data-range-middle:bg-brand-soft data-range-preview-middle:bg-brand-soft data-range-start:bg-primary data-range-end:bg-primary data-range-preview-start:bg-primary ${RING}`}
      footer={
        <View class="mt-2 gap-2 border-t border-line pt-2">
          {line(t("ui.start"), () => days()[0], from)}
          {line(t("ui.end"), () => days()[1] ?? days()[0], to)}
          <If when={problem()}><Text role="alert" class="text-xs text-destructive">{problem()}</Text></If>
          <View class="flex-row justify-end gap-2"><Button size="sm" text={t("common.cancel")} onPress={() => open.set(false)} /><Button size="sm" variant="primary" text={t("ui.apply")} disabled={!!problem()} onPress={apply} /></View>
        </View>
      }
      trigger={
        <View accessibilityLabel={`${t("ui.custom_range")} ${props.value ? props.text : ""}`.trim()} class={`${SEGMENT} ${props.value ? "bg-segment shadow-xs" : ""} ${WASH} ${RING}`}>
          <Text class={`text-sm tabular-nums ${props.value ? "font-semibold text-foreground" : "text-muted-foreground group-hover:text-foreground"}`}>{props.text}</Text>
        </View>
      }
    />
  );
}
