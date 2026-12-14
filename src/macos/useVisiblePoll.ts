import { useEffect } from "react";

/** Schedule from completion so a slow helper never builds up a queue. */
export function useVisiblePoll(load: () => Promise<void>, interval: number, refreshOnFocus = false) {
  useEffect(() => {
    let disposed = false;
    let timer: number | undefined;
    let pending = false;
    let resumed = false;
    let lastStart = -Infinity;

    async function poll() {
      if (disposed || document.hidden || pending) return;
      window.clearTimeout(timer);
      pending = true;
      lastStart = performance.now();
      try {
        await load();
      } finally {
        pending = false;
        if (!disposed && !document.hidden) {
          timer = window.setTimeout(poll, resumed ? 0 : interval);
        }
        resumed = false;
      }
    }

    function visibility() {
      window.clearTimeout(timer);
      if (document.hidden) return;
      if (pending) resumed = true;
      else void poll();
    }
    function focus() {
      // Restoring the window can fire focus right after visibilitychange.
      if (performance.now() - lastStart > 250) void poll();
    }

    document.addEventListener("visibilitychange", visibility);
    if (refreshOnFocus) window.addEventListener("focus", focus);
    void poll();
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", visibility);
      if (refreshOnFocus) window.removeEventListener("focus", focus);
    };
  }, [load, interval, refreshOnFocus]);
}
