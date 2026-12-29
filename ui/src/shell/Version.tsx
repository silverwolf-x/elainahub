import { Text } from "nsh";
import { version } from "../api";

/** 完整版本号，可以选中复制，没拿到之前空着占一行。stack 在窄处把提交号折到第二行。 */
export const Version = (props: { stack?: boolean; class: string }) => (
  <Text class={`text-xs tabular-nums text-muted-foreground select-text ${props.class}`}>{version() && `v${props.stack ? version().replace("+", "\n+") : version()}`}</Text>
);
