import { cleanup, colorScheme, effect, type JSX, setColorScheme, signal, Storage, Text, View, windowSize } from "nsh";
import { Button as Base } from "nsh/base";
import { t } from "nsh/i18n";
import { adminToken, Failure, followHello, locked, redeem, restore, signIn, why } from "../api";
import { followPlugins } from "../pages/plugins/data";
import { Board, Channels, Models, Plugins, Requests, Settings } from "../pages";
import { RequestsHead } from "../pages/Requests";
import { BoardHead } from "../pages/Board";
import { ModelsHead } from "../pages/Models";
import { ChannelsHead, ChannelsTitle } from "../pages/Channels";
import { Icon, IconButton, Page, toast, Toaster } from "../ui";
import { RING, WASH } from "../ui/tokens";
import { accountsDown, Banners } from "./Banners";
import { dropLogin, go, login, moved, PAGES, route } from "./routes";
import { SignIn, spent } from "./SignIn";
import { Version } from "./Version";

const ready = signal(false);
const fail = (error: unknown) => toast({ text: t("shell.not_saved", { why: why(error) }), tone: "red" });

async function boot() {
  try {
    const theme = await Storage.getItem("theme");
    if (theme === "light" || theme === "dark") setColorScheme(theme);
    await restore();
  } catch (error) {
    fail(error);
  }
  await enter();
  ready.set(true);
}
void boot();

/** 地址里带来的登录，一次只办一个。换不成就留着原来的口令：点了旧链接时本来可能就进得去。 */
let entering = false;
async function enter() {
  if (entering) return;
  entering = true;
  try {
    // 每一轮都现读地址：等的时候又打开了另一个登录链接，就改办那个。
    for (let given = login(); given; given = login()) {
      let wrong: unknown;
      try {
        await (given.kind === "o" ? redeem(given.value) : signIn(given.value));
      } catch (error) {
        wrong = error;
      }
      // 没等到回答不算口令错，留着再试。票只能用一次，不重试。
      if (given.kind === "t" && wrong instanceof Failure && (wrong.code === "timeout" || wrong.code === "network")) {
        await new Promise((done) => setTimeout(done, 1000));
        continue;
      }
      if (login()?.value !== given.value) continue;
      dropLogin();
      if (!wrong) continue;
      await moved();
      // 票用过或过期时还没登录，落到登录页说明。
      if (given.kind === "o") spent.set(true);
      if (given.kind !== "o" || adminToken()) toast({ text: why(wrong), tone: "red" });
    }
  } finally {
    entering = false;
  }
}

function flip() {
  const next = colorScheme() === "dark" ? "light" : "dark";
  Storage.setItem("theme", next).catch(fail);
  setColorScheme(next);
}
const narrow = () => windowSize().width < 760;

/** 顶栏右边各页的主操作（时间范围、刷新、添加）。页面导出一个 XxxHead，在这里登记一行。 */
const HEADS: Partial<Record<string, () => JSX.Element>> = { board: BoardHead, requests: RequestsHead, channels: ChannelsHead, models: ModelsHead };

/** 顶栏左边不只是页名的页，在这里登记。 */
const TITLES: Partial<Record<string, () => JSX.Element>> = { channels: ChannelsTitle };
const Theme = () => <IconButton size="md" icon={colorScheme() === "dark" ? "sun" : "moon"} label={colorScheme() === "dark" ? t("shell.light") : t("shell.dark")} onPress={flip} />;

/** 不是表格的页整页滚。每次切进来都是新的滚动容器，所以从顶部开始；表格页自己滚，不套这一层。 */
const scrolled = (children: JSX.Element) => <Page>{children}</Page>;

function Links() {
  return (
    <Each of={PAGES} key={(one) => one.id}>
      {(one) => {
        const on = () => route().page === one().id;
        const alert = () => one().id === "channels" && accountsDown();
        return (
          <Base role="link" selected={on()} accessibilityLabel={alert() ? `${t(`nav.${one().id}`)} ${t("shell.accounts_down")}` : t(`nav.${one().id}`)} onPress={() => go(one().id)}
            class={`${narrow() ? "h-11.5 flex-1 items-center justify-center gap-0.5" : "h-8.5 flex-row items-center gap-2.5 px-2.5"} rounded-(--radius) ${on() ? "bg-brand-soft" : "hover:bg-accent active:bg-muted"} ${WASH} ${RING}`}>
            <View><Icon name={one().icon} tone={on() ? "brand" : "muted"} /><If when={alert()}><View class="absolute -right-1 -top-1 size-2 rounded-full bg-destructive" /></If></View>
            <Text class={`${narrow() ? "text-xs" : "text-sm"} ${on() ? "font-semibold text-brand" : "text-foreground"}`}>{t(`nav.${one().id}`)}</Text>
          </Base>
        );
      }}
    </Each>
  );
}

export function Shell() {
  const at = (id: string) => route().page === id;
  effect(() => { if (ready() && login()) void enter(); });
  cleanup(followHello());
  cleanup(followPlugins());
  return (
    <View class="flex-1 bg-background">
      <If when={adminToken() && !locked()} else={<If when={ready()}><SignIn /><View class="items-center pb-[env(safe-area-inset-bottom)]"><Version class="mb-4" /></View></If>}>
        <View class={narrow() ? "flex-1" : "flex-1 flex-row"}>
          <If when={!narrow()}>
            <View role="navigation" accessibilityLabel={t("shell.nav")} class="w-48 gap-0.5 px-3 pb-3">
              <View class="h-14 flex-row items-center gap-2.5 px-2">
                <View class="size-6 items-center justify-center rounded-(--radius) bg-primary"><Text class="font-semibold text-primary-foreground">e</Text></View>
                <Text class="text-sm font-semibold text-foreground">elainahub</Text>
              </View>
              <Links />
              <View class="flex-1" />
              <View class="flex-row items-center border-t border-border pl-2 pt-2"><Version stack class="mr-auto" /><Theme /></View>
            </View>
          </If>
          <View class="min-h-0 min-w-0 flex-1">
            <View class={`h-14 flex-row items-center gap-2 ${narrow() ? "px-3" : "px-6"}`}>
              <View class="min-w-0 flex-1 flex-row items-center gap-2">
                <Each of={[route().page]} key={(page) => page}>{(page) => TITLES[page()]?.() ?? <Text role="header" accessibilityLevel={1} class="truncate text-xl font-semibold text-foreground">{t(`nav.${page()}`)}</Text>}</Each>
              </View>
              <Each of={[route().page]} key={(page) => page}>{(page) => HEADS[page()]?.()}</Each>
              <If when={narrow() && !(at("channels") && route().args[0])}><Theme /></If>
            </View>
            <View class={`min-h-0 flex-1 gap-3 ${narrow() ? "p-3 pt-1" : "px-6 pb-5 pt-1"}`}>
              <Banners />
              <If when={at("board")}><Board /></If>
              <If when={at("requests")}><Requests /></If>
              <If when={at("channels")}><Channels /></If>
              <If when={at("models")}><Models /></If>
              <If when={at("plugins")}>{scrolled(<Plugins />)}</If>
              <If when={at("settings")}><Settings /></If>
            </View>
          </View>
          <If when={narrow()}>
            <View role="navigation" accessibilityLabel={t("shell.nav")} class="border-t border-border bg-card px-1 pt-1 pb-[env(safe-area-inset-bottom)]">
              <View class="flex-row"><Links /></View>
              <Version class="mb-1 self-center" />
            </View>
          </If>
        </View>
      </If>
      <Toaster />
    </View>
  );
}