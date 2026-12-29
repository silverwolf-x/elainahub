import { t } from "nsh/i18n";
import { signal, View } from "nsh";
import { getImporting, type Importing, stopImport } from "../../api";
import { Bar, Button, complain, Label } from "../../ui";
import { load } from "./state";

// ---- 导入、同步和登录站点同时只有一个。放在页面外面：要好几分钟，离开再回来还接得上
export const importing = signal<Importing | null>(null);
const stopping = signal(false);
export const reload = async () => importing.set(await getImporting());
let watching = false;
/** 正在导入时每秒问一次到哪了，完了就重读渠道。 */
export async function watch() {
  if (watching) return;
  watching = true;
  try {
    while (importing()) {
      await new Promise((done) => setTimeout(done, 1000));
      await reload();
    }
    stopping.set(false);
    await load();
  } catch (error) {
    importing.set(null); // 问不到了，不让页面一直停在进度上
    complain(error);
  } finally {
    watching = false;
  }
}

/** 到哪了和停止。note 说离开会怎样。 */
export function Progress(props: { now: Importing; title: string; note: string }) {
  const now = () => props.now;
  const halt = async () => { stopping.set(true); try { await stopImport(); } catch (error) { stopping.set(false); complain(error); } };
  return (
    <>
      <View class="flex-row items-end gap-2">
        <Label strong size="base" text={props.title} />
        <Label tone="muted" grow text={now().total ? t("channels.site_progress", { done: now().done, total: now().total }) : ""} />
        <If when={now().failed}><Label tone="red" text={t("common.failed_n", { n: now().failed })} /></If>
      </View>
      <View class="flex-row"><Bar label={props.title} tone="blue" value={now().total ? now().done / now().total : 0} /></View>
      <View class="flex-row items-center gap-3">
        <Label size="xs" tone="muted" wrap grow text={props.note} />
        <Button text={t(stopping() ? "channels.site_stopping" : "channels.site_stop")} disabled={stopping()} onPress={() => void halt()} />
      </View>
    </>
  );
}
