import { t } from "nsh/i18n";
import { cleanup, effect, signal, untracked, View } from "nsh";
import { type Member, type Official, fingerprint, previewNames, say, why } from "../../api";
import { Jump } from "../../shell/Jump";
import { toRequests } from "../../shell/routes";
import * as T from "../../text";
import { Button, Drawer, EditField, effortPill, type IconName, Label, Pill, StateMark, TextField, toast, type Tone } from "../../ui";
import { VERDICT } from "../channels/test";
import { AboutSection } from "./about";
import { perCall, PriceHeads, Prices, rateName, vendorName } from "./cells";
import { Targets } from "./Route";
import { custom, data, opened, ownPrice, ownSearch, priceOf, prices, pricingFor, reroute, setPattern, setPrice, split } from "./state";

const Title = (props: { text: string; note?: string }) => (
  <View class="flex-row items-baseline gap-2"><View class="shrink-0"><Label strong text={props.text} /></View><Label size="xs" tone="muted" wrap grow text={props.note ?? ""} /></View>
);

function Channel(props: { member: Member }) {
  const busy = signal(false);
  const result = signal<{ icon: IconName; tone: Tone; text: string } | null>(null);
  const channel = () => data()?.channels.find((one) => one.id === props.member.channel_id);
  const name = () => channel()?.name ?? t("common.deleted_channel");
  const see = () => t("common.see_of", { name: `${name()} · ${props.member.model}` });
  const test = async () => {
    busy.set(true);
    try {
      const got = await fingerprint(props.member.channel_id, undefined, props.member.model, false);
      const verdict = VERDICT[got.verdict];
      result.set(got.valid ? { icon: verdict.icon, tone: verdict.tone, text: verdict.text(got.model, got.top[0]?.[0] ?? "") } : { icon: "bad", tone: "red", text: say(got.error) });
    } catch (error) {
      result.set({ icon: "bad", tone: "red", text: why(error) });
    }
    busy.set(false);
  };
  return (
    <View class="flex-row items-center gap-2 border-b border-line py-2">
      <View class="min-w-0 flex-1 gap-0.5">
        <View class="flex-row"><Jump label={see()} query={{ channel: String(props.member.channel_id), model: props.member.model }} before={() => opened.set(null)}><Label strong text={name()} tip={see()} /></Jump></View>
        <View class="h-5 flex-row items-center">
          <If when={result()} else={<Label mono size="xs" tone="muted" text={props.member.model} />}>{(now) => <StateMark {...now()} />}</If>
        </View>
      </View>
      <If when={props.member.effort}>{(effort) => <><Pill {...effortPill(effort())} /><Button size="sm" variant="ghost" text={t("models.no_split")} tip={t("models.split_help")} onPress={() => void split(props.member.model, false, t("models.split_off"))} /></>}</If>
      <If when={channel() && !channel()!.enabled}><StateMark icon="pause" tone="faint" text={t("models.channel_off")} /></If>
      <Button size="sm" icon="test" text={t("common.test")} tip={t("models.test_tip")} busy={busy()} onPress={test} />
    </View>
  );
}

/** 手填价格：token 价和两个搜索单价，改哪个存哪个。 */
function OwnForm(props: { name: string }) {
  const own = () => ownSearch(props.name);
  const saveSearch = (key: "search" | "alpha_search", text: string) => {
    const value = text.trim() === "" ? undefined : Number(text);
    if (value !== undefined && !(value >= 0 && value <= 1e6)) { toast({ text: t("models.search_invalid"), tone: "red" }); return; }
    if (value !== own()[key]) void setPrice(props.name, ownPrice(props.name), { ...own(), [key]: value });
  };
  const field = (key: "search" | "alpha_search", label: string) => (
    <View class="flex-row items-center gap-2">
      <View class="w-28 shrink-0"><Label size="xs" text={label} /></View>
      <EditField mono class="min-w-0 flex-1" label={label} placeholder={perCall(priceOf(props.name)?.[key])} value={String(own()[key] ?? "")} onSave={(text) => saveSearch(key, text)} />
    </View>
  );
  return (
    <View class="gap-1">
      <EditField mono class="w-full" label={t("models.own_price")} placeholder="3/15/0.3/3.75" value={ownPrice(props.name)} onSave={(value) => void setPrice(props.name, value.trim(), own())} />
      <Label size="xs" tone="muted" wrap text={t("models.own_price_note")} />
      {field("search", t("models.search_chat"))}
      {field("alpha_search", t("models.search_alone"))}
      <Label size="xs" tone="muted" wrap text={t("models.search_note")} />
    </View>
  );
}

function Body(props: { one: Official }) {
  const draft = signal(props.one.pattern);
  const hits = signal<string[] | null>(null);
  const wrong = signal("");
  /** 点了“修改”才出输入框：一打开就有输入框，焦点会落进去，手机上直接弹键盘。 */
  const editing = signal(false);
  // 保存、撤销以后，框里换成现在生效的那条。
  effect(() => { const now = props.one.pattern; untracked(() => draft.set(now)); });
  effect(() => {
    const pattern = draft();
    hits.set(null);
    wrong.set("");
    const timer = setTimeout(async () => {
      try {
        const got = await previewNames(props.one.official, pattern);
        if (draft() === pattern) hits.set(got);
      } catch (error) {
        if (draft() === pattern) wrong.set(why(error));
      }
    }, 300);
    cleanup(() => clearTimeout(timer));
  });
  const price = () => priceOf(props.one.official);
  const pricing = signal(false);
  effect(() => { if (pricingFor() === props.one.official) { pricing.set(true); untracked(() => pricingFor.set(null)); } });
  const searches = () => {
    const now = price();
    const show = (usd: number | undefined) => (usd === undefined ? t("common.unpriced") : usd === 0 ? t("models.search_free") : t("models.per_call", { price: perCall(usd) }));
    return [[t("models.search_chat"), show(now?.search)], [t("models.search_alone"), show(now?.alpha_search ?? now?.search)]];
  };
  const rates = () => (price() ? [price()!, ...(price()!.more ?? [])].map((rate, at) => ({ rate, at })) : []);
  const before = () => new Set(props.one.members.map((member) => member.model));
  const changes = () => {
    const after = hits();
    if (!after) return [];
    const next = new Set(after);
    return [...after.filter((name) => !before().has(name)).map((name) => `+ ${name}`), ...[...before()].filter((name) => !next.has(name)).map((name) => `− ${name}`)];
  };
  return (
    <View class="gap-3.5">
      <Title text={t("common.price")} note={t("models.per_million")} />
      <If when={price()} else={<StateMark icon="warn" tone="yellow" text={t("models.not_listed")} />}>
        <View>
          <View class="flex-row items-center border-b border-border pb-1"><PriceHeads first={t("models.tier")} /></View>
          <Each of={rates()} key={(row) => String(row.at)}>
            {(row) => <View class="border-b border-line py-1 md:flex-row md:items-center"><View class="min-w-0 flex-row md:flex-1"><Label size="xs" text={rateName(row().rate, price())} /></View><View class="flex-row justify-end"><Prices rate={row().rate} /></View></View>}
          </Each>
          <If when={rates().some((row) => row.rate.write_1h !== undefined)}><View class="pt-1.5"><Label size="xs" tone="muted" text={t("models.write_1h", { price: price()!.write_1h ?? "–" })} /></View></If>
          <Each of={searches()} key={(row) => row[0]}>
            {(row) => <View class="flex-row items-center border-b border-line py-1"><View class="min-w-0 flex-1"><Label size="xs" text={row()[0]} /></View><Label size="xs" text={row()[1]} /></View>}
          </Each>
        </View>
      </If>
      <If when={prices()}>
        <If when={pricing()} else={<View class="items-start"><Button size="sm" icon="edit" text={t("models.own_price")} onPress={() => pricing.set(true)} /></View>}>
          <OwnForm name={props.one.official} />
        </If>
      </If>
      <Title text={t("nav.channels")} />
      <If when={props.one.members.length} else={<Label tone="muted" text={t("models.no_provider")} />}>
        <View><Each of={props.one.members} key={(member) => `${member.channel_id} ${member.model}`}>{(member) => <Channel member={member()} />}</Each></View>
      </If>
      <Title text={t("models.abilities")} note={t("models.about_source")} />
      <If when={props.one.about} else={<Label tone="muted" text={t("models.about_none")} />}>{(about) => <AboutSection about={about()} />}</If>
      <Title text={t("models.rule")} note={t("models.rule_note")} />
      <If when={editing()} else={<View class="flex-row items-center gap-2"><Label grow mono size="xs" tone="muted" text={props.one.pattern} tip={props.one.pattern} /><Button size="sm" icon="edit" text={t("models.edit_rule")} onPress={() => editing.set(true)} /></View>}>
      <View class="flex-row items-center gap-2">
        <TextField class="flex-1" mono label={t("models.rule_of", { name: props.one.official })} value={draft()} invalid={!!wrong()} onChange={draft.set} />
        <Button text={t("common.save")} variant="primary" disabled={!draft().trim() || draft() === props.one.pattern || !!wrong()} onPress={() => void setPattern(props.one, draft(), t("models.rule_saved", { name: props.one.official }))} />
        <Button text={t("models.reset")} icon="undo" disabled={!props.one.changed} onPress={() => void setPattern(props.one, null, t("models.reset_done", { name: props.one.official }))} />
      </View>
      <View class="min-h-5 flex-row flex-wrap items-center gap-1">
        <If when={wrong()} else={
          <If when={hits()} else={<Label size="xs" tone="muted" text={t("models.previewing")} />}>
            <Label size="xs" tone="muted" text={t(changes().length ? "models.matches_changes" : "models.matches", { n: hits()?.length ?? 0 })} />
            <Each of={changes().slice(0, 20)} key={(name) => name}>{(name) => <Pill text={name()} tone={name().startsWith("+") ? undefined : "red"} />}</Each>
          </If>
        }><Label size="xs" tone="red" wrap text={wrong()} /></If>
      </View>
      </If>
      <Title text={t("models.route")} note={t("models.route_note")} />
      <Targets name={props.one.official} />
    </View>
  );
}

export function Detail() {
  const one = () => data()?.names.find((name) => name.official === opened());
  // 不在官方名里的自定义名字，详情里只有“换到哪里”。
  const own = () => (one() ? undefined : custom(opened()));
  const remove = () => {
    const name = own()!.name;
    opened.set(null);
    void reroute(name, [], t("models.removed", { name }));
  };
  return (
    <Drawer open={!!one() || !!own()} onClose={() => opened.set(null)} title={opened() ?? ""} note={one() ? vendorName(one()!.vendor) : t("models.custom")}
      footer={<Button icon="requests" text={t("common.see_requests")} tip={t("common.see_of", { name: opened() ?? "" })} onPress={() => { const model = opened()!; opened.set(null); toRequests({ model }); }} />}>
      <Each of={one() ? [one()!] : []} key={(now) => now.official}>{(now) => <Body one={now()} />}</Each>
      <Each of={own() ? [own()!.name] : []} key={(name) => name}>
        {(name) => (
          <View class="gap-3.5">
            <Title text={t("models.route")} note={t("models.route_note")} />
            <Targets name={name()} />
            <View class="items-start"><Button icon="trash" text={t("common.delete")} onPress={remove} /></View>
          </View>
        )}
      </Each>
    </Drawer>
  );
}
