import { View } from "nsh";
import { t } from "nsh/i18n";
import type { Channel, Strategy } from "../../api";
import { Field, Select } from "../../ui";
import { STRATEGY } from "./cells";
import { load, save } from "./state";

const AUTO = "auto";
const OFF = "off";

/** 渠道单独设的项。选“跟全局”就从配置里删掉这一项。 */
export function Overrides(props: { channel: Channel }) {
  // 撤销写不回空值，这里不给撤销；存完重读拿生效值。
  const set = async (name: string, value: unknown) => {
    if (await save([{ channel: props.channel.id, name, value }], t("common.saved"), false)) await load();
  };
  const follow = () => ({ value: AUTO, text: t("channels.follow_global") });
  return (
    <View class="gap-3">
      <Field row label={t("channels.pick")} help={t("channels.pick_help")}>
        <Select class="w-40" label={t("channels.pick")} value={props.channel.own_strategy ?? AUTO} options={[follow(), ...STRATEGY.map((one) => ({ value: one.value as string, text: one.text }))]} onChange={(value) => { if (value) void set("strategy", value === AUTO ? null : (value as Strategy)); }} />
      </Field>
      <Field row label={t("channels.sticky")} help={t("channels.sticky_help")}>
        <Select class="w-40" label={t("channels.sticky")} value={props.channel.own_sticky === null ? AUTO : props.channel.own_sticky ? "on" : OFF} options={[follow(), { value: "on", text: t("common.enable") }, { value: OFF, text: t("common.disable") }]} onChange={(value) => { if (value) void set("sticky", value === AUTO ? null : value === "on"); }} />
      </Field>
      <Field row label={t("channels.first_timeout")} help={t("channels.first_timeout_help")}>
        <Select class="w-40" label={t("channels.first_timeout")} value={String(props.channel.own_first_timeout ?? AUTO)} options={[follow(), ...[...new Set([30, 60, 120, 240, props.channel.own_first_timeout ?? 120])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: t("channels.seconds", { n }) }))]} onChange={(value) => { if (value) void set("first_timeout", value === AUTO ? null : Number(value)); }} />
      </Field>
      <Field row label={t("channels.stream_timeout")} help={t("channels.stream_timeout_help")}>
        <Select class="w-40" label={t("channels.stream_timeout")} value={String(props.channel.own_stream_timeout ?? AUTO)} options={[follow(), ...[...new Set([60, 180, 300, 600, 900, props.channel.own_stream_timeout ?? 180])].sort((a, b) => a - b).map((n) => ({ value: String(n), text: t("channels.seconds", { n }) }))]} onChange={(value) => { if (value) void set("stream_timeout", value === AUTO ? null : Number(value)); }} />
      </Field>
    </View>
  );
}
