import { cleanup, effect, type ViewRef } from "nsh";

type Spot = Pick<ViewRef, "focus">;
let from: (() => Spot | undefined) | undefined;
/** 按下 button 时做 run。还的时候再读一次 button，它可能已经没了。鼠标按下不给焦点，框架关掉弹层时就不知道还给谁，这里记住。 */
export function pressed(button: () => Spot | undefined, run: (() => void) | undefined) {
  from = button;
  run?.();
  setTimeout(() => { if (from === button) from = undefined; });
}
const layers = new Set<() => void>();
/** 用户自己改了地址，开着的对话框、抽屉都关掉。 */
export const shutAll = () => layers.forEach((close) => close());
/** 登记一个弹层怎么关，它没了就去掉。 */
export function closes(close: () => void) {
  layers.add(close);
  cleanup(() => { layers.delete(close); });
}
/** 对话框、抽屉关掉以后，焦点回到打开它的按钮。整页换走时按钮也没了，不还。 */
export function giveBack(open: () => boolean) {
  let gone = false;
  cleanup(() => { gone = true; });
  effect(() => {
    if (!open()) return;
    const button = from;
    cleanup(() => setTimeout(() => { if (!gone) button?.()?.focus(); }));
  });
}
