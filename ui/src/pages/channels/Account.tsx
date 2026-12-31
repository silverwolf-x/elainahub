import { t } from "nsh/i18n";
import { signal, View } from "nsh";
import { type Account, accountAction, accountSecret, type Channel, say } from "../../api";
import { Jump } from "../../shell/Jump";
import { FAILURES, toRequests } from "../../shell/routes";
import * as T from "../../text";
import { KIND } from "../../text";
import { Button, Confirm, CopyButton, Drawer, Label, type MenuOption, Pill, Section, StateMark, TextField, toast } from "../../ui";
import { AccountGuard, Left, PrintLine, ratioText, sharingSite, stateOf, Windows } from "./cells";
import { Form } from "./Form";
import { Headers } from "./Headers";
import { loginTo } from "./Login";
import { ACCOUNT, accountTarget } from "./settings";
import { busy, groupOf, load, prints, removeAccounts, run } from "./state";
import { live } from "./submit";
import { keyOf, test, testing } from "./test";

/** 开着抽屉的账号。 */
export const opened = signal<number | null>(null);

export const signedIn = (one: Account) => one.kind === "codex" || one.kind === "claude";
/** claude setup-token 生成的长期令牌，没有刷新令牌。后端只给这一种账号写这个套餐名。 */
const longLived = (one: Account) => one.plan === "setup-token";
export const canRefresh = (one: Account) => signedIn(one) && !longLived(one);
/** 能让它马上再试一次的：在冷却、被禁用、登录失效，或者部分模型受限。 */
export const recoverable = (one: Account) => ["cooling", "restricted", "needs_login"].includes(one.status.state) || one.limited.length > 0;
type Action = "reset" | "refresh" | "quota" | "reset-credit";
/** 对一个账号做一件事。转圈按账号记，别的行不跟着转。 */
export const act = (one: Account, action: Action, text: string) => run(action + one.id, async () => { const got = await accountAction(one.id, action); await load(); toast(say(got.message) || text); });
export const retry = (one: Account) => act(one, "reset", t("channels.usable_again"));
export const refreshToken = (one: Account) => act(one, "refresh", t("channels.token_refreshed"));
export const checkQuota = (one: Account) => act(one, "quota", t("channels.refreshed"));
/** 查限额的账号没有窗口可画时，为什么。short 写在表格里，full 是全文。 */
export function noLimits(one: Account): { short: string; full: string; tone: "muted" | "yellow" } {
  if (one.usage_error?.key === "login.key_no_limits") return { short: t("channels.key_no_limits"), full: say(one.usage_error), tone: "muted" };
  if (one.usage_error) return { short: say(one.usage_error), full: say(one.usage_error), tone: "yellow" };
  const text = one.usage_checked_ms ? t("channels.no_limits") : t("channels.never_checked");
  return { short: text, full: text, tone: "muted" };
}
export const signAgain = (channel: Channel, one: Account) => void loginTo(channel.id, one.kind as "codex" | "claude");

/** 账号的更多菜单，渠道列表和账号表共用。extra 是只有账号表才有的几项。 */
export const accountMenu = (channel: Channel, one: Account, extra: MenuOption[] = []): (MenuOption | null)[] => [
  ...extra,
  { text: t("channels.see_account_requests"), icon: "requests", onSelect: () => toRequests({ account: String(one.id) }) },
  ...(one.kind === "client_login" ? [] : [{ text: t("channels.check_quota"), icon: "quota", onSelect: () => void checkQuota(one) } satisfies MenuOption]),
  ...(canRefresh(one) ? [{ text: t("channels.refresh_token"), icon: "refresh", onSelect: () => void refreshToken(one) } satisfies MenuOption] : []),
  ...(signedIn(one) ? [{ text: t("channels.sign_again"), icon: "login", onSelect: () => signAgain(channel, one) } satisfies MenuOption] : []),
  ...(recoverable(one) ? [{ text: t("channels.retry_now"), icon: "undo", onSelect: () => void retry(one) } satisfies MenuOption] : []),
  null,
  { text: t("common.delete"), icon: "trash", danger: true, onSelect: () => removeAccounts(channel.id, [{ id: one.id, name: T.accountName(one) }]) },
];

/** 一行：名字和值。给了 see 就能点，关上抽屉去看对应的请求。 */
function Fact(props: { name: string; text: string; tag?: string; tone?: "red"; see?: { label: string; query: Record<string, string>; before: () => void } }) {
  return (
    <If when={props.text}>
      <View class="min-h-6 flex-row items-start gap-3">
        <View class="w-20"><Label size="xs" tone="muted" text={props.name} /></View>
        <If when={props.see} else={<If when={props.tag} else={<Label wrap grow tone={props.tone} text={props.text} />}>{(tag) => <View class="min-w-0 flex-1 flex-row items-center gap-1.5"><Label text={props.text} /><Pill text={tag()} /></View>}</If>}>{(see) => <Jump {...see()}><Label wrap tone={props.tone} text={props.text} tip={see().label} /></Jump>}</If>
      </View>
    </If>
  );
}
export function AccountDrawer(props: { channel: Channel }) {
  const asking = signal(false);
  /** 点了“显示”才有值。 */
  const secret = signal<string | null>(null);
  let last: Account | undefined;
  // 关上的动画里还要画，留住最后那个。
  const now = () => (last = props.channel.accounts.find((one) => one.id === opened()) ?? last);
  const targets = () => { const one = now(); return one ? [accountTarget(props.channel.id, one)] : []; };
  const changes = live(ACCOUNT, targets);
  const close = () => { opened.set(null); secret.set(null); };
  const reveal = () => run("secret", async () => { secret.set(await accountSecret(now()!.id)); });
  const store = () => run("secret", async () => { await accountSecret(now()!.id, secret()!.trim()); await load(); toast(t("channels.secret_saved", { name: T.accountName(now()!) })); });
  const remove = () => { const one = now()!; close(); removeAccounts(props.channel.id, [{ id: one.id, name: T.accountName(one) }]); };
  return (
    <>
      <Drawer open={opened() !== null && props.channel.accounts.some((one) => one.id === opened())} onClose={close} title={now() ? T.accountName(now()!) : t("common.account")} note={t("channels.autosave")}
        footer={<><Button text={t("common.delete")} icon="trash" variant="danger" onPress={remove} /><View class="flex-1" /><If when={now()?.kind === "client_login" ? undefined : now()}>{(one) => <Button icon="test" text={t("common.test")} tip={t("channels.test_tip")} busy={testing(keyOf(props.channel.id, one().id))} onPress={() => void test(props.channel, one())} />}</If></>}>
        <If when={now()}>{(one) => (
          <>
            <Section title={t("common.status")}>
              <View class="flex-row items-center gap-2"><StateMark icon={stateOf(one()).icon} tone={stateOf(one()).tone} text={stateOf(one()).text} /><Label grow tone="muted" wrap text={stateOf(one()).note} />
                <If when={one().status.state === "needs_login" && signedIn(one())}><Button size="sm" icon="login" text={t("channels.sign_again")} onPress={() => { const mine = one(); close(); signAgain(props.channel, mine); }} /></If>
                <If when={recoverable(one())}><Button size="sm" text={t("channels.retry_now")} busy={busy()[`reset${one().id}`]} onPress={() => void retry(one())} /></If></View>
              <Fact name={t("channels.kind")} text={KIND[one().kind]} tag={one().plan} /><Fact name={t("channels.email")} text={one().email === T.accountName(one()) ? "" : one().email} />
              <Fact name={t("channels.multiplier")} text={groupOf().get(props.channel.id)?.ratio != null ? ratioText(groupOf().get(props.channel.id)!.ratio) : one().balance?.rate != null ? `×${one().balance!.rate}` : say(one().balance?.rate_why)} />
              <Fact name={t("channels.last_used")} text={one().last_used_ms > 0 ? T.ago(one().last_used_ms) : t("channels.never_used")} see={one().last_used_ms > 0 ? { label: t("channels.see_account_requests"), query: { account: String(one().id) }, before: close } : undefined} />
              <Fact name={t("channels.last_error")} tone="red" text={say(one().last_error)} see={{ label: t("board.see_failed"), query: { account: String(one().id), ...FAILURES }, before: close }} />
            </Section>
            <If when={one().kind !== "client_login" && (one().plan_quota || sharingSite(props.channel.id) === undefined)}>
              <Section title={one().windows.length || one().plan_quota ? t("channels.quota_used") : t("common.balance")} actions={<Button size="sm" variant="ghost" icon="refresh" text={t("channels.check_now")} busy={busy()[`quota${one().id}`]} onPress={() => void checkQuota(one())} />}>
                <If when={one().windows.length}><Windows account={one()} /></If>
                <If when={one().plan_quota} else={<View class="flex-row items-center gap-2"><Left accounts={[one()]} /><Label size="xs" tone="muted" grow wrap text={say(one().balance?.error) || (one().balance?.checked_ms ? t("channels.checked_at", { ago: T.ago(one().balance!.checked_ms) }) : t("channels.never_checked"))} /></View>}>
                  <If when={!one().windows.length}><Label wrap tone={noLimits(one()).tone} text={noLimits(one()).full} /></If>
                  <If when={one().reset_credits?.available}>{(count) => <View class="flex-row items-center gap-2"><Label grow text={t("channels.reset_credits", { n: count() })} /><Button size="sm" text={t("channels.use_one")} busy={busy()[`reset-credit${one().id}`]} onPress={() => asking.set(true)} /></View>}</If>
                </If>
              </Section>
            </If>
            <Section title={t("nav.settings")}>
              <Form settings={ACCOUNT} targets={targets()} changes={changes} />
            </Section>
            <Headers channel={props.channel} account={one()} />
            <Section title={t("channels.secrets")}>
              <If when={one().kind !== "client_login"}>
                <If when={secret() !== null} else={<View class="flex-row items-center gap-2"><Label mono grow tone="muted" text={`••••${one().key_tail}`} /><Button size="sm" text={t("ui.show")} busy={busy().secret} onPress={reveal} /></View>}>
                  <TextField mono multiline={signedIn(one())} label={t("channels.secrets")} value={secret() ?? ""} onChange={secret.set} />
                  <View class="flex-row items-center gap-2"><Button size="sm" text={t("common.save")} disabled={!secret()?.trim()} busy={busy().secret} onPress={store} /><CopyButton label={t("channels.copy_secret")} text={() => secret() ?? ""} /></View>
                </If>
              </If>
              <If when={signedIn(one())}>
                <If when={one().status.state !== "needs_login"}><Label size="xs" tone="muted" wrap text={longLived(one()) ? t("channels.token_long") : !one().token_expires_at_ms ? "" : one().token_expires_at_ms! > Date.now() ? t("channels.token_until", { when: T.until(one().token_expires_at_ms!) }) : t("channels.token_expired")} /></If>
                <View class="flex-row flex-wrap items-center gap-2"><If when={one().status.state !== "needs_login"}><Button size="sm" icon="login" text={t("channels.sign_again")} onPress={() => { const mine = one(); close(); signAgain(props.channel, mine); }} /></If><If when={canRefresh(one())}><Button size="sm" icon="refresh" text={t("channels.refresh_token")} busy={busy()[`refresh${one().id}`]} onPress={() => void refreshToken(one())} /></If></View>
              </If>
              <If when={one().kind === "client_login"}><Label tone="muted" wrap text={t("channels.client_note")} /></If>
            </Section>
            <If when={one().kind !== "client_login"}><PrintLine print={prints().get(one().id)} run={keyOf(props.channel.id, one().id)} hidden={props.channel.hidden.filter((check) => check.account === one().id)} /></If>
            <AccountGuard account={one()} detail />
          </>
        )}</If>
      </Drawer>
      <Confirm open={asking()} onClose={() => asking.set(false)} title={t("channels.use_credit")} action={t("channels.use_one")} text={t("channels.use_credit_text")} onConfirm={() => { asking.set(false); void act(now()!, "reset-credit", t("channels.quota_reset")); }} />
    </>
  );
}
