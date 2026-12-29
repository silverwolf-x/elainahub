import { signal, View } from "nsh";
import { t } from "nsh/i18n";
import { type Channel, type Protocol, say } from "../../api";
import { Button, Dialog, EditField, Label, Pill, PROTOCOLS, protocolPill, Segmented, StateMark } from "../../ui";
import { redetect, redetectable } from "./List";
import { busy, load, save } from "./state";

type Mode = "auto" | "off" | "manual";

/** 每种接口用检测到的、关掉，还是自己写地址。 */
export function FacesDialog(props: { channel: Channel; open: boolean; onClose: () => void }) {
  /** 点了手写、还没存地址的。 */
  const writing = signal<Protocol | null>(null);
  const at = (id: Protocol) => props.channel.discovery.endpoints.find((one) => one.protocol === id);
  const mode = (id: Protocol): Mode => { const one = at(id); return writing() === id ? "manual" : !one?.manual ? "auto" : one.status === "no" ? "off" : "manual"; };
  const set = async (id: Protocol, value: string | null) => {
    writing.set(null);
    if (await save([{ channel: props.channel.id, name: `endpoints/${id}`, value }], t("channels.setting_saved", { name: protocolPill(id).text }), false)) await load();
  };
  const choose = (id: Protocol, next: Mode) => { if (next === "manual") writing.set(id); else void set(id, next === "off" ? "off" : null); };
  const look = (id: Protocol) => {
    const one = at(id);
    if (one?.status === "yes") return { text: t("channels.usable"), icon: "ok" as const, tone: "green" as const };
    if (one?.status === "no") return { text: one.manual ? t("channels.face_off") : t("channels.none"), icon: "cancel" as const, tone: "faint" as const };
    return { text: t("channels.undetected"), icon: "info" as const, tone: "muted" as const };
  };
  return (
    <Dialog open={props.open} onClose={() => { writing.set(null); props.onClose(); }} title={t("common.api")} note={t("channels.faces_note")}
      footer={<Button icon="refresh" text={t("channels.rediscover")} tip={t("channels.rediscover_tip")} disabled={!redetectable(props.channel)} busy={busy()[`detect${props.channel.id}`]} onPress={() => void redetect(props.channel)} />}>
      <Each of={PROTOCOLS} key={(id) => id}>
        {(id) => (
          <View class="gap-1.5">
            <View class="flex-row flex-wrap items-center gap-2">
              <View class="min-w-40 flex-1 flex-row items-center gap-2"><Pill {...protocolPill(id())} /><StateMark {...look(id())} tip={say(at(id())?.reason) || undefined} /></View>
              <Segmented label={protocolPill(id()).text} value={mode(id())} options={[{ value: "auto", text: t("channels.face_auto") }, { value: "off", text: t("channels.face_close") }, { value: "manual", text: t("channels.face_write") }]} onChange={(next) => choose(id(), next)} />
            </View>
            <If when={mode(id()) === "manual"} else={<If when={at(id())?.status === "yes"}><Label size="xs" mono tone="muted" text={at(id())!.prefix} tip={at(id())!.prefix} /></If>}>
              <EditField mono label={t("channels.url_of", { protocol: protocolPill(id()).text })} value={at(id())?.manual ? at(id())!.prefix : ""} placeholder={at(id())?.prefix || "https://api.example.com/v1"} onSave={(value) => void set(id(), value || null)} />
            </If>
          </View>
        )}
      </Each>
    </Dialog>
  );
}
