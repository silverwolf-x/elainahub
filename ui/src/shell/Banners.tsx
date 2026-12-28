import { cleanup, signal, View } from "nsh";
import { t } from "nsh/i18n";
import { type Banner, call, learn, listen, say } from "../api";
import { Button, IconButton, Label, StateMark } from "../ui";
import { go, type PageId, route } from "./routes";

const banners = signal<Banner[]>([]);
/** 关掉的。同一件事再发生时时间变了，会重新出现。 */
const closed = signal<string[]>([]);
const id = (one: Banner) => one.code + one.time_ms;
/** 先认出提醒里没名字的账号再显示。认不出也照样显示，只是名字退回编号。 */
async function put(list: Banner[]) {
  const unnamed = list.flatMap((one) => { const name = one.say.args?.name; return typeof name === "object" && !Array.isArray(name) && name.key === "login.account_n" ? [Number(name.args?.id)] : []; });
  try { await learn(unnamed); } catch (error) { console.warn("banners", error); }
  banners.set(list);
}

/** 代号开头对应能处理它的页。 */
const PLACES: Record<string, PageId> = { channels: "channels", account: "channels", plugin: "plugins", plugins: "plugins", plugins_paused: "plugins", plugin_defaults: "plugins", config: "settings", config_missing: "settings", language: "settings", store: "settings" };
const place = (one: Banner) => PLACES[one.code.split(".")[0]];

/** 排在页面标题下、内容上面，占自己的高度；没有提醒时不占地方。网关按严重程度排好了，一次最多显示三条，多的合成一句。关掉的不再显示。 */
export function Banners() {
  cleanup(listen((event, data) => {
    if (event === "banners") void put(data as Banner[]);
    else if (event === "open") call<{ banners: Banner[] }>("GET", "state").then((state) => put(state.banners)).catch((error) => console.warn("banners", error));
  }));
  const open = () => banners().filter((one) => !closed().includes(id(one)));
  const shown = () => open().slice(0, 3);
  const more = () => open().length - shown().length;
  return (
    <If when={open().length}>
      <View class="gap-1">
        <Each of={shown()} key={id}>
          {(one) => (
            <View role={one().level === "error" ? "alert" : "status"} class="flex-row items-center gap-2 rounded-(--radius) border border-border bg-card px-3 py-1.5">
              <StateMark icon={one().level === "error" ? "bad" : "warn"} tone={one().level === "error" ? "red" : one().level === "warn" ? "yellow" : "blue"} text="" />
              <Label text={say(one().say)} grow wrap />
              <If when={place(one()) && place(one()) !== route().page}><Button size="sm" text={t(`nav.${place(one())}`)} onPress={() => go(place(one()))} /></If>
              <IconButton icon="close" label={t("common.close")} onPress={() => closed.set([...closed(), id(one())])} />
            </View>
          )}
        </Each>
        <If when={more() > 0}>
          <Label text={t("shell.banners_more", { n: more() })} size="xs" tone="muted" />
        </If>
      </View>
    </If>
  );
}
