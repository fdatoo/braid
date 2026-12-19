import { createSignal } from "solid-js";

/** For ref and queue actions: report work in flight without changing cached state. */
export function createPendingMutation<Args extends unknown[], Result>(send: (...args: Args) => Promise<Result>) {
  const [count, setCount] = createSignal(0);
  return {
    pending: () => count() > 0,
    async run(...args: Args): Promise<Result> {
      setCount((value) => value + 1);
      try {
        return await send(...args);
      } finally {
        setCount((value) => value - 1);
      }
    },
  };
}
