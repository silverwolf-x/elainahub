import { t } from "nsh/i18n";
import { View } from "nsh";
import type { About, Ability } from "../../api";
import * as T from "../../text";
import { effortPill, Icon, type IconName, Label, Pill, StateMark, Tap, tip } from "../../ui";
import { canFilter } from "./state";

/** 价表的能力，这里的顺序就是抽屉里的顺序。 */
const ABILITIES: Ability[] = ["vision", "pdf", "audio_in", "audio_out", "video_in", "image_out", "tools", "parallel_tools", "tool_choice", "schema", "web_search", "cache", "computer"];
const name = (one: Ability | "think") => t(`models.can_${one}`);

/** 列表里和筛选条里的四个。思考不在 can 里，看 thinks。 */
export const COMMON: { key: Ability | "think"; icon: IconName; readonly text: string }[] = ([["vision", "vision"], ["tools", "tools"], ["think", "reasoning"], ["web_search", "web"]] as const)
  .map(([key, icon]) => ({ key, icon, get text() { return name(key); } }));

export const able = (about: About | null | undefined, key: Ability | "think") => !!about && (key === "think" ? !!about.thinks && about.thinks !== "no" : about.can.includes(key));
export const toggleCan = (key: Ability | "think") => canFilter.set(canFilter() === key ? null : key);

/** 1.00M 写成 1M，272K 原样。 */
const size = (n: number | null | undefined) => (n == null ? "–" : T.tokens(n).replace(/\.0+(?=[BMK])|(\.\d*?[1-9])0+(?=[BMK])/, "$1"));

/** 四个图标各占一格，上下行对齐；价表没写的画淡，点不了。 */
export function Caps(props: { about: About | null | undefined }) {
  return (
    <View class="w-24 flex-row items-center">
      <If when={props.about} else={<View class="w-full items-center"><Label tone="muted" text="–" tip={t("models.about_none")} /></View>}>
        <Each of={COMMON} key={(one) => one.key}>
          {(one) => (
            <View class="size-6 items-center justify-center">
              <If when={able(props.about, one().key)} else={<View tooltip={tip(t("models.not_written", { name: one().text }))} class="opacity-20"><Icon name={one().icon} size="sm" tone="muted" label={t("models.not_written", { name: one().text })} /></View>}>
                <Tap label={t("models.only_can", { name: one().text })} onPress={() => toggleCan(one().key)}><Icon name={one().icon} size="sm" tone={canFilter() === one().key ? "brand" : "default"} /></Tap>
              </If>
            </View>
          )}
        </Each>
      </If>
    </View>
  );
}

export const Context = (props: { about: About | null | undefined }) => (
  <View class="w-14 flex-row justify-end"><Label text={size(props.about?.context)} tone={props.about?.context == null ? "muted" : "default"} tip={t("models.context_tip")} /></View>
);

/** 下线日期离现在不到这么多天就提醒。 */
const SOON_DAYS = 90;

const Fact = (props: { label: string; children?: import("nsh").JSX.Element }) => (
  <View class="flex-row items-center gap-3 border-b border-line py-1">
    <View class="w-24 shrink-0"><Label size="xs" tone="muted" text={props.label} /></View>
    <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-1">{props.children}</View>
  </View>
);

/** 抽屉里的“能力”一段。 */
export function AboutSection(props: { about: About }) {
  const yes = () => ABILITIES.filter((one) => props.about.can.includes(one));
  const no = () => ABILITIES.filter((one) => !props.about.can.includes(one));
  const days = () => (props.about.retires ? Math.ceil((Date.parse(props.about.retires) - Date.now()) / 86_400_000) : null);
  const retiring = () => {
    const left = days();
    if (left == null || left > SOON_DAYS) return null;
    return left <= 0 ? { tone: "red" as const, text: t("models.retired", { date: props.about.retires! }) } : { tone: "yellow" as const, text: t("models.retiring", { date: props.about.retires!, n: left }) };
  };
  return (
    <View>
      <If when={retiring()}>{(now) => <View class="flex-row pb-1"><StateMark icon="warn" tone={now().tone} text={now().text} /></View>}</If>
      <Fact label={t("models.context")}><Label text={size(props.about.context)} /></Fact>
      <Fact label={t("models.max_output")}><Label text={size(props.about.output)} /></Fact>
      <Fact label={t("models.can_think")}><Label wrap text={t(`models.thinks_${props.about.thinks ?? "no"}`)} /></Fact>
      <If when={able(props.about, "think")}>
        <Fact label={t("models.efforts")}>
          <If when={props.about.efforts.length} else={<Label tone="muted" text={t("models.efforts_none")} />}>
            <Each of={props.about.efforts} key={(one) => one}>{(one) => <Pill {...effortPill(one())} />}</Each>
          </If>
        </Fact>
        <Fact label={t("models.effort_default")}><If when={props.about.effort} else={<Label tone="muted" text="–" />}>{(effort) => <Pill {...effortPill(effort())} />}</If></Fact>
      </If>
      <Fact label={t("models.retires")}><Label text={props.about.retires ?? "–"} tone={retiring()?.tone ?? "default"} /></Fact>
      <Fact label={t("models.abilities")}>
        <If when={yes().length} else={<Label tone="muted" text="–" />}><Each of={yes()} key={(one) => one}>{(one) => <Pill text={name(one())} />}</Each></If>
      </Fact>
      <If when={no().length}>
        <Fact label={t("models.unwritten")}><Label size="xs" tone="muted" wrap text={no().map(name).join(t("models.sep"))} /></Fact>
      </If>
    </View>
  );
}
