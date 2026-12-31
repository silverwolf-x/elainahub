import { type JSX, signal, Text, View, windowSize } from "nsh";
import { t, type TranslationKey } from "nsh/i18n";
import { call, say } from "../../api";
import * as T from "../../text";
import { Button, Card, CopyButton, IconButton, Label, Segments } from "../../ui";
import { SOLID } from "../../ui/tokens";
import { act, ask, backups, disk, parts, put, save, state } from "./api";
import { Pick, Row, Typed } from "./Row";

const size = (bytes: number) => (bytes >= 1 << 30 ? (bytes / (1 << 30)).toFixed(2) + " GB" : (bytes / (1 << 20)).toFixed(1) + " MB");
const days = (n: number) => n ? t("settings.days", { n }) : t("channels.unlimited");
const DAYS = [7, 30, 90, 180, 365];
const LIMITS = [128, 512, 1024, 4096, 10240];

/** 每类东西一行。keep 是保留多久存在配置里的位置，clean 表示能单独清。 */
const KINDS: { id: string; tone: keyof typeof SOLID; clean?: boolean; keep?: { path: string; now: () => number } }[] = [
  { id: "requests", tone: "blue", clean: true, keep: { path: "/storage/detail_days", now: () => state()!.storage.detail_days } },
  { id: "headers", tone: "green", clean: true, keep: { path: "/headers/keep_days", now: () => state()!.headers.keep_days } },
  { id: "bodies", tone: "yellow" },
  { id: "findings", tone: "default", keep: { path: "/storage/finding_days", now: () => state()!.storage.finding_days } },
  { id: "logs", tone: "default", clean: true },
  { id: "prices", tone: "default", clean: true },
  { id: "images", tone: "default", clean: true, keep: { path: "/storage/image_days", now: () => state()!.storage.image_days } },
  { id: "config_backups", tone: "default" },
  { id: "backups", tone: "red", clean: true },
  { id: "free", tone: "default" },
];
const nameOf = (id: string) => t(`settings.part_${id}` as TranslationKey);
const bytesOf = (id: string) => parts().find((one) => one.kind === id)?.bytes;

/** 调小会删掉旧数据，删了回不来，先问一句。 */
function keep(path: string, title: string, unit: (n: number) => string, before: number, next: number) {
  if (next !== 0 && (before === 0 || next < before)) ask.set({ title: t("settings.shrink_of", { name: title }), text: t("settings.shrink_warn", { from: unit(before), to: unit(next) }), action: t("settings.shrink"), run: () => save({ [path]: next }, undefined, t("channels.setting_saved", { name: title })) });
  else void put(path, next, before, title);
}

function Kind(props: { id: string }) {
  const one = KINDS.find((kind) => kind.id === props.id)!;
  const clean = () => ask.set({ title: t("settings.clean_of", { name: nameOf(one.id) }), text: t(`settings.clear_${one.id}` as TranslationKey), action: t("settings.clean"), run: () => act(() => call("POST", "storage/clean/" + one.id), t("settings.cleaned")) });
  // 不分大小的一类（检测结果）算在请求记录里。
  const bytes = () => bytesOf(one.id);
  const amount = () => <Text class="text-sm tabular-nums text-muted-foreground">{bytes() == null ? "" : size(bytes()!)}</Text>;
  const narrow = () => windowSize().width < 760;
  const cell = (width: string, child: JSX.Element) => <View class={`${width} items-end`}>{child}</View>;
  return (
    <View class="min-h-11 flex-row items-center gap-3 border-t border-line px-4 py-1.5">
      <View class={`size-2 rounded-full ${bytes() == null ? "" : SOLID[one.tone]}`} />
      <View class="min-w-0 flex-1"><Label wrap text={nameOf(one.id)} /><If when={narrow() && bytes() != null}>{amount()}</If></View>
      <If when={!narrow()}>{cell("w-20", amount())}</If>
      {cell("w-32", one.keep && <Pick label={t("settings.keep_of", { name: nameOf(one.id) })} value={one.keep.now()} options={one.id === "images" ? [0, ...DAYS] : DAYS} unit={days} onPick={(n) => keep(one.keep!.path, nameOf(one.id), days, one.keep!.now(), n)} />)}
      {cell("w-7", one.clean && <IconButton icon="trash" label={t("settings.clean_of", { name: nameOf(one.id) })} onPress={clean} />)}
    </View>
  );
}

const allBackups = signal(false);
function Backups() {
  const list = () => [...(backups() ?? [])].sort((a, b) => b.n - a.n);
  const when = (at: number) => T.date(at) + " " + T.clock(at);
  const restore = (n: number) => ask.set({ title: t("settings.restore_config"), text: t("settings.restore_warn", { time: when(n) }), action: t("settings.restore"), run: () => act(() => call("POST", `config/backups/${n}/restore`), t("settings.restored")) });
  return (
    <Card title={t("settings.backups")} flush actions={<If when={list().length > 5}><Button size="sm" variant="ghost" text={allBackups() ? t("settings.recent_5") : t("settings.show_all", { n: list().length })} onPress={() => allBackups.update((on) => !on)} /></If>}>
      <Each of={allBackups() ? list() : list().slice(0, 5)} key={(one) => one.n}>
        {(one) => <Row title={when(one().n)} note={(one().bytes / 1024).toFixed(1) + " KB"}><Button size="sm" text={t("settings.restore")} onPress={() => restore(one().n)} /></Row>}
      </Each>
      <If when={!list().length}><Row title={backups() ? t("settings.no_backups") : t("settings.reading_backups")} note={t("settings.backup_note")} /></If>
    </Card>
  );
}

export function Storage() {
  const shown = () => KINDS.filter((one) => one.keep || (bytesOf(one.id) ?? 0) > 0);
  const limit = () => state()!.storage.max_mb;
  const imageLimit = () => state()!.storage.image_max_mb;
  const mb = (n: number) => !n ? t("channels.unlimited") : n >= 1024 ? n / 1024 + " GB" : n + " MB";
  return (
    <>
      <Card flush>
        <View class="gap-2.5 p-4">
          <View class="flex-row flex-wrap items-center gap-2">
            <Text class="min-w-28 flex-1 text-2xl font-semibold tabular-nums text-foreground">{disk() ? size(disk()!.disk_bytes) : "–"}</Text>
            <Label size="xs" tone="muted" text={t("settings.max_db")} />
            <Pick label={t("settings.max_db")} value={limit()} options={LIMITS} unit={mb} onPick={(n) => keep("/storage/max_mb", t("settings.max_db"), mb, limit(), n)} />
            <Button text={t("settings.clean_now")} onPress={() => ask.set({ title: t("settings.clean_now"), text: t("settings.clean_warn"), action: t("settings.clean"), run: () => act(() => call("POST", "storage/clean"), t("settings.clean_started")) })} />
          </View>
          <Segments label={t("settings.storage")} parts={shown().filter((one) => bytesOf(one.id)).map((one) => ({ key: one.id, size: bytesOf(one.id)!, tone: one.tone }))} />
          <Label size="xs" wrap tone={disk()?.error ? "red" : "muted"} text={say(disk()?.error) || t("settings.max_db_note")} />
        </View>
        <Each of={shown()} key={(one) => one.id}>{(one) => <Kind id={one().id} />}</Each>
      </Card>
      <Card flush>
        <Row title={t("settings.image_limit")} note={t("settings.image_limit_note")}>
          <Pick label={t("settings.image_limit")} value={imageLimit()} options={[0, ...LIMITS]} unit={mb} onPick={(n) => keep("/storage/image_max_mb", t("settings.image_limit"), mb, imageLimit(), n)} />
        </Row>
        <Row title={t("settings.image_base")} note={t("settings.image_base_note")}>
          <Typed label={t("settings.image_base")} value={state()!.image_base_url} onSave={(value) => put("/server/image_base_url", value.trim(), state()!.image_base_url, t("settings.image_base"))} />
        </Row>
      </Card>
      <Card flush><Row title={t("settings.data_dir")} note={state()!.data_dir}><CopyButton label={t("settings.copy_data_dir")} text={() => state()!.data_dir} /></Row></Card>
      <Backups />
    </>
  );
}
