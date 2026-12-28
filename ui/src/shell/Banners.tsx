import { cleanup, signal, View } from "nsh";
import { t } from "nsh/i18n";
import { type Banner, call, listen, say } from "../api";
import { Button, IconButton, Label, StateMark } from "../ui";
import { go, type PageId, route } from "./routes";

const banners = signal<Banner[]>([]);
/** 关掉的。同一件事再发生时时间变了，会重新出现。 */
const closed = signal<string[]>([]);
const id = (one: Banner) => one.code + one.time_ms;

/** 代号开头对应能处理它的页。 */
const PLACES: Record<string, PageId> = { channels: "channels", account: "channels", plugin: "plugins", plugins: "plugins", plugins_paused: "plugins", plugin_defaults: "plugins", config: "settings", config_missing: "settings", language: "settings", store: "settings" };
const place = (one: Banner) => PLACES[one.code.split(".")[0]];

/** 浮在页面内容上面，出现和消失都不挪动页面。网关按严重程度排好了，一次最多三条，关掉再露出后面的。 */
export function Banners() {
  cleanup(listen((event, data) => {
    if (event === "banners") banners.set(data as Banner[]);
    else if (event === "open") call<{ banners: Banner[] }>("GET", "state").then((state) => banners.set(state.banners)).catch((error) => console.warn("banners", error));
  }));
  const shown = () => banners().filter((one) => !closed().includes(id(one))).slice(0, 3);
  return (
    <If when={shown().length}>
      <View class="absolute left-0 right-0 top-0 z-10 gap-1 px-3 pt-1">
        <Each of={shown()} key={id}>
          {(one) => (
            <View role={one().level === "error" ? "alert" : "status"} class="flex-row items-center gap-2 rounded-(--radius) border border-border bg-card px-3 py-1.5">
              <StateMark icon={one().level === "error" ? "bad" : "warn"} tone={one().level === "error" ? "red" : one().level === "warn" ? "yellow" : "blue"} text="" />
              <Label text={say(one().say)} wrap grow />
              <If when={place(one()) && place(one()) !== route().page}><Button size="sm" text={t(`nav.${place(one())}`)} onPress={() => go(place(one()))} /></If>
              <IconButton icon="close" label={t("common.close")} onPress={() => closed.set([...closed(), id(one())])} />
            </View>
          )}
        </Each>
      </View>
    </If>
  );
}
