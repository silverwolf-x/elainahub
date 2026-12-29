import { signal, Text, View, windowSize } from "nsh";
import { t } from "nsh/i18n";
import type { Channel, Strategy } from "../../api";
import * as T from "../../text";
import { EditField, Field, Icon, PressArea, Select, Switch } from "../../ui";
import { STRATEGY } from "./cells";
import { load, save } from "./state";

const AUTO = "auto";

/** 渠道设置，平时收着，只写出和默认不一样的几项。 */
export function Setup(props: { channel: Channel }) {
  const open = signal(false);
  const changed = () => [
    props.channel.own_strategy !== null && t("channels.pick"), props.channel.own_sticky !== null && t("channels.sticky"),
    props.channel.own_first_timeout !== null && t("channels.first_timeout"), props.channel.own_stream_timeout !== null && t("channels.stream_timeout"),
    props.channel.proxy && t("channels.proxy"), props.channel.allow_private && t("channels.private"),
  ].filter((one): one is string => !!one);
  return (
    <View class="overflow-hidden rounded-lg border border-border bg-card">
      <PressArea expanded={open()} accessibilityLabel={t("channels.how")} onPress={() => open.update((now) => !now)} class="h-12 flex-row items-center gap-2 px-4 hover:bg-accent active:bg-muted focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring">
        <Icon name="settings" tone="muted" />
        <Text class="shrink-0 text-sm font-semibold text-card-foreground">{t("channels.how")}</Text>
        <Text class="truncate min-w-0 flex-1 text-xs text-muted-foreground">{changed().length ? t("channels.changed", { names: T.list(changed()) }) : ""}</Text>
        <Icon name={open() ? "down" : "next"} size="sm" tone="muted" />
      </PressArea>
      <If when={open()}><Fields channel={props.channel} /></If>
    </View>
  );
}
function Fields(props: { channel: Channel }) {
  const set = (name: string, value: unknown, text: string) => save([{ channel: props.channel.id, name, value }], text);
  // 选“沿用全局”是从配置里删掉这一项。撤销写不回空值，所以不给撤销；存完重读拿生效值。
  const follow = async (name: string, value: unknown) => { if (await save([{ channel: props.channel.id, name, value }], t("common.saved"), false)) await load(); };
  const auto = () => ({ value: AUTO, text: t("channels.follow_global") });
  const time = (name: "first_timeout" | "stream_timeout", list: number[]) => {
    const own = () => props.channel[`own_${name}`];
    return (
      <Field row label={t(`channels.${name}`)} help={t(`channels.${name}_help`)}>
        <Select class="w-40" label={t(`channels.${name}`)} value={String(own() ?? AUTO)} options={[auto(), ...[...new Set([...list, own() ?? list[0]])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: t("channels.seconds", { n }) }))]} onChange={(value) => { if (value) void follow(name, value === AUTO ? null : Number(value)); }} />
      </Field>
    );
  };
  const wide = () => (windowSize().width < 760 ? "w-44" : "w-60");
  const half = () => (windowSize().width < 1180 ? "gap-3" : "min-w-0 flex-1 gap-3");
  return (
    <View class={`border-t border-line p-4 ${windowSize().width < 1180 ? "gap-3" : "flex-row gap-10"}`}>
      <View class={half()}>
        <Field row label={t("common.name")}><EditField required class={wide()} label={t("common.name")} value={props.channel.name} onSave={(value) => void set("name", value, t("channels.name_saved"))} /></Field>
        <Field row label={t("channels.url")} help={t("channels.url_help_edit")}><EditField mono class={wide()} label={t("channels.url")} value={props.channel.base_url} onSave={(value) => void set("base_url", value, t("channels.url_redetect"))} /></Field>
        <Field row label={t("channels.proxy")} help={t("channels.proxy_help_global")}><EditField mono class={wide()} label={t("channels.proxy")} placeholder={t("channels.proxy_global")} value={props.channel.proxy} onSave={(value) => void set("proxy", value, t("channels.proxy_saved"))} /></Field>
        <Field row label={t("channels.private")} help={t("channels.private_help")}><Switch label={t("channels.private")} on={props.channel.allow_private} onChange={(on) => void set("allow_private", on, on ? t("channels.private_on") : t("channels.private_off"))} /></Field>
      </View>
      <View class={half()}>
        <Field row label={t("channels.pick")} help={t("channels.pick_help")}>
          <Select class="w-40" label={t("channels.pick")} value={props.channel.own_strategy ?? AUTO} options={[auto(), ...STRATEGY.map((one) => ({ value: one.value as string, text: one.text }))]} onChange={(value) => { if (value) void follow("strategy", value === AUTO ? null : (value as Strategy)); }} />
        </Field>
        <Field row label={t("channels.sticky")} help={t("channels.sticky_help")}>
          <Select class="w-40" label={t("channels.sticky")} value={props.channel.own_sticky === null ? AUTO : props.channel.own_sticky ? "on" : "off"} options={[auto(), { value: "on", text: t("common.enable") }, { value: "off", text: t("common.disable") }]} onChange={(value) => { if (value) void follow("sticky", value === AUTO ? null : value === "on"); }} />
        </Field>
        {time("first_timeout", [30, 60, 120, 240])}
        {time("stream_timeout", [60, 180, 300, 600, 900])}
      </View>
    </View>
  );
}
