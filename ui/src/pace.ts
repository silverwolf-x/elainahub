/**
 * 有动静就重取，但不赶：两次之间至少歇 least 毫秒，上一次取得慢就歇它的四倍，最多歇 most 毫秒。
 * 取的时候又有动静，取完再来一次，最后的样子不会漏。run 自己处理失败。
 */
export function paced(run: () => Promise<void>, least: number, most = Infinity) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let busy = false;
  let again = false;
  let next = 0;
  const go = async () => {
    timer = undefined;
    busy = true;
    const at = Date.now();
    try {
      await run();
    } finally {
      busy = false;
      next = Date.now() + Math.min(most, Math.max(least, 4 * (Date.now() - at)));
      if (again) { again = false; later(); }
    }
  };
  function later() {
    if (busy) again = true;
    else timer ??= setTimeout(() => void go(), Math.max(50, next - Date.now()));
  }
  return { later, stop() { clearTimeout(timer); timer = undefined; again = false; } };
}
