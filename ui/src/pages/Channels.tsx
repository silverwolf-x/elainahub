import { t } from "nsh/i18n";
import { cleanup, Text, View, windowSize } from "nsh";
import { listen } from "../api";
import { go, toRequests } from "../shell/routes";
import { Brands, Button, complain, CopyButton, Empty, Icon, IconButton, Label, MoreMenu, PressArea, Switch } from "../ui";
import { Add, AddOverlays } from "./channels/Add";
import { brandsOf, host } from "./channels/cells";
import { Detail } from "./channels/Detail";
import { channelMenu, ChannelList, flip, PlaceDialog } from "./channels/List";
import { find, hear, load, loadPrints, loadToday, phase, place, problem } from "./channels/state";
import { keyOf, test, testable, testing } from "./channels/test";

const narrow = () => windowSize().width < 760;
const one = () => { const now = place(); return "id" in now ? find(now.id) : undefined; };

/** 顶栏左边：渠道 > 哪一个 > 添加账号。 */
export function ChannelsTitle() {
  const heading = (text: string) => <Text role="header" accessibilityLevel={1} class="truncate min-w-0 shrink text-xl font-semibold text-foreground">{text}</Text>;
  const step = () => <Icon name="next" size="sm" tone="muted" />;
  return (
    <If when={place().at !== "list"} else={heading(t("nav.channels"))}>
      <If when={!narrow()} else={<IconButton icon="back" size="md" label={t("nav.channels")} onPress={() => { const now = place(); if (now.at === "add") go("channels", String(now.id)); else if (now.at === "new" && now.preset) go("channels", "new"); else go("channels"); }} />}>
        <PressArea role="link" accessibilityLabel={t("nav.channels")} onPress={() => go("channels")} class="shrink-0 rounded-sm hover:opacity-70 active:opacity-50 focus-visible:outline-2 focus-visible:outline-ring"><Text class="text-sm text-muted-foreground">{t("nav.channels")}</Text></PressArea>{step()}
      </If>
      <If when={one()} else={heading(place().at === "new" ? t("channels.add") : t("channels.missing"))}>
        {(channel) => (
          <>
            <Brands names={brandsOf(channel())} />
            <If when={place().at === "add"} else={<>{heading(channel().name)}<If when={narrow() ? "" : host(channel().base_url)}>{(url) => <><View class="min-w-0 max-w-80 shrink"><Label size="xs" tone="muted" text={url()} tip={url()} /></View><CopyButton label={t("channels.copy_url")} text={channel().base_url} /></>}</If></>}>
              <If when={!narrow()}><PressArea role="link" accessibilityLabel={channel().name} onPress={() => go("channels", String(channel().id))} class="min-w-0 shrink rounded-sm hover:opacity-70 active:opacity-50 focus-visible:outline-2 focus-visible:outline-ring"><Label tone="muted" text={channel().name} /></PressArea>{step()}</If>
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
      <If when={place().at === "one" ? one() : undefined}>
        {(channel) => (
          <>
            <If when={!narrow()}><Button icon="requests" text={t("common.see_requests")} onPress={() => toRequests({ channel: String(channel().id) })} /></If>
            <If when={narrow()} else={<Button variant="primary" icon="test" text={t("common.test")} tip={t("channels.test_tip")} busy={testing(keyOf(channel().id))} disabled={!testable(channel())} onPress={() => void test(channel())} />}>
              <IconButton size="md" icon="test" label={t("channels.test_tip")} busy={testing(keyOf(channel().id))} disabled={!testable(channel())} onPress={() => void test(channel())} />
            </If>
            <MoreMenu large label={t("channels.more")} items={channelMenu(channel(), () => go("channels"))} />
            <Switch label={t("common.enable_name", { name: channel().name })} on={channel().enabled} onChange={(on) => flip(channel(), on)} />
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
      <If when={place().at === "one" || place().at === "add"}>
        <If when={one()} else={<Empty icon="channels" title={t("channels.missing")}><Button text={t("channels.see_all")} onPress={() => go("channels")} /></Empty>}>
          {(channel) => <If when={place().at === "add"} else={<Each of={[channel().id]} key={(id) => id}>{() => <Detail channel={channel()} />}</Each>}><Add target={channel()} /></If>}
        </If>
      </If>
      <PlaceDialog />
      <AddOverlays />
    </If>
  );
}
