import { cleanup, Scroll, signal, Text, View, windowSize } from "nsh";
import { Collapsible } from "nsh/base";
import { t } from "nsh/i18n";
import { type Banner, call, listen, say } from "../api";
import { Button, Icon, IconButton, Label, PressArea, StateMark } from "../ui";
import { RING } from "../ui/tokens";
import { go, type PageId, route } from "./routes";

const banners = signal<Banner[]>([]);
/** 关掉的。同一件事再发生时时间变了，会重新出现。 */
const closed = signal<string[]>([]);
const id = (one: Banner) => one.code + one.time_ms;
/** 有账号不能用了。一个账号一条横幅会把页面压下去半屏，所以只在“渠道”上画红点，是谁由看板和渠道页说。 */
export const accountsDown = signal(false);
function put(list: Banner[]) {
  const [down, rest] = [true, false].map((want) => list.filter((one) => one.code.startsWith("account.") === want));
  accountsDown.set(down.length > 0);
  banners.set(rest);
}

/** 代号开头对应能处理它的页。 */
const PLACES: Record<string, PageId> = { channels: "channels", plugin: "plugins", plugins: "plugins", plugins_paused: "plugins", plugin_defaults: "plugins", config: "settings", config_missing: "settings", config_unknown: "settings", language: "settings", store: "settings" };
const place = (one: Banner) => PLACES[one.code.split(".")[0]];

const BOX = "flex-row items-center gap-2 rounded-(--radius) border border-border bg-card px-3 py-1.5";

/** 排在页面标题下、内容上面，占自己的高度；没有提醒时不占地方。网关按严重程度排好了，一次最多显示三条，多的合成一句。关掉的不再显示。窄屏有两条以上时并成一行，点开看各条，太高就在里面滚；只有一条时最多两行，点了看全。 */
export function Banners(props: { class: string }) {
  cleanup(listen((event, data) => {
    if (event === "banners") put(data as Banner[]);
    else if (event === "open") call<{ banners: Banner[] }>("GET", "state").then((state) => put(state.banners)).catch((error) => console.warn("banners", error));
  }));
  const open = () => banners().filter((one) => !closed().includes(id(one)));
  const shown = () => open().slice(0, 3);
  const more = () => open().length - shown().length;
  const narrow = () => windowSize().width < 760;
  const folds = () => narrow() && open().length > 1;
  const expanded = signal(false);
  const mark = (one: Banner) => <StateMark icon={one.level === "error" ? "bad" : "warn"} tone={one.level === "error" ? "red" : one.level === "warn" ? "yellow" : "blue"} text="" />;
  const list = () => (
    <View class={`gap-1 ${folds() ? "pt-1" : ""}`}>
      <Each of={shown()} key={id}>
        {(one) => {
          const full = signal(false);
          const text = () => <Label text={say(one().say)} grow wrap />;
          return (
            <View role={one().level === "error" ? "alert" : "status"} class={BOX}>
              {mark(one())}
              <If when={narrow() && !folds()} else={text()}>
                <PressArea accessibilityLabel={say(one().say)} expanded={full()} onPress={() => full.update((on) => !on)} class={`min-w-0 flex-1 ${RING}`}>
                  <Text class={`text-sm text-foreground ${full() ? "" : "line-clamp-2"}`}>{say(one().say)}</Text>
                </PressArea>
              </If>
              <If when={place(one()) && place(one()) !== route().page}><Button size="sm" text={t(`nav.${place(one())}`)} onPress={() => go(place(one()))} /></If>
              <IconButton icon="close" label={t("common.close")} onPress={() => closed.set([...closed(), id(one())])} />
            </View>
          );
        }}
      </Each>
      <If when={more() > 0}>
        <Label text={t("shell.banners_more", { n: more() })} size="xs" tone="muted" />
      </If>
    </View>
  );
  return (
    <If when={open().length}>
      <View class={props.class}>
        <If when={folds()} else={list()}>
          <Collapsible open={expanded()} reveal content={<Scroll class="max-h-36">{list()}</Scroll>}>
            {/* 收着时各条不在树里，错误由这一行念出来。 */}
            <View role={open()[0]?.level === "error" ? "alert" : "status"}>
              <PressArea accessibilityLabel={[t("shell.banners_n", { n: open().length }), open()[0]?.level === "error" && say(open()[0].say)].filter(Boolean).join("\n")} expanded={expanded()} onPress={() => expanded.update((on) => !on)} class={`min-h-11 ${BOX} ${RING}`}>
                <If when={open()[0]}>{(one) => mark(one())}</If>
                <Label text={t("shell.banners_n", { n: open().length })} grow />
                <Icon name={expanded() ? "up" : "down"} size="xs" tone="muted" />
              </PressArea>
            </View>
          </Collapsible>
        </If>
      </View>
    </If>
  );
}
