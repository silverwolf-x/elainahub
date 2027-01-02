import { t } from "nsh/i18n";
import { cleanup, computed, Text, View, windowSize } from "nsh";
import { listen, type Site } from "../api";
import { back, go, route, toRequests } from "../shell/routes";
import { Brand, Brands, Button, complain, CopyButton, Empty, IconButton, Label, MoreMenu, Switch, textWidth, widthOf } from "../ui";
import { Add, AddOverlays } from "./channels/Add";
import { brandsOf, host, siteBrand } from "./channels/cells";
import { Detail } from "./channels/Detail";
import { cards, channelMenu, ChannelList, flip, flipSite, PlaceDialog, siteMenu, siteTestable, testSite } from "./channels/List";
import { SiteAdd } from "./channels/Site";
import { SiteDialogs, sync } from "./channels/SiteLogin";
import { SitePage } from "./channels/SitePage";
import { busy, find, groupOf, hear, load, loadPrints, loadToday, nameOf, phase, place, placeOf, problem, sites } from "./channels/state";
import { keyOf, test, testable, testing } from "./channels/test";

const narrow = () => windowSize().width < 760;
const channelAt = (at: ReturnType<typeof placeOf>) => ("id" in at ? find(at.id) : undefined);
const siteAt = (at: ReturnType<typeof placeOf>) => (at.at === "one" ? sites().find((one) => one.id === at.id) : undefined);
/** 正在给哪个站点添加分组。 */
const addingTo = (at: ReturnType<typeof placeOf>) => (at.at === "add" ? sites().find((one) => one.id === at.id) : undefined);
const one = () => channelAt(place());
const site = () => siteAt(place());

/** 返回按钮上写的：渠道和站点写它的名字，列表写“渠道”。 */
export const channelsName = (args: string[]) => { const at = placeOf(args), channel = channelAt(at); return channel ? nameOf(channel) : siteAt(at)?.name ?? t(at.at === "new" ? "channels.add" : "nav.channels"); };

/** 顶栏左边：现在是哪一个。站点的分组前面写站点名，窄屏写在第二行；只说明它在哪，不能点。 */
export function ChannelsTitle() {
  /** 再挤也留 120，认得出是哪个。 */
  const heading = (text: string) => <Text role="header" accessibilityLevel={1} class="truncate shrink text-xl font-semibold text-foreground" style={{ minWidth: Math.min(120, textWidth(text)) }}>{text}</Text>;
  /** 地址先让位给名字，窗口窄于 1180 时不写。 */
  const address = (url: () => string) => <If when={cards() ? "" : host(url())}>{(text) => <><View class="max-w-80 shrink-1000" style={{ minWidth: Math.min(80, widthOf(text(), 12)) }}><Label size="xs" tone="muted" text={text()} tip={text()} /></View><CopyButton label={t("channels.copy_url")} text={url()} /></>}</If>;
  const own = (one: () => Site) => (
    <>
      <Brand name={siteBrand(one().kind)} />
      {heading(one().name)}
      <If when={!narrow() && one().name !== host(one().base_url)}>{address(() => one().base_url)}</If>
    </>
  );
  /** 窄屏一行放不下“给谁添加分组”：动作写第一行，站点名写第二行。 */
  return (
    <If when={narrow() ? addingTo(place()) : undefined} else={<If when={place().at === "add" ? undefined : one()} else={<If when={site()} else={heading(addingTo(place()) ? t("channels.add_group_to", { name: addingTo(place())!.name }) : t(place().at === "add" ? "channels.add_account" : place().at === "new" ? "channels.add" : place().at === "list" || phase() !== "ready" ? "nav.channels" : "channels.missing"))}>{(site) => own(site)}</If>}>
      {(channel) => {
        const site = () => groupOf().get(channel().id)?.site.name;
        return (
          <>
            <Brands names={brandsOf(channel())} />
            <If when={!narrow()} else={<View class="min-w-0 flex-1">{heading(nameOf(channel()))}<If when={site()}>{(name) => <Label size="xs" tone="muted" text={name()} />}</If></View>}>
              <If when={site()}>{(name) => <><Text class="truncate min-w-0 shrink text-xl text-muted-foreground">{name()}</Text><Text class="shrink-0 text-xl text-faint">/</Text></>}</If>
              {heading(nameOf(channel()))}
              <If when={site() !== host(channel().base_url)}>{address(() => channel().base_url)}</If>
            </If>
          </>
        );
      }}
    </If>}>
      {(site) => <View class="min-w-0 flex-1">{heading(t("channels.add_group"))}<Label size="xs" tone="muted" text={site().name} /></View>}
    </If>
  );
}
/** 删掉以后离开它的页。等的时候已经去了别处就不动。 */
const leave = (id: number) => { const now = route(); if (now.page === "channels" && now.args[0] === String(id)) back(); };
/** 顶栏右边：列表页是导入和添加，详情页是测试、更多和开关，站点多一个同步。 */
export function ChannelsHead() {
  return (
    <>
      <If when={place().at === "list"}>
        <If when={!narrow()}><Button icon="site" text={t("channels.import_site")} onPress={() => go("channels", "new", "site")} /></If>
        <Button text={t("channels.add")} icon="plus" variant="primary" onPress={() => go("channels", "new")} />
      </If>
      <If when={site()}>
        {(site) => {
          const testing = () => busy()[`test${site().id}`], syncing = () => busy()[`site${site().id}`];
          return (
            <>
              <If when={narrow()} else={
                <>
                  <If when={site().can_sync}><Button icon="refresh" text={t("channels.site_sync")} tip={t("channels.site_sync_tip")} busy={syncing()} onPress={() => void sync(site())} /></If>
                  <Button variant="primary" icon="test" text={t("common.test")} tip={t("channels.test_many_tip")} busy={testing()} disabled={!siteTestable(site())} onPress={() => void testSite(site())} />
                </>
              }>
                <If when={site().can_sync}><IconButton size="md" icon="refresh" label={t("channels.site_sync")} busy={syncing()} onPress={() => void sync(site())} /></If>
                <IconButton size="md" icon="test" label={t("channels.test_many_tip")} busy={testing()} disabled={!siteTestable(site())} onPress={() => void testSite(site())} />
              </If>
              <MoreMenu large label={t("channels.more")} items={siteMenu(site(), undefined, leave)} />
              <Switch label={t("common.enable_name", { name: site().name })} on={site().enabled} onChange={(on) => flipSite(site(), on)} />
            </>
          );
        }}
      </If>
      <If when={place().at === "one" ? one() : undefined}>
        {(channel) => (
          <>
            {/* 收起时在“更多”里也有。 */}
            <If when={!cards()}><Button icon="requests" text={t("common.see_requests")} onPress={() => toRequests({ channel: String(channel().id) })} /></If>
            <If when={narrow()} else={<Button variant="primary" icon="test" text={t("common.test")} tip={t("channels.test_tip")} busy={testing(keyOf(channel().id))} disabled={!testable(channel())} onPress={() => void test(channel())} />}>
              <IconButton size="md" icon="test" label={t("channels.test_tip")} busy={testing(keyOf(channel().id))} disabled={!testable(channel())} onPress={() => void test(channel())} />
            </If>
            <MoreMenu large label={t("channels.more")} items={channelMenu(channel(), leave)} />
            <Switch label={t("common.enable_name", { name: nameOf(channel()) })} on={channel().enabled} onChange={(on) => flip(channel(), on)} />
          </>
        )}
      </If>
    </>
  );
}

/** 叠着渠道的页时一直在，几页共用一份：取数据、听变化、菜单打开的对话框。 */
export function ChannelsHost() {
  // 事件流早就开着时收不到 open，进页要自己取。
  void load();
  void loadToday();
  void loadPrints();
  cleanup(listen(hear));
  return <><PlaceDialog /><SiteDialogs /><AddOverlays /></>;
}
/** args 是这一页地址里页名后面的部分。 */
export function Channels(props: { args: string[] }) {
  const at = computed(() => placeOf(props.args));
  const mine = () => channelAt(at());
  return (
    <If when={phase() === "ready"} else={<If when={phase() === "failed"} else={<Empty icon="spin" title={t("channels.loading")} />}><Empty icon="warn" title={t("channels.load_failed")} text={problem()}><Button text={t("common.retry")} icon="refresh" variant="primary" onPress={() => { phase.set("loading"); load().catch(complain); }} /></Empty></If>}>
      <If when={at().at === "list"}><ChannelList /></If>
      <If when={at().at === "new"}><Add /></If>
      <If when={mine()} else={
        <If when={siteAt(at())} else={<If when={addingTo(at())} else={<If when={"id" in at()}><Empty icon="channels" title={t("channels.missing")}><Button text={t("channels.see_all")} onPress={() => go("channels")} /></Empty></If>}>{(site) => <Each of={[site().id]} key={(id) => id}>{() => <SiteAdd site={site()} />}</Each>}</If>}>
          {(site) => <Each of={[site().id]} key={(id) => id}>{() => <SitePage site={site()} gone={leave} />}</Each>}
        </If>
      }>
        {(channel) => <If when={at().at === "add"} else={<Each of={[channel().id]} key={(id) => id}>{() => <Detail channel={channel()} />}</Each>}><Add target={channel()} /></If>}
      </If>
    </If>
  );
}
