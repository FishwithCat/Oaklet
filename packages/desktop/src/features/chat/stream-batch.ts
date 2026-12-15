type Delta = {
  kind: "assistant" | "reasoning";
  sessionId: string;
  runId: string;
  text: string;
  tokensPerSecond?: number | null;
};

export function createStreamBatch(consume: (deltas: Delta[]) => void) {
  let pending: Delta[] = [];
  let frame: number | undefined;

  function clear() {
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined;
    pending = [];
  }

  function flush() {
    const deltas = pending;
    clear();
    if (deltas.length) consume(deltas);
  }

  return {
    push(delta: Delta) {
      const last = pending[pending.length - 1];
      if (last?.kind === delta.kind && last.runId === delta.runId) {
        last.text += delta.text;
        if (delta.tokensPerSecond !== undefined) {
          last.tokensPerSecond = delta.tokensPerSecond;
        }
      } else {
        pending.push({ ...delta });
      }
      if (frame === undefined) frame = requestAnimationFrame(flush);
    },
    flush,
    clear,
  };
}
