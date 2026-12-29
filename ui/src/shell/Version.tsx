import { Text, View } from "nsh";
import { version } from "../api";

const SMALL = "text-xs tabular-nums text-muted-foreground";

/** 完整版本号，可以选中复制。stack 在窄处把提交号放到第二行。 */
export function Version(props: { stack?: boolean; class?: string }) {
  const lines = () => (props.stack ? version().split("+") : [version()]);
  return (
    <View class={props.class}>
      <If when={version()}>
        <Text selectable class={SMALL}>{`v${lines()[0]}`}</Text>
        <If when={lines()[1]}><Text selectable class={SMALL}>{lines()[1]}</Text></If>
      </If>
    </View>
  );
}
