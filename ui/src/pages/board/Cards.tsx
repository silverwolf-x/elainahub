import { Canvas, type CanvasRenderingContext2D, type JSX, Text, token, View } from "nsh";
import { Icon, type StatItem } from "../../ui";
import { TEXT } from "../../ui/tokens";

export interface Card extends StatItem { change?: string; spark: number[] }

/** 小折线。画面 O(点数)。 */
function Spark(props: { values: number[] }) {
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

/** 和 ui 的 Stats 同样的格子，多一条折线和右上的环比。 */
export function Cards(props: { items: Card[]; columns: number }) {
  return (
    <View class="shrink-0 flex-row flex-wrap overflow-hidden rounded-lg border border-border bg-card">
      <Each of={props.items} key={(one) => one.key}>
        {(one, at) => (
          <View class={`min-w-0 gap-0.5 py-2.5 ${props.columns > 3 ? "px-4" : "px-3"} ${at() % props.columns ? "border-l border-line" : ""} ${at() >= props.columns ? "border-t border-line" : ""}`} style={{ width: `${100 / props.columns}%` }}>
            <View class="h-4.5 flex-row items-center gap-1.5">
              <Icon name={one().icon} size="sm" tone="muted" />
              <Text class="truncate min-w-0 flex-1 text-xs text-muted-foreground">{one().label}</Text>
              <Text class="text-xs tabular-nums text-muted-foreground">{one().change ?? ""}</Text>
            </View>
            <Text class={`h-7 truncate font-semibold tabular-nums text-xl ${TEXT[one().tone ?? "default"]}`}>{one().value}</Text>
            <Spark values={one().spark} />
            <View class="h-4.5 flex-row items-center gap-2 overflow-hidden">{one().note}</View>
          </View>
        )}
      </Each>
    </View>
  );
}
