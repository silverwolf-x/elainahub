import { signal } from "nsh";
import { t } from "nsh/i18n";
import { type Backup, call, configureServer, type Check, guard, type DiskUsage, Failure, type Phone, redeem, type SettingsState, type StoragePart, type Update, why } from "../../api";
import { complain, toast } from "../../ui";

export const state = signal<SettingsState | null>(null);
export const phone = signal<Phone | null>(null);
export const update = signal<Update | null>(null);
export const disk = signal<DiskUsage | null>(null);
export const backups = signal<Backup[] | null>(null);
export const parts = signal<StoragePart[]>([]);
export const problem = signal("");

export async function load() {
  try {
    state.set(await call<SettingsState>("GET", "state"));
    problem.set("");
    const [p, u, d, b, s] = await Promise.all([call<Phone>("GET", "phone"), call<Update>("GET", "update"), call<DiskUsage>("GET", "storage"), call<{ items: Backup[] }>("GET", "config/backups"), call<{ items: StoragePart[] }>("GET", "storage/parts")]);
    phone.set(p); update.set(u); disk.set(d); backups.set(b.items); parts.set(s.items);
    if (u.step) void follow();
  } catch (error) {
    problem.set(why(error));
    if (state()) complain(error);
  }
}

/** 更新时网关关了，还没回来。 */
export const restarting = signal(false);
let following = false;
/** 每秒问一次更新到哪了，到装完或失败为止。换了版本由 followHello 重新加载页面。ticket 用来换重启后的管理口令。 */
export async function follow(ticket?: string | null) {
  if (following) return;
  following = true;
  let gone = 0;
  try {
    for (;;) {
      await new Promise<void>((done) => setTimeout(done, 1000));
      try {
        if (gone && ticket) { await redeem(ticket); ticket = null; }
        const now = await call<Update>("GET", "update");
        update.set(now);
        if (!now.step) return;
        gone = 0;
        restarting.set(false);
      } catch (error) {
        const code = error instanceof Failure ? error.code : "";
        if (code === "timeout") continue;
        // 网关停下时发出的请求可能连到了重开后的程序，旧口令不认，当场换新的。
        if (code === "forbidden" && ticket) { await redeem(ticket); ticket = null; continue; }
        if (code !== "network") throw error;
        gone ||= Date.now();
        restarting.set(true);
        if (Date.now() - gone > 120_000) throw new Error(t("settings.not_back"));
      }
    }
  } catch (error) {
    complain(error);
  } finally {
    following = false;
    restarting.set(false);
  }
}

/** 网关上现在能改的设置，撤销前后对这一份。 */
async function editable() {
  const s = await call<SettingsState>("GET", "state");
  return [
    s.language, s.listen, s.allowed_hosts, s.proxy, s.close_to_tray, s.sticky_minutes, s.quota_percent, s.retry_empty, s.retry_search,
    s.claude_adaptation, s.codex_adaptation, s.require_codex_client, s.min_codex_desktop_version, s.min_codex_cli_version,
    s.strategy, s.sticky, s.wait_timeout, s.max_body_mb, s.max_total_body_mb, s.max_tries, s.max_same_channel_retries,
    s.retry_delay_ms, s.stream_timeout, s.first_timeout, s.stream_header_after, s.stream_keepalive, s.stream_preamble_idle,
    s.stream_progress_timeout, s.storage, s.headers, s.clients.map((c) => [c.id, c.models, c.enabled]),
  ];
}

/** 改设置立即生效。失败时重读，界面自然回到原样。 */
export async function save(set: Record<string, unknown>, undo?: Record<string, unknown>, done = "", check?: Check) {
  const now = state();
  if (!now) return false;
  try {
    await check?.();
    const answer = await configureServer(now.revision, set);
    await load();
    const mine = undo && guard(editable);
    if (done) toast({ text: answer.restart_required ? t("settings.after_restart", { done }) : done, undo: mine && (() => void save(undo!, undefined, t("common.undone"), mine)) });
    return true;
  } catch (error) {
    complain(error);
    await load();
    return false;
  }
}

/** 存一项，能撤销。name 是界面上这项设置的名字。 */
export const put = (path: string, next: unknown, before: unknown, name: string) =>
  save({ [path]: next }, { [path]: before }, t(typeof next === "boolean" ? (next ? "channels.enabled_name" : "channels.disabled_name") : "channels.setting_saved", { name }));

/** 要先问一句才做的事。整页共用一个确认框。 */
export interface Ask { title: string; text: string; action: string; run: () => Promise<unknown> }
export const ask = signal<Ask | null>(null);

/** 做一件事，然后重读。 */
export async function act(work: () => Promise<unknown>, done?: string) {
  try {
    await work();
    if (done) toast(done);
  } catch (error) {
    complain(error);
  }
  await load();
}
