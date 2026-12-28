import { Text } from "nsh";
import { Tooltip } from "nsh/base";

/** 悬停或键盘聚焦时的一句说明，交给元素的 tooltip。没有文字就没有提示。 */
export function tip(text: string | undefined) {
  if (!text) return undefined;
  return (
    <Tooltip delay={250} class="max-w-72 flex-row rounded-md bg-tip px-2.5 py-1.5 transition-opacity duration-100" startingClass="opacity-0" endingClass="opacity-0">
      <Text class="min-w-0 shrink text-xs text-tip-foreground">{text}</Text>
    </Tooltip>
  );
}
