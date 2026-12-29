import { t } from "nsh/i18n";
import { Canvas, type CanvasRenderingContext2D, computed, type JSX, Text, token, View, type ViewRef, windowSize } from "nsh";
import { Button as Base } from "nsh/base";
import { Icon, type IconName } from "./Icon";
import { tip } from "./Tip";
import { SOLID, TEXT, type Tone, WASH } from "./tokens";

/** 一段文字，一行放不下就截断。 */
export function Label(props: { text: string; tone?: Tone; size?: "xs" | "sm" | "base"; strong?: boolean; mono?: boolean; wrap?: boolean; grow?: boolean; tip?: string }) {
  // 进行中的行每来一段进度就换一次对象；提示的字没变就不重建，不然气泡会闪。
  const hint = computed(() => props.tip);
  return <Text tooltip={tip(hint())} class={`min-w-0 tabular-nums ${props.wrap ? "" : "truncate"} ${props.grow ? "flex-1" : "shrink"} ${{ xs: "text-xs", sm: "text-sm", base: "text-base" }[props.size ?? "sm"]} ${props.strong ? "font-semibold" : ""} ${props.mono ? "font-mono" : ""} ${TEXT[props.tone ?? "default"]}`}>{props.text}</Text>;
}

/** 格子里能单独点的一小块。不占 Tab：同样的事在筛选框和抽屉里用键盘都能做。fill 是占满整格时的排法。 */
export function Tap(props: { label: string; onPress: () => void; fill?: string; children?: JSX.Element }) {
  return (
    <Base focusable={false} accessibilityLabel={props.label} tooltip={tip(props.label)} onPress={() => props.onPress()}
      class={`${props.fill ? `${props.fill} hover:bg-muted active:opacity-70` : "min-w-0 shrink flex-row items-center gap-1 rounded-sm hover:opacity-70 active:opacity-50"} ${WASH}`}>
      {props.children}
    </Base>
  );
}

/** 小图标加一点字，放在次要的一行里。没有字就只有图标。给了 shrink 的放不下时字收成省略号。 */
export function Mini(props: { icon: IconName; tip: string; text?: string; tone?: Tone; shrink?: boolean }) {
  return (
    <View accessibilityLabel={props.tip} tooltip={tip(props.tip)} class={`${props.shrink ? "min-w-0 shrink" : "shrink-0"} flex-row items-center gap-1`}>
      <Icon name={props.icon} size="sm" tone={props.tone ?? "muted"} />
      <If when={props.text}><Text class={`${props.shrink ? "min-w-0 truncate " : ""}text-right text-xs tabular-nums ${TEXT[props.tone ?? "muted"]}`}>{props.text}</Text></If>
    </View>
  );
}

/** sign 和 unit 是数字前后的小字。给了 press 整格就是一个按钮，hint 说点了去哪；note 里能点的小角标只算点它自己。 */
export interface StatItem { key: string; label: string; icon: IconName; value: string; sign?: string; unit?: string; tip?: string; tone?: Tone; note?: JSX.Element; press?: () => void; hint?: string }
/** 小折线。画面 O(点数)。 */
export function Spark(props: { values: number[] }) {
  const draw = (cx: CanvasRenderingContext2D, size: { width: number; height: number }) => {
    const values = props.values;
    if (values.length < 2) return;
    const top = Math.max(1e-9, ...values);
    cx.strokeStyle = token("muted-foreground");
    cx.lineWidth = 1.25;
    cx.beginPath();
    values.forEach((value, i) => {
      const x = (i / (values.length - 1)) * size.width;
      const y = size.height - 2 - (value / top) * (size.height - 4);
      if (i) cx.lineTo(x, y); else cx.moveTo(x, y);
    });
    cx.stroke();
  };
  return <Canvas class="h-6 w-full" draw={draw} />;
}
/** 一排大数字放几列：窄屏两列，中等三列，宽屏六列。 */
export const statColumns = () => (windowSize().width < 760 ? 2 : windowSize().width < 1100 ? 3 : 6);
/** 面积图，最后一点画一个圆点。全是 0 时是贴底的一条线。画面 O(点数)。 */
export function Area(props: { values: number[]; label: string }) {
  const draw = (cx: CanvasRenderingContext2D, { width, height }: { width: number; height: number }) => {
    const values = props.values;
    if (values.length < 2) return;
    const top = Math.max(1e-9, ...values);
    const at = (value: number, i: number) => [3 + (i / (values.length - 1)) * (width - 6), height - 2 - (value / top) * (height - 7)] as const;
    const line = () => { cx.beginPath(); values.forEach((value, i) => { const [x, y] = at(value, i); if (i) cx.lineTo(x, y); else cx.moveTo(x, y); }); };
    cx.fillStyle = cx.strokeStyle = token("brand");
    line();
    cx.lineTo(width - 3, height);
    cx.lineTo(3, height);
    cx.closePath();
    cx.globalAlpha = 0.16;
    cx.fill();
    cx.globalAlpha = 1;
    line();
    cx.lineWidth = 1.5;
    cx.stroke();
    const [x, y] = at(values.at(-1)!, values.length - 1);
    cx.beginPath();
    cx.arc(x, y, 2.5, 0, Math.PI * 2);
    cx.fill();
  };
  return <Canvas class="min-h-0 w-full flex-1" role="image" accessibilityLabel={props.label} draw={draw} />;
}
/** 一排大数字。每格一样宽、一样高，数字怎么变版面都不动：只要有一项写了 note，哪怕现在是空的，也留着那一行。里面的东西接在数字下面，占满整行。 */
export function Stats(props: { items: StatItem[]; columns: number; children?: JSX.Element }) {
  return (
    <View class="shrink-0 flex-row flex-wrap overflow-hidden rounded-lg border border-border bg-card">
      <Each of={props.items} key={(one) => one.key}>
        {(one, at) => {
          const box = () => `min-w-0 gap-0.5 py-2.5 ${props.columns > 3 ? "px-4" : "px-3"} ${at() % props.columns ? "border-l border-line" : ""} ${at() >= props.columns ? "border-t border-line" : ""}`;
          // 数字每次刷新都换一个对象；字没变就不重建提示，不然气泡会闪。
          const hint = computed(() => one().hint);
          const width = () => ({ width: `${100 / props.columns}%` as const });
          const name = () => `${t("common.pair", { name: one().label, value: `${one().sign ?? ""}${one().value}${one().unit ?? ""}` })}\n${one().hint ?? ""}`.trim();
          const inside = () => (<>
            <View class="h-4 flex-row items-center gap-1.5"><Icon name={one().icon} size="sm" tone="muted" /><Text class="truncate min-w-0 flex-1 text-xs text-muted-foreground">{one().label}</Text></View>
            <Text tooltip={tip(one().tip)} class={`truncate min-h-8 self-start text-2xl font-semibold tabular-nums ${TEXT[one().tone ?? "default"]}`}>
              <If when={one().sign}><Text class="text-base font-normal text-muted-foreground">{one().sign}</Text></If>{one().value}<If when={one().unit}><Text class="text-base font-normal text-muted-foreground">{one().unit}</Text></If>
            </Text>
            <If when={props.items.some((item) => "note" in item)}><View class="min-h-4.5 flex-row flex-wrap items-center gap-x-2">{one().note}</View></If>
          </>);
          return (
            <If when={!!one().press} else={<View class={box()} style={width()}>{inside()}</View>}>
              <Base accessibilityLabel={name()} tooltip={tip(hint())} onPress={() => one().press?.()} class={`${box()} hover:bg-accent active:bg-muted focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring ${WASH}`} style={width()}>{inside()}</Base>
            </If>
          );
        }}
      </Each>
      {props.children}
    </View>
  );
}

/** 一条分段的横条，各段按份量占宽。 */
export function Segments(props: { label: string; parts: { key: string; size: number; tone: keyof typeof SOLID }[] }) {
  return (
    <View role="image" accessibilityLabel={props.label} class="h-2 flex-row gap-0.5 overflow-hidden rounded-full bg-track">
      <Each of={props.parts} key={(one) => one.key}>{(one) => <View class={`h-full ${SOLID[one().tone]}`} style={{ flexGrow: one().size, flexBasis: 0 }} />}</Each>
    </View>
  );
}

/** 抽屉里的一段：小标题，下面是内容。tall 让最后一段也能滚到最上面。 */
export function Section(props: { title: string; note?: string; actions?: JSX.Element; tall?: number; ref?: (view: ViewRef) => void; children?: JSX.Element }) {
  return (
    <View ref={(view: ViewRef) => props.ref?.(view)} class="gap-2.5" style={props.tall ? { minHeight: props.tall } : {}}>
      <View class="min-h-8 flex-row items-center gap-2 border-b border-line">
        <Text role="header" accessibilityLevel={3} class="shrink-0 text-xs font-semibold text-muted-foreground">{props.title}</Text>
        <Text class="min-w-0 flex-1 text-xs text-muted-foreground">{props.note ?? ""}</Text>
        {props.actions}
      </View>
      {props.children}
    </View>
  );
}

export interface Change { name: string; before: string | null; after: string | null }
const kind = (one: Change) => (one.before == null ? "add" : one.after == null ? "gone" : one.before === one.after ? "same" : "changed");
const WORD = { changed: () => t("ui.changed"), add: () => t("ui.added"), gone: () => t("ui.removed"), same: () => "" };
const MARK = { changed: "edit", add: "plus", gone: "close" } as const;
const CHANGE = {
  changed: { box: "bg-warning-soft", tone: "yellow" }, add: { box: "bg-success-soft", tone: "green" },
  gone: { box: "bg-destructive-soft", tone: "red" }, same: { box: "", tone: "muted" },
} as const;
/** 两边对比：箭头左边是原来的，右边是后来的。左边空是加的，右边空是删的。 */
export function Changes(props: { title: string; note: string; list: Change[]; empty: string }) {
  const tally = () => (["changed", "add", "gone"] as const).map((one) => ({ one, word: WORD[one](), tone: CHANGE[one].tone, count: props.list.filter((item) => kind(item) === one).length })).filter((one) => one.count);
  return (
    <View class="overflow-hidden rounded-lg border border-border">
      <View class="h-8 flex-row items-center gap-2 border-b border-line bg-head px-2.5">
        <Label text={props.title} size="xs" strong /><Label text={props.note} size="xs" tone="muted" grow />
        <Each of={tally()} key={(one) => one.one}>{(one) => <Label text={`${one().count} ${one().word}`} size="xs" tone={one().tone} />}</Each>
      </View>
      <Each of={props.list} key={(one) => one.name}>
        {(one) => {
          const look = () => CHANGE[kind(one())];
          return (
            <View class={`flex-row gap-2 px-2.5 py-1 ${look().box}`}>
              <View class="h-4.5 w-4 justify-center" tooltip={tip(WORD[kind(one())]() || undefined)}><If when={kind(one()) !== "same"}><Icon name={MARK[kind(one()) as keyof typeof MARK]} size="xs" tone={look().tone} label={WORD[kind(one())]()} /></If></View>
              <View class="w-36"><Label text={one().name} size="xs" mono tone={kind(one()) === "same" ? "muted" : "default"} tip={one().name} /></View>
              <View class="min-w-0 flex-1 flex-row items-start gap-1.5">
                <If when={kind(one()) !== "same"} else={<Label text={one().after ?? ""} size="xs" mono wrap grow tone="muted" />}>
                  <If when={one().before != null}><Label text={one().before ?? ""} size="xs" mono wrap tone="muted" /></If>
                  <View class="h-4.5 justify-center"><Icon name="to" size="xs" tone={look().tone} /></View>
                  <If when={one().after != null}><Label text={one().after ?? ""} size="xs" mono wrap strong /></If>
                </If>
              </View>
            </View>
          );
        }}
      </Each>
      <If when={!props.list.length}><View class="p-2.5"><Label text={props.empty} size="xs" tone="muted" /></View></If>
    </View>
  );
}
