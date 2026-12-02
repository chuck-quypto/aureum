export function trackVaultActivity(target: EventTarget, idleSeconds: number, touch: () => Promise<void>) {
  const throttleMs = Math.min(30_000, idleSeconds * 1000 / 2);
  let nextTouch = 0;
  const onInput = () => {
    const now = performance.now();
    if (now < nextTouch) return;
    nextTouch = now + throttleMs;
    void touch().catch(() => { /* The vault can lock before the input reaches it. */ });
  };

  const listeners = new AbortController();
  for (const event of ["wheel", "keydown", "pointerdown", "pointermove"]) {
    target.addEventListener(event, onInput, { capture: true, passive: true, signal: listeners.signal });
  }
  return () => listeners.abort();
}
