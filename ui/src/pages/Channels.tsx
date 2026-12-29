import { t } from "nsh/i18n";
import { cleanup, Text, View, windowSize } from "nsh";
import { listen } from "../api";
import { go, toRequests } from "../shell/routes";
import { Brand, Brands, Button, complain, CopyButton, Empty, Icon, IconButton, Label, MoreMenu, PressArea, Switch, textWidth, widthOf } from "../ui";
import { Add, AddOverlays } from "./channels/Add";
import { brandsOf, host, siteBrand } from "./channels/cells";
import { Detail } from "./channels/Detail";
import { Groups } from "./channels/Groups";
import { cards, channelMenu, ChannelList, flip, flipSite, ListDialogs, siteMenu, testSite } from "./channels/List";
import { sync } from "./channels/Site";
import { busy, find, groupOf, groupsIn, hear, load, loadPrints, loadToday, nameOf, phase, place, problem, sites } from "./channels/state";
import { keyOf, test, testable, testing } from "./channels/test";

const narrow = () => windowSize().width < 760;
const one = () => { const now = place(); return "id" in now ? find(now.id) : undefined; };
/** 地址里的编号也可以是站点的。 */
const site = () => { const now = place(); return now.at === "one" ? sites().find((one) => one.id === now.id) : undefined; };

/** 顶栏左边：渠道 > 站点 > 哪一个 > 添加账号。 */
export function ChannelsTitle() {
  /** 再挤也留 120，认得出是哪个。 */
  const heading = (text: string) => <Text role="header" accessibilityLevel={1} class="truncate shrink text-xl font-semibold text-foreground" style={{ minWidth: Math.min(120, textWidth(text)) }}>{text}</Text>;
  const step = () => <Icon name="next" size="sm" tone="muted" />;
  /** 地址先让位给名字，窗口窄于 1180 时不写。 */
  const address = (url: () => string) => <If when={cards() ? "" : host(url())}>{(text) => <><View class="max-w-80 shrink-1000" style={{ minWidth: Math.min(80, widthOf(text(), 12)) }}><Label size="xs" tone="muted" text={text()} tip={text()} /></View><CopyButton label={t("channels.copy_url")} text={url()} /></>}</If>;
  const back = (name: () => string, id: () => number) => <If when={!narrow()}><PressArea role="link" accessibilityLabel={name()} onPress={() => go("channels", String(id()))} class="min-w-0 shrink rounded-sm hover:opacity-70 active:opacity-50 focus-visible:outline-2 focus-visible:outline-ring"><Label tone="muted" text={name()} /></PressArea>{step()}</If>;
  const group = () => { const channel = one(); return channel && groupOf().get(channel.id); };
  return (
    <If when={place().at !== "list"} else={heading(t("nav.channels"))}>
      <If when={!narrow()} else={<IconButton icon="back" size="md" label={t("nav.channels")} onPress={() => { const now = place(); const above = group()?.site; if (now.at === "add") go("channels", String(now.id)); else if (above) go("channels", String(above.id)); else if (now.at === "new" && now.preset) go("channels", "new"); else go("channels"); }} />}>
        <PressArea role="link" accessibilityLabel={t("nav.channels")} onPress={() => go("channels")} class="shrink-0 rounded-sm hover:opacity-70 active:opacity-50 focus-visible:outline-2 focus-visible:outline-ring"><Text class="text-sm text-muted-foreground">{t("nav.channels")}</Text></PressArea>{step()}
      </If>
      <If when={site()}>{(site) => <><Brand name={siteBrand(site().kind)} />{heading(site().name)}<If when={site().name !== host(site().base_url)}>{address(() => site().base_url)}</If></>}</If>
      <If when={one()} else={<If when={!site()}>{heading(place().at === "new" ? t("channels.add") : t("channels.missing"))}</If>}>
        {(channel) => (
          <>
            <If when={group()}>{(group) => back(() => group().site.name, () => group().site.id)}</If>
            <Brands names={brandsOf(channel())} />
            <If when={place().at === "add"} else={<>{heading(nameOf(channel()))}{address(() => channel().base_url)}</>}>
              {back(() => nameOf(channel()), () => channel().id)}
              {heading(t("channels.add_account"))}
            </If>
          </>
        )}
      </If>
    </If>
  );
}
/** 顶栏右边：列表页是导入和添加，详情页是测试、更多和开关。 */
export function ChannelsHead() {
  return (
    <>
      <If when={place().at === "list"}>
        <If when={!narrow()}><Button icon="site" text={t("channels.import_site")} onPress={() => go("channels", "new", "site")} /></If>
        <Button text={t("channels.add")} icon="plus" variant="primary" onPress={() => go("channels", "new")} />
      </If>
      <If when={site()}>
        {(site) => (
          <>
            <If when={site().can_sync}><Button icon="refresh" text={t("channels.site_sync")} tip={t("channels.site_sync_tip")} busy={busy()[`site${site().id}`]} onPress={() => void sync(site().id)} /></If>
            <If when={!narrow()}><Button icon="test" text={t("common.test")} tip={t("channels.test_many_tip")} busy={busy()[`test${site().id}`]} disabled={!groupsIn(site().id).some((one) => one.enabled && testable(one))} onPress={() => void testSite(site())} /></If>
            <MoreMenu large label={t("channels.more")} items={siteMenu(site(), undefined, () => go("channels"))} />
            <Switch label={t("common.enable_name", { name: site().name })} on={site().enabled} onChange={(on) => flipSite(site(), on)} />
          </>
        )}
      </If>
      <If when={place().at === "one" ? one() : undefined}>
        {(channel) => (
          <>
            {/* 收起时在“更多”里也有。 */}
            <If when={!cards()}><Button icon="requests" text={t("common.see_requests")} onPress={() => toRequests({ channel: String(channel().id) })} /></If>
            <If when={narrow()} else={<Button variant="primary" icon="test" text={t("common.test")} tip={t("channels.test_tip")} busy={testing(keyOf(channel().id))} disabled={!testable(channel())} onPress={() => void test(channel())} />}>
              <IconButton size="md" icon="test" label={t("channels.test_tip")} busy={testing(keyOf(channel().id))} disabled={!testable(channel())} onPress={() => void test(channel())} />
            </If>
            <MoreMenu large label={t("channels.more")} items={channelMenu(channel(), () => { const above = groupOf().get(channel().id)?.site; if (above) go("channels", String(above.id)); else go("channels"); })} />
            <Switch label={t("common.enable_name", { name: nameOf(channel()) })} on={channel().enabled} onChange={(on) => flip(channel(), on)} />
          </>
        )}
      </If>
    </>
  );
}

export function Channels() {
  // 事件流早就开着时收不到 open，进页要自己取。
  void load();
  void loadToday();
  void loadPrints();
  cleanup(listen(hear));
  return (
    <If when={phase() === "ready"} else={<If when={phase() === "failed"} else={<Empty icon="spin" title={t("channels.loading")} />}><Empty icon="warn" title={t("channels.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={() => { phase.set("loading"); load().catch(complain); }} /></Empty></If>}>
      <If when={place().at === "list"}><ChannelList /></If>
      <If when={place().at === "new"}><Add /></If>
      <If when={site()}>{(site) => <Each of={[site().id]} key={(id) => id}>{() => <Groups site={site()} />}</Each>}</If>
      <If when={(place().at === "one" || place().at === "add") && !site()}>
        <If when={one()} else={<Empty icon="channels" title={t("channels.missing")}><Button text={t("channels.see_all")} onPress={() => go("channels")} /></Empty>}>
          {(channel) => <If when={place().at === "add"} else={<Each of={[channel().id]} key={(id) => id}>{() => <Detail channel={channel()} />}</Each>}><Add target={channel()} /></If>}
        </If>
      </If>
      <ListDialogs />
      <AddOverlays />
    </If>
  );
}
