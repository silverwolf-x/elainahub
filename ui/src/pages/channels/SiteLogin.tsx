import { t } from "nsh/i18n";
import { signal, View } from "nsh";
import { Failure, loginSite, say, type Site, type SiteListing, type Skipped, type Synced, syncSite, why } from "../../api";
import { go } from "../../shell/routes";
import * as T from "../../text";
import { Button, complain, Dialog, Field, Label, Segmented, TextField, toast } from "../../ui";
import { ratioText } from "./cells";
import { importing, Progress, reload, watch } from "./Importing";
import { accountById, busy, load, run } from "./state";

// ---- 添加分组的入口
/** 先填好的地址。 */
export const filled = signal("");
/** 交给一个站点添加页的东西，取走就没了：刚才没读到完整密钥，直接给粘贴框；刚列过的那份带过去，不用再读。里面没有填过的密码和密钥。 */
let handed: { id: number; listed?: SiteListing } | null = null;
export const take = (id: number) => { const got = handed?.id === id ? handed : null; if (got) handed = null; return got; };
/** 给一个站点添加分组，全站只走这里：登录过的去它的添加页，粘贴来的去粘贴。返回和取消都要回站点页，所以先到站点页。 */
export function pick(site: Pick<Site, "id" | "base_url" | "can_sync">, paste = false, listed?: SiteListing) {
  handed = paste ? { id: site.id, listed } : null;
  if (!site.can_sync) {
    filled.set(site.base_url);
    return go("channels", "new", "site");
  }
  go("channels", String(site.id));
  setTimeout(() => go("channels", String(site.id), "add"));
}

// ---- 导入、同步、登录的结果。全好了只弹一句，有要用户接着做的才开对话框
interface Told { site: { id: number; name: string; url: string; logged: boolean }; lines: string[]; paste: { name: string; group: string }[]; unpicked: { name: string; group: string }[]; left: Skipped[]; open: boolean }
const told = signal<Told | null>(null);
/** 站点不让读明文的，不管在哪个名单里，都是去站点复制再粘贴。groupOf 给没写分组的补上。 */
export function tell(site: Told["site"], lines: string[], got: { need_paste?: Told["paste"]; unpicked?: Told["unpicked"]; skipped: Skipped[] }, tone: "green" | "red" | "default" = "default", groupOf?: (name: string) => string) {
  const refused = got.skipped.filter((one) => one.why.key === "site.key_session");
  const paste = [...(got.need_paste ?? []), ...refused.map(({ name }) => ({ name, group: groupOf?.(name) ?? "" }))];
  const left = got.skipped.filter((one) => one.why.key !== "site.key_session");
  const unpicked = got.unpicked ?? [];
  if (paste.length || left.length || unpicked.length) told.set({ site, lines, paste, unpicked, left, open: true });
  else toast({ text: lines.join("\n"), tone });
}
/** 对话框和提示条里的名单只写前几个和总数：站点上的分组和密钥能有几百个。 */
const FEW = 5;
export const few = (names: string[]) => (names.length > FEW ? t("channels.site_few", { names: T.list(names.slice(0, FEW)), n: names.length }) : T.list(names));
/** 过一会儿再同步就能好的。 */
const LATER = ["site.key_limited", "site.key_refused", "site.key_unread"];
/** 原因一样的合成一条。O(条数)。 */
function reasons(list: Skipped[]) {
  const out = new Map<string, { text: string; later: boolean; names: string[] }>();
  for (const { name, why } of list) { const text = say(why); const one = out.get(text); if (one) one.names.push(name); else out.set(text, { text, later: LATER.includes(why.key), names: [name] }); }
  return [...out.values()];
}
function Outcome() {
  const now = () => told();
  const close = () => told.update((one) => one && { ...one, open: false });
  const site = () => now()?.site;
  const add = () => { const { id, url, logged } = site()!; close(); pick({ id, base_url: url, can_sync: logged }, !!told()?.paste.length); };
  return (
    <Dialog open={!!now()?.open} onClose={close} title={t(now()?.paste.length || now()?.left.length ? "channels.site_unfinished" : "channels.site_result")} note={site()?.name} footer={<Button text={t("channels.got_it")} onPress={close} />}>
      <Each of={now()?.lines ?? []} key={(_, at) => at}>{(line) => <Label wrap text={line()} />}</Each>
      <If when={now()?.paste.length}>
        {(n) => (
          <View class="gap-2">
            <View class="flex-row items-center gap-3"><Label strong grow text={t("channels.site_need_paste", { n: n() })} /><Button variant="primary" icon="plus" text={t("channels.add_group")} onPress={add} /></View>
            <Label size="xs" tone="muted" wrap text={t("channels.site_need_paste_note")} />
            <View class="overflow-hidden rounded-lg border border-border">
              <Each of={now()!.paste.slice(0, FEW)} key={(_, at) => at}>{(one) => <View class="flex-row items-center gap-3 border-b border-line px-3 py-1.5"><View class="min-w-0 flex-1"><Label text={one().name} tip={one().name} /></View><View class="min-w-0 max-w-1/2"><Label size="xs" tone="muted" text={one().group} tip={one().group} /></View></View>}</Each>
              <If when={now()!.paste.length > FEW}><View class="px-3 py-1.5"><Label size="xs" tone="muted" text={t("channels.site_more", { n: now()!.paste.length - FEW })} /></View></If>
            </View>
          </View>
        )}
      </If>
      <If when={now()?.unpicked.length}>
        {(n) => (
          <View class="gap-1">
            <View class="flex-row items-center gap-3"><Label wrap grow text={t("channels.site_unpicked", { n: n() })} /><Button size="sm" icon="plus" text={t("channels.add_group")} onPress={add} /></View>
            <Label size="xs" tone="muted" wrap text={few(now()!.unpicked.map((one) => `${one.group} · ${one.name}`))} />
          </View>
        )}
      </If>
      <Each of={reasons(now()?.left ?? [])} key={(one) => one.text}>
        {(one) => (
          <View class="gap-1">
            <View class="flex-row items-center gap-3"><Label wrap grow tone="red" text={one().text} /><If when={one().later && site()?.logged}><Button size="sm" icon="refresh" text={t("channels.site_sync")} onPress={() => { const { id, name, url } = site()!; close(); void sync({ id, name, base_url: url }); }} /></If></View>
            <Label size="xs" tone="muted" wrap text={few(one().names)} />
          </View>
        )}
      </Each>
    </Dialog>
  );
}

/** 站点和本地各改了什么，一项一行。 */
export function changed(got: Omit<Synced, "need_paste" | "skipped">) {
  const account = (one: { id: number; label: string }) => T.accountName(accountById().get(one.id)?.account ?? one);
  return [
    got.linked.length && t("channels.site_linked", { n: got.linked.length, names: few(got.linked.map((one) => `${one.group} · ${account(one)}`)) }),
    got.added.length && t("channels.site_added", { names: few(got.added.map((one) => `${one.group} · ${one.name}`)) }),
    got.moved.length && t("channels.site_moved", { list: few(got.moved.map((one) => `${account(one)} ${one.from} → ${one.to}`)) }),
    got.restored_groups.length && t("channels.site_groups_on", { names: few(got.restored_groups) }),
    got.restored.length && t("channels.site_keys_on", { names: few(got.restored.map((one) => `${one.channel} · ${account(one)}`)) }),
    got.removed.length && t("channels.site_removed", { names: few(got.removed) }),
    got.ratios.length && t("channels.site_ratios", { list: few(got.ratios.map((one) => `${one.group} ${ratioText(one.from)} → ${ratioText(one.to)}`)) }),
    got.groups.length && t("channels.site_groups_off", { names: few(got.groups) }),
    got.accounts.length && t("channels.site_keys_off", { names: few(got.accounts.map((one) => `${one.channel} · ${account(one)}`)) }),
    got.kept.length && t("channels.site_kept", { names: few(got.kept) }),
    got.keyless.length && t("channels.site_keyless_named", { names: few(got.keyless) }),
  ].filter((one): one is string => !!one);
}
export const sync = (site: Pick<Site, "id" | "name" | "base_url">) => run(`site${site.id}`, async () => {
  const got = await syncSite(site.id);
  await load();
  const lines = changed(got);
  tell({ id: site.id, name: site.name, url: site.base_url, logged: true }, lines.length ? lines : [t("channels.site_same")], got);
});

// ---- 登录站点：粘贴密钥来的补登录，登录失效的重新登录。编号、设置和先后都不变
const signing = signal<{ site: Site; open: boolean } | null>(null);
export const signIn = (site: Site) => signing.set({ site, open: true });
/** 没登录过，或者登录失效了。看原因码，不看原话。 */
export const needsLogin = (site: Site) => site.why.balance === "site.no_login" || site.why.balance === "site.login_expired";
/** 站点现在该做的一步：要登录的是登录，其余是同步。两个按钮在同一处。 */
export const SiteStep = (props: { site: Site }) => (
  <If when={needsLogin(props.site)} else={<Button size="sm" text={t("channels.site_sync")} tip={t("channels.site_sync_tip")} busy={busy()[`site${props.site.id}`]} disabled={!!importing()} onPress={() => void sync(props.site)} />}>
    <Button size="sm" text={t("channels.site_login")} onPress={() => signIn(props.site)} />
  </If>
);
/** 用户名密码走不通，要换成访问令牌的。 */
const NEEDS_TOKEN = ["site.captcha", "site.two_factor", "site.no_token"];
/** 用访问令牌登录要填的两格，导入站点那页也用。kind 已经知道是 sub2api 就不问用户 ID。 */
export function TokenFields(props: { kind: Site["kind"]; userId: string; onUserId: (text: string) => void; secret: string; onSecret: (text: string) => void; onSubmit: () => void }) {
  return (
    <>
      <If when={props.kind !== "sub2api"}><Field label={t("channels.site_user_id")} help={t("channels.site_user_id_help")}><TextField label={t("channels.site_user_id")} value={props.userId} onChange={props.onUserId} onSubmit={props.onSubmit} /></Field></If>
      <Field label={t("channels.site_token")} help={props.kind === "sub2api" ? undefined : t("channels.site_token_help")}><TextField secret label={t("channels.site_token")} value={props.secret} onChange={props.onSecret} onSubmit={props.onSubmit} /></Field>
    </>
  );
}
function SignIn() {
  const by = signal<"password" | "token">("password");
  const user = signal("");
  const secret = signal("");
  const userId = signal("");
  const fault = signal("");
  /** 是这里开始的，不是碰上了别处正在导入。 */
  const mine = signal(false);
  const site = () => signing()?.site;
  const token = () => by() === "token";
  const ready = () => !!secret().trim() && (token() ? site()?.kind !== "new_api" || /^\d+$/.test(userId().trim()) : !!user().trim());
  const close = () => { signing.update((now) => now && { ...now, open: false }); by.set("password"); for (const one of [user, secret, userId, fault]) one.set(""); };
  const submit = async () => {
    const at = site();
    if (!at || !ready() || importing()) return;
    const open = () => signing()?.open && site()?.id === at.id;
    fault.set("");
    mine.set(true);
    importing.set({ done: 0, total: 0, failed: 0 });
    void watch();
    try {
      const got = await loginSite(at.id, { user: token() ? "" : user().trim(), secret: secret().trim(), user_id: token() ? Number(userId()) || undefined : undefined });
      await load();
      if (open()) close();
      tell({ id: at.id, name: at.name, url: at.base_url, logged: true }, [t("channels.site_signed", { name: at.name }), ...changed(got)], got, "green");
    } catch (error) {
      const key = error instanceof Failure ? error.said?.key ?? "" : "";
      const text = [why(error), key === "site.unknown_kind" && t("channels.site_check_url")].filter(Boolean).join("\n");
      if (key === "error.site_missing") { close(); void load(); }
      if (!open()) toast({ text, tone: "red" });
      else if (key !== "site.importing") fault.set(text); // 别处正在导入：下面直接换成它的进度
      if (open() && NEEDS_TOKEN.includes(key)) { by.set("token"); secret.set(""); }
    } finally {
      mine.set(false);
      await reload().catch((error) => { importing.set(null); complain(error); });
    }
  };
  return (
    <Dialog open={!!signing()?.open} onClose={close} title={t("channels.site_login")} note={site()?.name}
      footer={<><Button text={t("common.cancel")} onPress={close} /><Button text={t("channels.site_login_go")} variant="primary" busy={mine()} disabled={!ready() || !!importing()} onPress={() => void submit()} /></>}>
      <If when={importing()} else={
        <>
          <Field label={t("channels.url")} help={t("channels.site_same_channel")}><TextField mono disabled label={t("channels.url")} value={site()?.base_url ?? ""} onChange={() => {}} /></Field>
          <Segmented label={t("channels.way")} value={by()} options={[{ value: "password", text: t("channels.site_password") }, { value: "token", text: t("channels.site_token") }]} onChange={(value) => { by.set(value); secret.set(""); fault.set(""); }} />
          <If when={!token()} else={<TokenFields kind={site()?.kind ?? null} userId={userId()} onUserId={userId.set} secret={secret()} onSecret={secret.set} onSubmit={() => void submit()} />}>
            <Field label={t("channels.site_user")}><TextField label={t("channels.site_user")} value={user()} onChange={user.set} onSubmit={() => void submit()} /></Field>
            <Field label={t("channels.site_password")}><TextField secret label={t("channels.site_password")} value={secret()} onChange={secret.set} onSubmit={() => void submit()} /></Field>
          </If>
          <If when={fault()}><View role="alert"><Label wrap tone="red" text={fault()} /></View></If>
        </>
      }>{(now) => <Progress now={now()} title={t(mine() ? "channels.site_logging" : "channels.site_running")} note={t("channels.site_login_stay")} />}</If>
    </Dialog>
  );
}
/** 渠道的几页共用，换页以后还要在。 */
export const SiteDialogs = () => <><SignIn /><Outcome /></>;
