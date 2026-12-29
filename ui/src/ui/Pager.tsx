import { t } from "nsh/i18n";
import { type JSX, signal, Text, View, windowSize } from "nsh";
import { Button as Base } from "nsh/base";
import { count } from "../text";
import { IconButton } from "./Button";
import { Select } from "./Choice";
import { TextField } from "./Field";
import { Icon } from "./Icon";
import { PRESS, RING } from "./tokens";

/** 画哪几个页码：头尾两页和现在这页左右各一页，中间省略的是负数。总是七格，翻页时按钮不挪位置。 */
function numbers(page: number, pages: number) {
  if (pages <= 7) return Array.from({ length: pages }, (_, i) => i + 1);
  if (page <= 4) return [1, 2, 3, 4, 5, -1, pages];
  if (page >= pages - 3) return [1, -1, pages - 4, pages - 3, pages - 2, pages - 1, pages];
  return [1, -1, page - 1, page, page + 1, -2, pages];
}

/** 表格底下的翻页：第几条到第几条、每页条数、页码、跳到第几页。窄屏只留上一页、第几页、下一页。total 还不知道时是 null。children 接在条数后面。 */
export function Pager(props: { page: number; size: number; sizes: number[]; total: number | null; busy?: boolean; onPage: (page: number) => void; onSize: (size: number) => void; children?: JSX.Element }) {
  const pages = () => Math.max(1, Math.ceil((props.total ?? 0) / props.size));
  const draft = signal("");
  const jump = () => {
    const to = Math.round(Number(draft()));
    draft.set("");
    if (to >= 1) props.onPage(Math.min(to, pages()));
  };
  const range = () => (props.total === null ? "" : t("ui.page_range", { from: count(Math.min((props.page - 1) * props.size + 1, props.total)), to: count(Math.min(props.page * props.size, props.total)), n: count(props.total) }));
  const previous = () => <IconButton icon="back" label={t("ui.page_prev")} disabled={props.page <= 1} onPress={() => props.onPage(props.page - 1)} />;
  const following = () => <IconButton icon="next" label={t("ui.page_next")} disabled={props.page >= pages()} onPress={() => props.onPage(props.page + 1)} />;
  const spin = () => <If when={props.busy}><Icon name="spin" size="sm" tone="muted" label={t("ui.page_loading")} /></If>;
  return (
    <If when={windowSize().width < 760} else={
      <View role="navigation" accessibilityLabel={t("ui.pager")} class="min-h-11 shrink-0 flex-row flex-wrap items-center gap-x-3 gap-y-1 border-t border-border bg-head px-4 py-1">
        <Text class="text-xs tabular-nums text-muted-foreground">{range()}</Text>
        {props.children}
        {spin()}
        <View class="flex-1" />
        <Select class="w-28" label={t("ui.page_size")} value={String(props.size)} options={props.sizes.map((size) => ({ value: String(size), text: t("ui.page_each", { n: size }) }))} onChange={(value) => { if (value) props.onSize(Number(value)); }} />
        <View class="flex-row items-center gap-1">
          {previous()}
          <Each of={numbers(props.page, pages())} key={(n) => n}>
            {(n) => (
              <If when={n() > 0} else={<View class="w-6.5 items-center"><Icon name="more" size="sm" tone="faint" /></View>}>
                <Base accessibilityLabel={t("ui.page_n", { n: n() })} selected={n() === props.page} onPress={() => { if (n() !== props.page) props.onPage(n()); }}
                  class={`h-6.5 min-w-6.5 items-center justify-center rounded-md px-1.5 ${n() === props.page ? "bg-brand-soft" : "hover:bg-accent active:bg-muted"} ${PRESS} ${RING}`}>
                  <Text class={`text-xs tabular-nums ${n() === props.page ? "font-semibold text-brand" : "text-foreground"}`}>{String(n())}</Text>
                </Base>
              </If>
            )}
          </Each>
          {following()}
        </View>
        <If when={pages() > 1}>
          <View class="flex-row items-center gap-1.5"><Text class="text-xs text-muted-foreground">{t("ui.page_jump")}</Text><TextField class="w-16" number label={t("ui.page_jump")} value={draft()} onChange={(value) => draft.set(value)} onSubmit={jump} /></View>
        </If>
      </View>
    }>
      <View role="navigation" accessibilityLabel={t("ui.pager")} class="h-11 shrink-0 flex-row items-center justify-between border-t border-border bg-head px-3">
        {previous()}
        <View class="flex-row items-center gap-2"><Text class="text-xs tabular-nums text-muted-foreground">{t("ui.page_at", { page: count(props.page), pages: count(pages()) })}</Text>{spin()}</View>
        {following()}
      </View>
    </If>
  );
}
