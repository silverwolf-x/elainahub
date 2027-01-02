import { Text } from "nsh";
import { version } from "../api";

/** 完整版本号，可以选中复制，没拿到之前空着占一行。 */
export const Version = (props: { class: string }) => (
  <Text class={`text-xs tabular-nums text-muted-foreground select-text ${props.class}`}>{version() && `v${version()}`}</Text>
);
