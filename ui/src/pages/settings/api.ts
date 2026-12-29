import { signal } from "nsh";
import { t } from "nsh/i18n";
import { type Backup, call, configureServer, type DiskUsage, Failure, type Phone, type SettingsState, type StoragePart, type Update, why } from "../../api";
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
  } catch (error) {
    problem.set(why(error));
    if (state()) complain(error);
  }
}

/** 改设置立即生效。失败时重读，界面自然回到原样。 */
export async function save(set: Record<string, unknown>, undo?: Record<string, unknown>, done = t("common.saved")) {
  const now = state();
  if (!now) return false;
  try {
    const answer = await configureServer(now.revision, set);
    await load();
    toast({ text: answer.restart_required ? t("settings.after_restart", { done }) : done, undo: undo && (() => void save(undo, undefined, t("common.undone"))) });
    return true;
  } catch (error) {
    complain(error);
    await load();
    return false;
  }
}

/** 存一项，能撤销。 */
export const put = (path: string, next: unknown, before: unknown) => save({ [path]: next }, { [path]: before });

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
