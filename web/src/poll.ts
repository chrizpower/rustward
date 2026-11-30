export function poll(refresh: (signal: AbortSignal) => Promise<void>) {
  const controller = new AbortController();
  let timer: ReturnType<typeof setTimeout>;

  async function update() {
    if (!controller.signal.aborted) {
      await refresh(controller.signal);
      if (!controller.signal.aborted) timer = setTimeout(update, 1200);
    }
  }

  void update();
  return () => {
    controller.abort();
    clearTimeout(timer);
  };
}
