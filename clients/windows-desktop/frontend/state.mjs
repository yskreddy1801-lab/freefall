export function controls(phase, acknowledged, busy, pending, connected) {
  const idle = phase === "idle" || phase === "faulted";
  const ready = phase === "ready";
  return {
    start: connected && idle && acknowledged && !pending,
    stop: connected && (ready || phase === "starting") && !pending,
    submit: connected && ready && !busy && !pending,
    acknowledge: connected && idle && !pending
  };
}
