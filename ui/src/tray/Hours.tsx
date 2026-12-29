// 今天每小时的请求数，画成一条连续的线，下面一句话。指到哪个小时，那句话就换成那个小时的数，不弹框。
import { Canvas, type CanvasRenderingContext2D, signal, token, View } from "nsh";
import { Button as Base } from "nsh/base";
import { t } from "nsh/i18n";
import { type Sum, tokensOf } from "../pages/board/data";
import { HOUR, shift } from "../span";
import * as T from "../text";
import { Label } from "../ui";
import { RING } from "../ui/tokens";

/** 单调插值在每一点的斜率：遇到峰谷和平段是 0，曲线不会高过或低过两头的数。 */
function slopes(values: number[]) {
  return values.map((value, i) => {
    const before = i ? value - values[i - 1] : 0;
    const after = i < values.length - 1 ? values[i + 1] - value : 0;
    return before * after > 0 ? (2 * before * after) / (before + after) : 0;
  });
}

/** list 从 from（今天零点）起一小时一个，最后一个是现在这一小时。时间和画面都是 O(小时数)。 */
export function Hours(props: { from: number; list: Sum[]; onHour: (at: number) => void }) {
  const picked = signal<number | null>(null);
  let width = 1;
  /** 夏令时那两天是 23 或 25 小时。 */
  const slots = () => (shift(props.from, 1) - props.from) / HOUR;
  const last = () => props.list.length - 1;
  const at = () => { const now = picked(); return now === null ? null : Math.min(now, last()); };
  const pick = (hour: number) => picked.set(Math.max(0, Math.min(last(), hour)));
  const name = (hour: number) => { const start = props.from + hour * HOUR; return `${T.clock(start).slice(0, 5)}–${T.clock(start + HOUR).slice(0, 5)}`; };
  const facts = (hour: number) => {
    const one = props.list[hour];
    return [
      { key: "time", text: name(hour), tone: "muted" as const },
      { key: "count", text: t("panel.requests_n", { n: T.count(one.requests) }), tone: "default" as const },
      ...(one.errors ? [{ key: "failed", text: t("panel.failed_n", { n: T.count(one.errors) }), tone: "red" as const }] : []),
      { key: "cost", text: T.money(one.cost), tone: "default" as const },
      { key: "tokens", text: `${T.tokens(tokensOf(one))} ${t("common.tokens")}`, tone: "default" as const },
    ];
  };
  const busiest = () => {
    const counts = props.list.map((one) => one.requests);
    const peak = Math.max(...counts);
    return peak ? t("panel.busiest", { time: name(counts.indexOf(peak)), n: T.count(peak) }) : t("board.empty");
  };
  const said = () => { const hour = at(); return hour === null ? busiest() : facts(hour).map((one) => one.text).join(" "); };

  const draw = (cx: CanvasRenderingContext2D, size: { width: number; height: number }) => {
    const values = props.list.map((one) => one.requests);
    const top = Math.max(...values);
    const floor = size.height - 3;
    const step = size.width / slots();
    const x = (hour: number) => (hour + 0.5) * step;
    const y = (value: number) => floor - (value / Math.max(1, top)) * (size.height - 7);
    const dot = (hour: number, color: string) => { cx.beginPath(); cx.arc(x(hour), y(values[hour]), 2.5, 0, Math.PI * 2); cx.fillStyle = color; cx.fill(); };
    cx.lineWidth = 1;
    cx.strokeStyle = token("border");
    cx.beginPath();
    cx.moveTo(0, floor);
    cx.lineTo(size.width, floor);
    cx.stroke();
    if (top) {
      const slope = slopes(values);
      const line = () => {
        cx.beginPath();
        cx.moveTo(x(0), y(values[0]));
        for (let i = 1; i < values.length; i++) cx.bezierCurveTo(x(i - 1) + step / 3, y(values[i - 1] + slope[i - 1] / 3), x(i) - step / 3, y(values[i] - slope[i] / 3), x(i), y(values[i]));
      };
      const brand = token("brand").slice(0, 7);
      const wash = cx.createLinearGradient(0, 0, 0, floor);
      wash.addColorStop(0, `${brand}38`);
      wash.addColorStop(1, `${brand}00`);
      line();
      cx.lineTo(x(last()), floor);
      cx.lineTo(x(0), floor);
      cx.closePath();
      cx.fillStyle = wash;
      cx.fill();
      // 贴着底的那几段没有请求，淡成底线的颜色。
      const ink = cx.createLinearGradient(0, floor - 4, 0, floor);
      ink.addColorStop(0, brand);
      ink.addColorStop(1, token("border"));
      line();
      cx.lineWidth = 1.5;
      cx.strokeStyle = ink;
      cx.stroke();
    }
    const hour = at();
    if (hour !== null) {
      cx.lineWidth = 1;
      cx.strokeStyle = token("faint");
      cx.beginPath();
      cx.moveTo(x(hour), 0);
      cx.lineTo(x(hour), floor);
      cx.stroke();
      dot(hour, token("brand"));
    }
    dot(last(), token(top ? "brand" : "faint"));
  };

  return (
    <View class="shrink-0 gap-1 px-4" onKeyDown={({ key }) => {
      const now = at() ?? last();
      if (key === "ArrowLeft") pick(now - 1); else if (key === "ArrowRight") pick(now + 1); else if (key === "Home") pick(0); else if (key === "End") pick(last());
    }}>
      <Base role="link" accessibilityLabel={`${t("panel.hours")} ${said()}`} onPress={() => props.onHour(props.from + (at() ?? last()) * HOUR)} onLayout={({ bounds }) => (width = bounds.size.width)}
        onMouseMove={({ position }) => pick(Math.floor((position.x / width) * slots()))} onMouseLeave={() => picked.set(null)} onFocusIn={() => { if (picked() === null) pick(last()); }} onFocusOut={() => picked.set(null)} class={`rounded-sm ${RING}`}>
        <Canvas class="h-9 w-full" draw={draw} />
      </Base>
      <View accessibilityLiveRegion="polite" class="h-4 flex-row justify-between gap-2">
        <If when={at() !== null} else={<><Label size="xs" tone="muted" text="00:00" /><Label size="xs" tone="muted" text={busiest()} /><Label size="xs" tone="muted" text="24:00" /></>}>
          <Each of={facts(at() ?? last())} key={(one) => one.key}>{(one) => <Label size="xs" tone={one().tone} text={one().text} />}</Each>
        </If>
      </View>
    </View>
  );
}
