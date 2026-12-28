import { View } from "nsh";
import { t } from "nsh/i18n";
import type { Channel, Protocol, Strategy } from "../../api";
import { Field, protocolPill, Select } from "../../ui";
import { STRATEGY } from "./cells";
import { load, save } from "./state";

const FACES: Protocol[] = ["chat", "responses", "messages", "gemini"];
const AUTO = "auto";
const OFF = "off";

/** 渠道单独设的项。选“跟全局”就从配置里删掉这一项。 */
export function Overrides(props: { channel: Channel }) {
  // 撤销写不回空值，这里不给撤销；存完重读拿生效值。
  const set = async (name: string, value: unknown) => {
    if (await save([{ channel: props.channel.id, name, value }], t("common.saved"), false)) await load();
  };
  const follow = () => ({ value: AUTO, text: t("channels.follow_global") });
  const chosen = (from: Protocol) => {
    const to = props.channel.convert[from];
    return to === undefined ? AUTO : (to ?? OFF);
  };
  const choose = (from: Protocol, value: string) => {
    const next: Record<string, string> = {};
    for (const id of FACES) {
      const to = id === from ? value : chosen(id);
      if (to !== AUTO) next[id] = to;
    }
    void set("convert", Object.keys(next).length ? next : null);
  };
  // Gemini 的请求转不成别的接口，只能原样。
  const targets = (from: Protocol) => [
    { value: AUTO, text: t("channels.convert_auto") },
    { value: from, text: t("channels.convert_same") },
    ...(from === "gemini" ? [] : FACES.filter((to) => to !== from).map((to) => ({ value: to as string, text: t("channels.convert_to", { name: protocolPill(to).text }) }))),
    { value: OFF, text: t("channels.convert_off") },
  ];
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
      <Each of={FACES} key={(id) => id}>
        {(id) => (
          <Field row label={t("channels.convert_of", { name: protocolPill(id()).text })} help={t("channels.convert_help")}>
            <Select class="w-40" label={t("channels.convert_of", { name: protocolPill(id()).text })} value={chosen(id())} options={targets(id())} onChange={(value) => { if (value) choose(id(), value); }} />
          </Field>
        )}
      </Each>
    </View>
  );
}
