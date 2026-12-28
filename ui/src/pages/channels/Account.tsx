import { t } from "nsh/i18n";
import { signal, View } from "nsh";
import { type Account, accountAction, accountSecret, type Channel, deleteAccount, say } from "../../api";
import * as T from "../../text";
import { KIND } from "../../text";
import { Button, Confirm, CopyButton, Drawer, EditField, Field, Label, Section, StateMark, Switch, TextField, toast } from "../../ui";
import { Left, nameOf, Outcome, stateOf, Window } from "./cells";
import { loginTo } from "./Login";
import { busy, load, run, save, test, tests } from "./state";

/** 开着抽屉的账号。 */
export const opened = signal<number | null>(null);

function Fact(props: { name: string; text: string; tone?: "red" }) {
  return <If when={props.text}><View class="min-h-6 flex-row items-start gap-3"><View class="w-20"><Label size="xs" tone="muted" text={props.name} /></View><Label wrap grow tone={props.tone} text={props.text} /></View></If>;
}
export function AccountDrawer(props: { channel: Channel }) {
  const asking = signal<"" | "delete" | "credit">("");
  const password = signal("");
  /** 点了“显示”才有值。 */
  const secret = signal<string | null>(null);
  let last: Account | undefined;
  // 关上的动画里还要画，留住最后那个。
  const now = () => (last = props.channel.accounts.find((one) => one.id === opened()) ?? last);
  const set = (name: string, value: unknown, text: string) => save([{ channel: props.channel.id, account: now()!.id, name, value }], text, true);
  const act = (action: "reset" | "refresh" | "usage" | "balance" | "reset-credit", text: string) => run(action, async () => { const got = await accountAction(now()!.id, action); await load(); toast(say(got.message) || text); });
  const signedIn = (one: Account) => one.kind === "codex" || one.kind === "claude";
  const close = () => { opened.set(null); password.set(""); secret.set(null); };
  const reveal = () => run("secret", async () => { secret.set(await accountSecret(now()!.id, password())); });
  const store = () => run("secret", async () => { await accountSecret(now()!.id, password(), secret()!.trim()); await load(); toast(t("channels.secret_saved")); });
  const remove = async () => {
    const one = now()!;
    if (await run("deleteAccount", () => deleteAccount(one.id))) { asking.set(""); close(); await load(); toast(t("channels.deleted", { name: nameOf(one) })); }
  };
  return (
    <>
      <Drawer open={opened() !== null && props.channel.accounts.some((one) => one.id === opened())} onClose={close} title={now() ? nameOf(now()!) : t("common.account")} note={t("channels.autosave")}
        footer={<><Button text={t("common.delete")} icon="trash" variant="danger" onPress={() => asking.set("delete")} /><View class="flex-1" /><If when={now()?.kind !== "client_login"}><Button text={t("common.test")} icon="test" variant="primary" busy={!!now() && tests()[`a${now()!.id}`] === null} onPress={() => test(`a${now()!.id}`, props.channel, now())} /></If></>}>
        <If when={now()}>{(one) => (
          <>
            <Outcome result={tests()[`a${one().id}`]} />
            <Section title={t("common.status")} actions={<Switch label={t("common.enable")} text={t("common.enable")} on={one().enabled} onChange={(on) => void set("enabled", on, on ? t("common.enabled") : t("common.disabled"))} />}>
              <View class="flex-row items-center gap-2"><StateMark icon={stateOf(one()).icon} tone={stateOf(one()).tone} text={stateOf(one()).text} /><Label grow tone="muted" wrap text={stateOf(one()).note} />
                <If when={["cooling", "restricted", "needs_login"].includes(one().status.state) || one().limited.length}><Button size="sm" text={t("channels.retry_now")} busy={busy().reset} onPress={() => act("reset", t("channels.usable_again"))} /></If></View>
              <Fact name={t("channels.kind")} text={[KIND[one().kind], one().plan].filter(Boolean).join(" · ")} /><Fact name={t("channels.email")} text={one().email} />
              <Fact name={t("channels.last_used")} text={one().last_used_ms > 0 ? T.ago(one().last_used_ms) : t("channels.never_used")} /><Fact name={t("channels.last_error")} tone="red" text={say(one().last_error)} />
            </Section>
            <If when={one().kind !== "client_login"}>
              <Section title={signedIn(one()) ? t("common.quota") : t("common.balance")} actions={<Button size="sm" variant="ghost" icon="refresh" text={t("channels.check_now")} busy={busy().usage || busy().balance} onPress={() => act(signedIn(one()) ? "usage" : "balance", t("channels.updated"))} />}>
                <Each of={one().windows} key={(window) => window.label}>{(window) => <Window reset one={window()} />}</Each>
                <If when={signedIn(one())} else={<View class="flex-row items-center gap-2"><Left balance={one().balance} int={1} /><Label size="xs" tone="muted" grow wrap text={say(one().balance?.error) || (one().balance?.checked_ms ? t("channels.checked_at", { ago: T.ago(one().balance!.checked_ms) }) : t("channels.never_checked"))} /></View>}>
                  <If when={!one().windows.length}><Label tone="muted" text={say(one().usage_error) || t("channels.never_checked")} /></If>
                  <If when={one().reset_credits?.available}>{(count) => <View class="flex-row items-center gap-2"><Label grow text={t("channels.reset_credits", { n: count() })} /><Button size="sm" text={t("channels.use_one")} busy={busy()["reset-credit"]} onPress={() => asking.set("credit")} /></View>}</If>
                </If>
              </Section>
            </If>
            <Section title={t("channels.secrets")}>
              <If when={one().kind !== "client_login"}>
                <Field label={t("channels.password")} help={t("channels.password_help")}><View class="flex-row gap-2"><TextField secret class="flex-1" label={t("channels.password")} value={password()} onChange={password.set} onSubmit={() => void reveal()} /><Button text={t("ui.show")} disabled={!password()} busy={busy().secret} onPress={reveal} /></View></Field>
                <If when={secret() !== null} else={<Label mono tone="muted" text={`••••${one().key_tail}`} />}>
                  <TextField mono multiline={signedIn(one())} label={t("channels.secrets")} value={secret() ?? ""} onChange={secret.set} />
                  <View class="flex-row items-center gap-2"><Button size="sm" text={t("common.save")} disabled={!secret()?.trim() || !password()} busy={busy().secret} onPress={store} /><CopyButton label={t("channels.copy_secret")} text={() => secret() ?? ""} /></View>
                </If>
              </If>
              <If when={signedIn(one())}>
                <Label size="xs" tone="muted" wrap text={one().token_expires_at_ms ? (one().token_expires_at_ms! > Date.now() ? t("channels.token_until", { when: T.until(one().token_expires_at_ms!) }) : t("channels.token_expired")) : t("channels.token_long")} />
                <View class="flex-row flex-wrap items-center gap-2"><Button size="sm" icon="login" text={t("channels.sign_again")} onPress={() => { const kind = one().kind as "codex" | "claude"; close(); void loginTo(props.channel.id, kind); }} /><Button size="sm" icon="refresh" text={t("channels.refresh_token")} busy={busy().refresh} onPress={() => act("refresh", t("channels.token_refreshed"))} /></View>
              </If>
              <If when={one().kind === "client_login"}><Label tone="muted" wrap text={t("channels.client_note")} /></If>
            </Section>
            <Section title={t("nav.settings")}>
              <Field row label={t("common.name")}><EditField class="w-60" label={t("common.name")} value={one().label} placeholder={nameOf(one())} onSave={(value) => void set("label", value, t("channels.name_saved"))} /></Field>
              <Field row label={t("channels.note")}><EditField class="w-60" label={t("channels.note")} value={one().note} onSave={(value) => void set("note", value, t("channels.note_saved"))} /></Field>
              <Field row label={t("common.priority")} help={t("channels.priority_help")}><EditField number class="w-28" label={t("common.priority")} value={String(one().priority)} onSave={(value) => void set("priority", Number(value), t("channels.priority_saved"))} /></Field>
              <Field row label={t("channels.concurrency")} help={t("channels.zero_unlimited")}><EditField number class="w-28" unit={t("channels.concurrency_unit")} label={t("channels.concurrency_label")} value={String(one().concurrency)} onSave={(value) => void set("concurrency", Number(value), t("channels.limit_saved"))} /></Field>
              <Field row label={t("channels.rpm")} help={t("channels.zero_unlimited")}><EditField number class="w-28" unit={t("channels.rpm_unit")} label={t("channels.rpm_label")} value={String(one().rpm)} onSave={(value) => void set("rpm", Number(value), t("channels.limit_saved"))} /></Field>
              <Field row label={t("channels.proxy")} help={t("channels.proxy_help")}><EditField mono class="w-60" label={t("channels.proxy")} placeholder={t("channels.proxy_channel")} value={one().proxy} onSave={(value) => void set("proxy", value, t("channels.proxy_saved"))} /></Field>
            </Section>
          </>
        )}</If>
      </Drawer>
      <Confirm open={asking() === "delete"} onClose={() => asking.set("")} danger busy={busy().deleteAccount} title={t("channels.delete_account")} action={t("common.delete")} text={t("channels.delete_account_text", { name: now() ? nameOf(now()!) : "" })} onConfirm={remove} />
      <Confirm open={asking() === "credit"} onClose={() => asking.set("")} title={t("channels.use_credit")} action={t("channels.use_one")} text={t("channels.use_credit_text")} onConfirm={() => { asking.set(""); void act("reset-credit", t("channels.quota_reset")); }} />
    </>
  );
}
