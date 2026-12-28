import { cleanup, effect, signal, untracked, View } from "nsh";
import { type Member, type Official, previewNames, tryModel } from "../../api";
import * as T from "../../text";
import { Button, Drawer, Label, Pill, StateMark, TextField } from "../../ui";
import { PriceHeads, Prices, rateName, vendorName } from "./cells";
import { data, opened, prices, setPattern, why } from "./state";

const Title = (props: { text: string; note?: string }) => (
  <View class="flex-row items-baseline gap-2"><Label strong text={props.text} /><Label size="xs" tone="muted" text={props.note ?? ""} /></View>
);

function Channel(props: { member: Member }) {
  const busy = signal(false);
  const result = signal<{ ok: boolean; text: string } | null>(null);
  const channel = () => data()?.channels.find((one) => one.id === props.member.channel_id);
  const test = async () => {
    busy.set(true);
    try {
      const got = await tryModel(props.member.channel_id, props.member.model);
      result.set(got.error ? { ok: false, text: got.error } : { ok: true, text: `可用 · ${T.duration(got.duration_ms)}` });
    } catch (error) {
      result.set({ ok: false, text: why(error) });
    }
    busy.set(false);
  };
  return (
    <View class="gap-0.5 border-b border-line py-1.5">
      <View class="flex-row items-center gap-2">
        <Label grow mono text={props.member.model} />
        <Label size="xs" tone="muted" text={channel()?.name ?? `渠道 ${props.member.channel_id}`} />
        <If when={channel() && !channel()!.enabled}><Pill text="渠道已停用" /></If>
        <Button size="sm" icon="play" text="测试" tip="发一次真实请求，会计费" busy={busy()} onPress={test} />
      </View>
      <View class="h-5 flex-row items-center">
        <If when={result()}>{(now) => <StateMark icon={now().ok ? "ok" : "bad"} tone={now().ok ? "green" : "red"} text={now().text} />}</If>
      </View>
    </View>
  );
}

function Body(props: { one: Official }) {
  const draft = signal(props.one.pattern);
  const hits = signal<string[] | null>(null);
  const wrong = signal("");
  // 保存、撤销以后，框里换成现在生效的那条。
  effect(() => { const now = props.one.pattern; untracked(() => draft.set(now)); });
  effect(() => {
    const pattern = draft();
    hits.set(null);
    wrong.set("");
    const timer = setTimeout(async () => {
      try {
        const got = await previewNames(pattern);
        if (draft() === pattern) hits.set(got);
      } catch (error) {
        if (draft() === pattern) wrong.set(why(error));
      }
    }, 300);
    cleanup(() => clearTimeout(timer));
  });
  const price = () => prices()?.models[props.one.official];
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
      <Title text="价格" note="美元每百万 token" />
      <If when={price()} else={<StateMark icon="warn" tone="yellow" text="价表里没有这个模型，花费记为无价格" />}>
        <View>
          <View class="flex-row items-center border-b border-border pb-1"><PriceHeads first="档位" /></View>
          <Each of={rates()} key={(row) => String(row.at)}>
            {(row) => <View class="border-b border-line py-1 md:flex-row md:items-center"><View class="min-w-0 flex-row md:flex-1"><Label size="xs" text={rateName(row().rate)} /></View><View class="flex-row justify-end"><Prices rate={row().rate} int={3} /></View></View>}
          </Each>
          <If when={rates().some((row) => row.rate.write_1h !== undefined)}><Label size="xs" tone="muted" text={`缓存写 1 小时：$${price()!.write_1h ?? "–"}/M`} /></If>
        </View>
      </If>
      <Title text="名字规则" note="正则；匹配到的叫法按这个模型计价" />
      <View class="flex-row items-center gap-2">
        <TextField class="flex-1" mono label={`${props.one.official} 的匹配规则`} value={draft()} invalid={!!wrong()} onChange={draft.set} />
        <Button text="保存" variant="primary" disabled={!draft().trim() || draft() === props.one.pattern || !!wrong()} onPress={() => void setPattern(props.one, draft(), "已保存规则")} />
        <Button text="恢复默认" icon="undo" disabled={!props.one.changed} onPress={() => void setPattern(props.one, null, "已恢复默认规则")} />
      </View>
      <View class="min-h-5 flex-row flex-wrap items-center gap-1">
        <If when={wrong()} else={
          <If when={hits()} else={<Label size="xs" tone="muted" text="正在预览" />}>
            <Label size="xs" tone="muted" text={`匹配 ${hits()?.length ?? 0} 个叫法${changes().length ? "，保存后变化：" : ""}`} />
            <Each of={changes().slice(0, 20)} key={(name) => name}>{(name) => <Pill text={name()} tone={name().startsWith("+") ? undefined : "red"} />}</Each>
          </If>
        }><Label size="xs" tone="red" wrap text={wrong()} /></If>
      </View>
      <Title text="渠道" />
      <If when={props.one.members.length} else={<Label tone="muted" text="还没有渠道提供" />}>
        <View><Each of={props.one.members} key={(member) => `${member.channel_id} ${member.model}`}>{(member) => <Channel member={member()} />}</Each></View>
      </If>
    </View>
  );
}

export function Detail() {
  const one = () => data()?.names.find((name) => name.official === opened());
  return (
    <Drawer open={!!one()} onClose={() => opened.set(null)} title={one()?.official ?? ""} note={one() ? vendorName(one()!.vendor) : ""}>
      <Each of={one() ? [one()!] : []} key={(now) => now.official}>{(now) => <Body one={now()} />}</Each>
    </Drawer>
  );
}
