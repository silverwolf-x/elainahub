import { signal, Text, View, windowSize } from "nsh";
import { t } from "nsh/i18n";
import type { Channel } from "../../api";
import * as T from "../../text";
import { Icon, PressArea } from "../../ui";
import { Form } from "./Form";
import { CHANNEL, channelTarget } from "./settings";
import { live } from "./submit";

/** 宽屏分两列。 */
const COLUMNS = [CHANNEL.slice(0, 5), CHANNEL.slice(5)];

/** 渠道设置，平时收着，只写出和默认不一样的几项。 */
export function Setup(props: { channel: Channel }) {
  const open = signal(false);
  const targets = () => [channelTarget(props.channel)];
  const changes = live(CHANNEL, targets);
  const wide = () => windowSize().width >= 1180;
  const changed = () => CHANNEL.filter((one) => !one.own && one.name !== "enabled" && ![null, "", false].includes(one.read(props.channel) as null)).map((one) => one.label());
  return (
    <View class="overflow-hidden rounded-lg border border-border bg-card">
      <PressArea expanded={open()} accessibilityLabel={t("channels.how")} onPress={() => open.update((now) => !now)} class="h-12 flex-row items-center gap-2 px-4 hover:bg-accent active:bg-muted focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring">
        <Icon name="settings" tone="muted" />
        <Text class="shrink-0 text-sm font-semibold text-card-foreground">{t("channels.how")}</Text>
        <Text class="truncate min-w-0 flex-1 text-xs text-muted-foreground">{changed().length ? t("channels.changed", { names: T.list(changed()) }) : ""}</Text>
        <Icon name={open() ? "down" : "next"} size="sm" tone="muted" />
      </PressArea>
      <If when={open()}>
        <View class={`border-t border-line p-4 ${wide() ? "flex-row gap-10" : "gap-3"}`}>
          <Each of={COLUMNS}>{(settings) => <View class={wide() ? "min-w-0 flex-1 gap-3" : "gap-3"}><Form settings={settings()} targets={targets()} changes={changes} /></View>}</Each>
        </View>
      </If>
    </View>
  );
}
