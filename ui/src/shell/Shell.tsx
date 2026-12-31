import { desktopFolded, rail } from "../ui/Page";
import { cleanup, keymap, LayoutAnimation, reduceMotion, type ViewRef, colorScheme, computed, effect, type JSX, setColorScheme, signal, Storage, Text, View, windowSize } from "nsh";
import { Button as Base, Sheet, NavPage, NavStack } from "nsh/base";
import { t } from "nsh/i18n";
import { adminToken, Failure, followHello, locked, redeem, restore, signIn, why } from "../api";
import { followPlugins } from "../pages/plugins/data";
import { Board, Channels, Models, Plugins, Requests, Settings } from "../pages";
import { RequestsHead } from "../pages/Requests";
import { BoardHead } from "../pages/Board";
import { ModelsHead } from "../pages/Models";
import { ChannelsHead, ChannelsHost, channelsName, ChannelsTitle } from "../pages/Channels";
import { covered, Icon, IconButton, Offset, Page, Shown, tip, toast, Toaster } from "../ui";
import { RING, WASH } from "../ui/tokens";
import { accountsDown, Banners } from "./Banners";
import { back, below, dropLogin, follow, go, login, offsetOf, PAGES, read, route, type Spot, stack } from "./routes";
import { SignIn, spent } from "./SignIn";
import { Version } from "./Version";

const ready = signal(false);
const fail = (error: unknown) => toast({ text: t("shell.not_saved", { why: why(error) }), tone: "red" });

async function boot() {
  try {
    const [theme, folded] = await Promise.all([Storage.getItem("theme"), Storage.getItem("desktop-nav-folded").catch(fail)]);
    desktopFolded.set(folded === "1");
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
const tablet = () => !narrow() && windowSize().width < 1200;

/** 顶栏右边各页的主操作（时间范围、刷新、添加）。页面导出一个 XxxHead，在这里登记一行。 */
const HEADS: Partial<Record<string, () => JSX.Element>> = { board: BoardHead, requests: RequestsHead, channels: ChannelsHead, models: ModelsHead };

/** 顶栏左边不只是页名的页，在这里登记。 */
const TITLES: Partial<Record<string, () => JSX.Element>> = { channels: ChannelsTitle };
const Theme = () => <IconButton size="md" hitSlop={tablet() ? 6 : 0} icon={colorScheme() === "dark" ? "sun" : "moon"} label={colorScheme() === "dark" ? t("shell.light") : t("shell.dark")} onPress={flip} />;

/** 返回按钮写要回到的那一页，不写“返回”。名字不只是页名的页在这里登记。 */
const NAMES: Partial<Record<string, (args: string[]) => string>> = { channels: channelsName };
/** 有上一页才画。窄屏只画箭头，按得到的地方 44 见方。 */
const Back = () => (
  <If when={below()}>
    {(to) => {
      const name = () => NAMES[to().page]?.(to().args) ?? t(`nav.${to().page}`);
      const label = () => t("shell.back_to", { name: name() });
      return (
        <Base role="link" accessibilityLabel={label()} tooltip={tip(label())} onPress={back}
          class={`shrink-0 flex-row items-center rounded-(--radius) hover:bg-accent active:bg-muted ${narrow() ? "-ml-3 size-11 justify-center" : "-ml-2 h-8 max-w-44 gap-1 pl-1.5 pr-2.5"} ${WASH} ${RING}`}>
          <Icon name="back" tone="muted" />
          <If when={!narrow()}><Text class="truncate min-w-0 shrink text-sm text-muted-foreground">{name()}</Text></If>
        </Base>
      );
    }}
  </If>
);

/** 不是表格的页整页滚。表格页自己滚，不套这一层。 */
const scrolled = (children: JSX.Element) => <Page>{children}</Page>;

function Links(props: { overlay?: boolean; close?: () => void }) {
  const compact = () => !props.overlay && rail();
  return (
    <Each of={PAGES} key={(one) => one.id}>
      {(one) => {
        const on = () => route().page === one().id;
        const alert = () => one().id === "channels" && accountsDown();
        return (
          <Base role="link" selected={on()} tooltip={tip(compact() ? t(`nav.${one().id}`) : undefined)} accessibilityLabel={alert() ? `${t(`nav.${one().id}`)} ${t("shell.accounts_down")}` : t(`nav.${one().id}`)} onPress={() => { props.close?.(); go(one().id); }}
            class={`${narrow() ? "h-11.5 flex-1 items-center justify-center gap-0.5" : `${tablet() ? "h-11" : "h-8.5"} items-center ${compact() ? "justify-center" : "flex-row gap-2.5 px-2.5"}`} rounded-(--radius) ${on() ? "bg-brand-soft" : "hover:bg-accent active:bg-muted"} ${WASH} ${RING}`}>
            <View><Icon name={one().icon} tone={on() ? "brand" : "muted"} /><If when={alert()}><View class="absolute -right-1 -top-1 size-2 rounded-full bg-destructive" /></If></View>
            <If when={!compact()}><Text class={`${narrow() ? "text-xs" : "text-sm"} ${on() ? "font-semibold text-brand" : "text-foreground"}`}>{t(`nav.${one().id}`)}</Text></If>
          </Base>
        );
      }}
    </Each>
  );
}

/** 叠着的一页。底色要盖住下面那页。 */
function Screen(props: { spot: Spot }) {
  const mine = computed(() => read(props.spot()));
  const at = (id: string) => mine().page === id;
  return (
    <View class={`min-h-0 flex-1 gap-3 bg-background ${narrow() ? "p-3 pt-1" : "px-6 pb-5 pt-1"}`}>
      <Shown.Provider value={() => stack.routes().at(-1) === props.spot}>
        <Offset.Provider value={offsetOf(props.spot)}>
          <If when={at("board")}><Board /></If>
          <If when={at("requests")}><Requests /></If>
          <If when={at("channels")}><Channels args={mine().args} /></If>
          <If when={at("models")}><Models /></If>
          <If when={at("plugins")}>{scrolled(<Plugins />)}</If>
          <If when={at("settings")}><Settings part={mine().args[0]} /></If>
        </Offset.Provider>
      </Shown.Provider>
    </View>
  );
}
function Screens() {
  follow(); // 登录前后地址可能停在下面那页的
  return <NavStack state={stack} class="min-h-0 flex-1" onChange={follow}>{(spot) => <NavPage animation="none"><Screen spot={spot} /></NavPage>}</NavStack>;
}

export function Shell() {
  const floating = signal(false);
  let trigger: ViewRef | undefined;
  const focusTrigger = () => setTimeout(() => { if (!narrow()) trigger?.focus(); });
  const close = () => { if (floating()) { floating.set(false); focusTrigger(); } };
  const toggle = () => {
    if (tablet()) {
      if (floating()) close(); else floating.set(true);
      return;
    }
    if (!reduceMotion()) LayoutAnimation.configureNext({ duration: 180, update: { type: "easeOut" } });
    desktopFolded.update(old => !old);
    Storage.setItem("desktop-nav-folded", desktopFolded() ? "1" : "0").catch(fail);
  };
  effect(() => {
    if (!tablet()) close();
    if (!narrow() && adminToken() && !locked()) return keymap.bind("mod+b", () => { if (!covered()) toggle(); }, { when: "notEditing" });
  });
  const sidebar = (overlay: boolean) => {
    const compact = () => !overlay && rail();
    const label = () => t(compact() ? "shell.expand_nav" : "shell.collapse_nav");
    return (
      <View role="navigation" accessibilityLabel={t("shell.nav")} class={`h-full gap-0.5 pb-3 ${compact() ? `w-14 ${tablet() ? "px-1.5" : "px-2"}` : "w-48 px-3"}`}>
        <View class={`h-14 flex-row items-center ${compact() ? "justify-center" : "gap-2.5 px-2"}`}>
          <View tooltip={tip(compact() ? "elainahub" : undefined)} class="size-6 items-center justify-center rounded-(--radius) bg-primary"><Text class="font-semibold text-primary-foreground">e</Text></View>
          <If when={!compact()}><Text class="text-sm font-semibold text-foreground">elainahub</Text></If>
        </View>
        <Links overlay={overlay} close={overlay ? close : undefined} />
        <View class="flex-1" />
        <View class={`items-center ${tablet() ? "gap-3" : "gap-1"} border-t border-border pt-2 ${compact() ? "" : "flex-row"}`}>
          <IconButton size="md" hitSlop={tablet() ? 6 : 0} onRef={ref => { if (!overlay) trigger = ref; }} icon={compact() ? "next" : "back"} expanded={!compact() || floating()} label={label()} tip={label() + " · " + keymap.label("mod+b")} onPress={toggle} />
          <If when={!compact()}><View class="flex-1" /></If>
          <Theme />
        </View>
        <If when={!compact()}><Version class="self-center" /></If>
      </View>
    );
  };
  effect(() => { if (ready() && login()) void enter(); });
  cleanup(followHello());
  cleanup(followPlugins());
  return (
    <View class="flex-1 bg-background">
      <If when={adminToken() && !locked()} else={<If when={ready()}><SignIn /><View class="items-center pb-[env(safe-area-inset-bottom)]"><Version class="mb-4" /></View></If>}>
        <View class={narrow() ? "flex-1" : "flex-1 flex-row"}>
          <If when={!narrow()}>
            {sidebar(false)}
            <Sheet open={floating()} onOpenChange={({ open }) => { if (!open) close(); }} side="left" accessibilityLabel={t("shell.nav")} backdropClass="bg-scrim" popupClass="h-full w-48 bg-background shadow-2xl">
              {sidebar(true)}
            </Sheet>
          </If>
          <View class="min-h-0 min-w-0 flex-1">
            <View class={`h-14 flex-row items-center gap-2 ${narrow() ? "px-3" : "px-6"}`}>
              <View class="min-w-0 flex-1 flex-row items-center gap-2">
                <Back />
                <Each of={[route().page]} key={(page) => page}>{(page) => TITLES[page()]?.() ?? <Text role="header" accessibilityLevel={1} class="truncate text-xl font-semibold text-foreground">{t(`nav.${page()}`)}</Text>}</Each>
              </View>
              <Each of={[route().page]} key={(page) => page}>{(page) => HEADS[page()]?.()}</Each>
              <If when={narrow() && !below()}><Theme /></If>
            </View>
            <Banners class={narrow() ? "px-3 pb-2 pt-1" : "px-6 pb-2 pt-1"} />
            <Screens />
            <If when={rail()}><Version class="self-end mr-6 mb-1" /></If>
            <If when={stack.routes().some((spot) => read(spot()).page === "channels")}><ChannelsHost /></If>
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