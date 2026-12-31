import { computed, List, signal, View } from "nsh";
import { t } from "nsh/i18n";
import type { Channel, Protocol } from "../../api";
import { Dialog, Label, protocolPill, SearchField, Segmented, Select } from "../../ui";
import { save } from "./state";

/** 只有这几种接口能接收转换过来的联网搜索。 */
const SEARCHING: Protocol[] = ["messages", "responses", "gemini"];
export const searching = (channel: Channel) => SEARCHING.filter((id) => channel.discovery.endpoints.some((one) => one.protocol === id && one.status === "yes"));

const ROW = 40;

/** 每个上游模型能不能联网搜索：手动写的盖过自动发现的。 */
export function WebSearchDialog(props: { channel: Channel; open: boolean; onClose: () => void }) {
  const picked = signal<Protocol | null>(null);
  const word = signal("");
  const protocol = () => searching(props.channel).find((id) => id === picked()) ?? searching(props.channel)[0];
  const prefix = () => props.channel.discovery.endpoints.find((one) => one.protocol === protocol())?.prefix ?? "";
  // 写在别的地址上的记录网关不认，这里也不算。
  const written = () => { const entry = props.channel.web_search[protocol()]; return entry?.prefix === prefix() ? entry.models : {}; };
  const found = () => {
    const entry = props.channel.discovery.messages_web_search;
    // 模型列表里的声明只用于 Messages 的 API 密钥账号。
    return protocol() === "messages" && entry?.prefix === prefix() && props.channel.accounts.some((one) => one.kind === "api_key") ? entry.models : {};
  };
  // O(模型数)。
  const names = computed(() => {
    const all = new Set([...props.channel.discovery.models, ...Object.values(props.channel.aliases), ...Object.keys(written())]);
    const text = word().trim().toLowerCase();
    return [...all].filter((name) => name.toLowerCase().includes(text));
  });
  const set = (model: string, next: string) => {
    const models = { ...written() };
    if (next === "auto") delete models[model];
    else models[model] = next === "yes";
    const value = { ...props.channel.web_search, [protocol()]: { prefix: prefix(), models } };
    void save([{ channel: props.channel.id, name: "web_search", value }], t("channels.setting_saved", { name: t("channels.web_search_of", { model }) }));
  };
  const state = (model: string) => {
    const own = written()[model];
    const known = own ?? found()[model];
    if (known === undefined) return t("channels.web_search_unknown");
    return t("channels.web_search_state", {
      state: known ? t("channels.web_search_yes") : t("channels.web_search_no"),
      source: own === undefined ? t("channels.web_search_from_auto") : t("channels.web_search_from_config"),
    });
  };
  const choice = (model: string) => (written()[model] === undefined ? "auto" : written()[model] ? "yes" : "no");
  return (
    <Dialog open={props.open} onClose={props.onClose} title={t("channels.web_search")}>
      <If when={props.open}>
        <Label size="xs" wrap tone="muted" text={t("channels.web_search_note")} />
        <If when={searching(props.channel).length > 1}>
          <Segmented label={t("common.api")} value={protocol()} options={searching(props.channel).map((id) => ({ value: id, text: protocolPill(id).text }))} onChange={(next) => picked.set(next)} />
        </If>
        <If when={props.channel.discovery.models.length > 8}><SearchField label={t("channels.find_model")} placeholder={t("channels.find_model")} value={word()} onChange={word.set} /></If>
        <View style={{ height: Math.min(8, Math.max(1, names().length)) * ROW }}>
          <List each={names()} keyExtractor={(name) => name} estimatedItemSize={ROW} accessibilityLabel={t("channels.web_search")} class="flex-1">
            {(name) => (
              <View class="h-10 flex-row items-center gap-2">
                <View class="min-w-0 flex-1">
                  <Label mono text={name()} tip={name()} />
                  <Label size="xs" tone="muted" text={state(name())} />
                </View>
                <Select class="w-32" label={t("channels.web_search_of", { model: name() })} value={choice(name())}
                  options={[{ value: "auto", text: t("channels.web_search_auto") }, { value: "yes", text: t("channels.web_search_yes") }, { value: "no", text: t("channels.web_search_no") }]}
                  onChange={(next) => { if (next && next !== choice(name())) set(name(), next); }} />
              </View>
            )}
          </List>
        </View>
        <Label size="xs" wrap tone="muted" text={t("channels.web_search_unknown_note")} />
      </If>
    </Dialog>
  );
}
