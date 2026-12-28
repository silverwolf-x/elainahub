import { signal } from "nsh";
import { call, configureServer, Failure } from "../../api";
import { toast } from "../../ui";

export interface Client { id: string; models: string[]; enabled: boolean; role: "inference" | "detector"; key_tail: string; usable: boolean }
export interface State {
  version: string; revision: number; listen: string; address: string; allowed_hosts: string[]; proxy: string; close_to_tray: boolean;
  storage: { detail_days: number; finding_days: number; max_mb: number }; data_dir: string; clients: Client[];
}
export interface Phone { key: string | null; addresses: string[]; error: string }
export interface Update { channel: "release" | "prerelease"; auto: boolean; current: string; latest: string | null; newer: boolean; notes: string | null; url: string | null; checked_ms: number | null; installed: boolean; error: string | null }
export interface Disk { disk_bytes: number; limit_bytes: number; oldest_ms: number; error: string }
export interface Backup { n: number; bytes: number }

export const state = signal<State | null>(null);
export const phone = signal<Phone | null>(null);
export const update = signal<Update | null>(null);
export const disk = signal<Disk | null>(null);
export const backups = signal<Backup[] | null>(null);
export const problem = signal("");

export const why = (error: unknown) => (error instanceof Failure ? error.message : String(error));
export const complain = (error: unknown) => toast({ text: why(error), tone: "red" });

export async function load() {
  try {
    state.set(await call<State>("GET", "state"));
    problem.set("");
    const [p, u, d, b] = await Promise.all([call<Phone>("GET", "phone"), call<Update>("GET", "update"), call<Disk>("GET", "storage"), call<{ items: Backup[] }>("GET", "config/backups")]);
    phone.set(p); update.set(u); disk.set(d); backups.set(b.items);
  } catch (error) {
    problem.set(why(error));
    if (state()) complain(error);
  }
}

/** 改设置立即生效。失败时重读，界面自然回到原样。 */
export async function save(set: Record<string, unknown>, undo?: Record<string, unknown>, done = "已保存") {
  const now = state();
  if (!now) return false;
  try {
    const answer = await configureServer(now.revision, set);
    await load();
    toast({ text: answer.restart_required ? done + "，重启 elainahub 后生效" : done, undo: undo && (() => void save(undo, undefined, "已撤销")) });
    return true;
  } catch (error) {
    complain(error);
    await load();
    return false;
  }
}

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
