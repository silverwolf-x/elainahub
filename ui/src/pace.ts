/**
 * 有动静就重取，但不赶：两次之间至少歇 least 毫秒，上一次取得慢就歇它的四倍，最多歇 most 毫秒。
 * 取的时候又有动静，取完再来一次。超时用 retry，只歇 least，已经等过请求时限。
 */
export function paced(run: () => Promise<void>, least: number, most = Infinity) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let busy = false;
  let again = false;
  let retrySoon = false;
  let next = 0;
  const go = async () => {
    timer = undefined;
    busy = true;
    const at = Date.now();
    try {
      await run();
    } finally {
      busy = false;
      const elapsed = Date.now() - at;
      next = Date.now() + (retrySoon ? least : Math.min(most, Math.max(least, 4 * elapsed)));
      retrySoon = false;
      if (again) { again = false; later(); }
    }
  };
  function later() {
    if (busy) again = true;
    else timer ??= setTimeout(() => void go(), Math.max(50, next - Date.now()));
  }
  function retry() {
    if (busy) {
      retrySoon = true;
    } else {
      const sooner = Date.now() + least;
      if (timer !== undefined && next <= sooner) return;
      clearTimeout(timer);
      timer = undefined;
      next = sooner;
    }
    later();
  }
  return { later, retry, stop() { clearTimeout(timer); timer = undefined; again = false; retrySoon = false; } };
}
