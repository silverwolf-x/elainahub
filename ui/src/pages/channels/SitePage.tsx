import { t } from "nsh/i18n";
import { View, windowSize } from "nsh";
import type { Site } from "../../api";
import * as T from "../../text";
import { Button, Card, CopyButton, EditField, Field, Label, Page, Segmented } from "../../ui";
import { SiteSettings } from "./Batch";
import { host, Left, sharedBalance } from "./cells";
import { Batch, missing, priced, SiteGroups } from "./List";
import { order } from "./order";
import { needsLogin, signIn } from "./SiteLogin";
import { arrange, byRatio, saveSite } from "./state";

/** 站点自己的几项，改完就存。Base URL 是导入时定的，只能看。 */
function Basics(props: { site: Site }) {
  const split = () => windowSize().width >= 1180;
  const side = () => (split() ? "min-w-0 flex-1 gap-3" : "gap-3");
  const rename = (name: string) => { const next = name || host(props.site.base_url); if (next !== props.site.name) void saveSite(props.site, "name", name || null, t("channels.renamed", { name: next })); };
  const sort = (way: Site["order"]) => { if (way === props.site.order) return; if (way === "ratio") void byRatio(props.site); else arrange(order(), t("channels.order_manual_done"), new Map([[props.site.id, "manual" as const]])); };
  const signed = () => [props.site.user, props.site.synced_at_ms && t("channels.synced_ago", { ago: T.ago(props.site.synced_at_ms) })].filter(Boolean).join(" · ");
  const lost = () => missing(props.site)?.text;
  return (
    <Card>
      <View class={split() ? "flex-row gap-10" : "gap-3"}>
        <View class={side()}>
          <Field row label={t("common.name")}><EditField class={windowSize().width < 760 ? "w-44" : "w-60"} label={t("common.name")} placeholder={host(props.site.base_url)} value={props.site.name} onSave={rename} /></Field>
          <Field row label={t("channels.url")}><View class="min-w-0 shrink flex-row items-center gap-1"><Label mono tone="muted" text={props.site.base_url} tip={props.site.base_url} /><CopyButton label={t("channels.copy_url")} text={props.site.base_url} /></View></Field>
        </View>
        <View class={side()}>
          <Field row label={t("channels.site_sign")} help={needsLogin(props.site) ? undefined : signed()} error={needsLogin(props.site) ? lost() : null}><Button text={t(needsLogin(props.site) || !props.site.can_sync ? "channels.site_login" : "channels.sign_again")} onPress={() => signIn(props.site)} /></Field>
          <Field row label={t("common.balance")} error={needsLogin(props.site) ? null : lost()}><Left accounts={priced(props.site) || !props.site.why.balance ? sharedBalance(props.site.id) ?? [] : []} /></Field>
          <Field row label={t("channels.use_order")}><Segmented label={t("channels.use_order")} value={props.site.order} onChange={sort} options={[{ value: "ratio", text: t("channels.order_ratio") }, { value: "manual", text: t("channels.order_manual") }]} /></Field>
        </View>
      </View>
    </Card>
  );
}
/** 一个站点自己的页：它的几项，全部分组，最后是用于全部分组的设置。进来多半是看和管分组，所以分组在前。gone 是它被删掉以后做的事。 */
export function SitePage(props: { site: Site; gone: (id: number) => void }) {
  return (
    <>
      <Page class="pb-20">
        <Basics site={props.site} />
        <SiteGroups site={props.site} />
        <If when={Object.keys(props.site.groups).length}><SiteSettings site={props.site} /></If>
      </Page>
      <Batch gone={props.gone} />
    </>
  );
}
