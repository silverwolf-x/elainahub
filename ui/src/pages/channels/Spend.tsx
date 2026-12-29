import { t } from "nsh/i18n";
import { computed, effect, signal, untracked, View } from "nsh";
import { call, type Channel, say, type Spent } from "../../api";
import * as T from "../../text";
import { Button, Card, IconButton, Label, TextField } from "../../ui";
import { Level, windowTone } from "./cells";
import { busy, load, run, save } from "./state";

/** 官方 Anthropic 渠道的 API 花费。只在打开和点刷新时查。 */
export function Spend(props: { channel: Channel }) {
  const found = signal<{ id: number; spent: Spent } | null>(null);
  const draft = signal<Record<string, string>>({});
  const id = computed(() => props.channel.id);
  const ready = computed(() => !!props.channel.spend?.has_key);
  const now = () => (found()?.id === id() ? found()!.spent : null);
  const check = () => { const channel = id(); return run(`spend${channel}`, async () => { found.set({ id: channel, spent: await call<Spent>("POST", `upstreams/${channel}/spend`) }); }); };
  effect(() => { id(); if (ready()) untracked(() => void check()); });
  const store = async (values: Record<string, unknown>) => {
    const channel = id();
    if (!(await save(Object.entries(values).map(([name, value]) => ({ channel, name, value })), t("channels.spend_saved"), false))) return;
    draft.set({});
    found.set(null);
    await load();
    if (ready()) void check();
  };
  const field = (name: string, saved: string) => draft()[name] ?? saved;
  const type = (name: string) => (value: string) => draft.update((all) => ({ ...all, [name]: value }));
  const credit = () => props.channel.spend?.credit ?? 0;
  const day = () => props.channel.spend?.credit_day ?? 0;
  const since = () => props.channel.spend?.credit_since ?? "";
  const share = () => (credit() ? (now()?.spent ?? 0) / credit() : 0);
  const about = () => (now()?.estimated ? "≈" : "");
  return (
    <Card title={t("channels.spend")} icon="cost" actions={<If when={ready()}><IconButton icon="refresh" label={t("channels.check_now")} busy={busy()[`spend${id()}`]} onPress={() => void check()} /></If>}>
      <View class="gap-2">
        <If when={ready()} else={
          <View class="flex-row items-center gap-2">
            <TextField class="min-w-0 flex-1" mono secret label={t("channels.spend_key")} placeholder="sk-ant-admin…" value={field("admin_key", "")} onChange={type("admin_key")} />
            <Button size="sm" text={t("common.save")} disabled={!field("admin_key", "").trim()} onPress={() => void store({ admin_key: field("admin_key", "").trim() })} />
          </View>
        }>
          <If when={now()}>{(spent) => (
            <View class="gap-1">
              <Label text={credit() ? t("channels.spend_of", { about: about(), spent: T.cash(spent().spent), credit: T.cash(credit()) }) : t("channels.spend_only", { about: about(), spent: T.cash(spent().spent) })} />
              <If when={credit()}><Level value={share()} tone={windowTone(share() * 1000)} /></If>
              <Label size="xs" tone="muted" wrap text={[t("channels.spend_today", { about: about(), spent: T.cash(spent().today) }), t("channels.spend_from", { date: spent().start }), spent().resets ? t("channels.spend_resets", { date: spent().resets! }) : ""].filter(Boolean).join(" · ")} />
              <If when={spent().unpriced_tokens}><Label size="xs" tone="yellow" wrap text={say(spent().price_error) || t("channels.spend_unpriced", { n: T.tokens(spent().unpriced_tokens) })} /></If>
            </View>
          )}</If>
          <View class="flex-row flex-wrap items-center gap-2">
            <Label size="xs" tone="muted" text={t("channels.api_credit")} />
            <TextField class="w-24" number label={t("channels.api_credit")} value={field("api_credit", String(credit()))} onChange={type("api_credit")} />
            <Label size="xs" tone="muted" text={t("channels.credit_day")} />
            <TextField class="w-16" number label={t("channels.credit_day")} value={field("credit_day", String(day()))} onChange={type("credit_day")} />
            <Label size="xs" tone="muted" text={t("channels.credit_since")} />
            <TextField class="w-32" label={t("channels.credit_since")} placeholder="YYYY-MM-DD" value={field("credit_since", since())} onChange={type("credit_since")} />
            <Button size="sm" text={t("common.save")} disabled={!Object.keys(draft()).length} onPress={() => void store({ api_credit: Number(field("api_credit", String(credit()))), credit_day: Number(field("credit_day", String(day()))), credit_since: field("credit_since", since()).trim() })} />
            <Button size="sm" variant="ghost" text={t("channels.spend_key_remove")} onPress={() => void store({ admin_key: "" })} />
          </View>
        </If>
      </View>
    </Card>
  );
}
