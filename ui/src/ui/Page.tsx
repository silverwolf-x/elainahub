import { signal, context, type JSX, Scroll, untracked, windowSize } from "nsh";

/** 这一页滚到过哪。外壳按页给。 */
export const Offset = context<{ from: () => number; save: (y: number) => void }>({ from: () => 0, save: () => {} });
/** 给一页里主要的那个滚动容器：后退回来停在原处。在组件开头调用，不写在 JSX 里。 */
export function keepOffset() {
  const kept = Offset();
  return { get contentOffset() { return { y: untracked(kept.from) }; }, onScroll: (event: { offset: { y: number } }) => kept.save(event.offset.y) };
}
/** 整页滚的内容。一直滚到窗口底边，外壳留的下边距挪进内容里，不会在半路切断。 */
export function Page(props: { class?: string; children?: JSX.Element }) {
  const kept = keepOffset();
  return <Scroll {...kept} class={`min-h-0 flex-1 ${windowSize().width < 760 ? "-mb-3" : "-mb-5"}`} contentClass={`gap-3 ${props.class ?? "pb-5"}`}>{props.children}</Scroll>;
}
export const desktopFolded = signal(false);
export const rail = () => windowSize().width >= 760 && (windowSize().width < 1200 || desktopFolded());
/** 浮层不挤占页面。 */
export const pageWidth = () => windowSize().width - (windowSize().width < 760 ? 24 : 48 + (rail() ? 56 : 192));
