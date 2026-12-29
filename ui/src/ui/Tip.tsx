import { batch, type JSX, signal, Text, View } from "nsh";
import { Tooltip } from "nsh/base";

/** 悬停或键盘聚焦时的一句说明，交给元素的 tooltip。没有文字就没有提示。文字样式会从挂着它的元素继承，所以换行、对齐、字重在这里写死。 */
export function tip(text: string | undefined) {
  if (!text) return undefined;
  return (
    <Tooltip delay={250} class="max-w-72 rounded-md bg-tip px-2.5 py-1.5 transition-opacity duration-100" startingClass="opacity-0" endingClass="opacity-0">
      <Text class="whitespace-normal text-left text-xs font-normal text-tip-foreground">{text}</Text>
    </Tooltip>
  );
}

/** 悬停时画的一小张明细，也交给元素的 tooltip。出来时才画里面，表格有多少格都不多占。 */
export function detailTip(draw: () => JSX.Element, delay = 250) {
  const open = signal(false);
  // 收起时要等淡出完再拆，不然会先缩成一条。
  const drawn = signal(false);
  return (
    <Tooltip open={open()} delay={delay} onOpenChange={(event) => batch(() => { open.set(event.open); if (event.open) drawn.set(true); })} onClose={() => { if (!open()) drawn.set(false); }}
      class="max-w-96 rounded-lg border border-border bg-popover px-2.5 py-2 shadow-lg transition-opacity duration-100" startingClass="opacity-0" endingClass="opacity-0">
      <If when={drawn()}><View class="min-w-40 gap-0.5">{draw()}</View></If>
    </Tooltip>
  );
}
