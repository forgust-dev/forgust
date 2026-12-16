import { lazy, useEffect, useState, type ComponentType } from "react";

/**
 * A part of the app's code that loads with its first use, and can be asked for before
 * (`preload`). Its pages (`page`) render at once when the code is already there. `lazy`
 * alone suspends once even then: its fallback shows, and React holds what replaces a
 * fallback for 300 ms, so each level of lazy pages on the way to a page cost a full
 * load that long. While the code is still loading a page suspends as `lazy` does: a
 * navigation keeps the page being left until it comes.
 */
export function chunk<M>(load: () => Promise<M>) {
  let mod: M | undefined;
  let asked: Promise<M> | undefined;
  const preload = (): Promise<M> =>
    (asked ??= load().then(
      (m) => (mod = m),
      (e) => {
        // asked again by the next use: a failed download is not kept
        asked = undefined;
        throw e;
      },
    ));
  function page<P extends object>(pick: (m: M) => ComponentType<P>): ComponentType<P> {
    // `lazy` keeps a failure for good: after one, the next mount gets a new one, which asks again
    const make = (): ComponentType<P> =>
      lazy(() =>
        preload().then(
          (m) => ({ default: pick(m) }),
          (e) => {
            Lazy = make();
            throw e;
          },
        ),
      ) as unknown as ComponentType<P>;
    let Lazy = make();
    return function Page(props: P) {
      // chosen as it mounts and kept: changing it later would mount the page again
      const [Loaded] = useState<ComponentType<P>>(() => (mod ? pick(mod) : Lazy));
      return <Loaded {...props} />;
    };
  }
  return { preload, page, loaded: () => mod };
}

/**
 * A chunk's code for a part of a page that waits for what it shows (the Overview's chart):
 * asked for as the page mounts, beside its data, or once it is `wanted`. `undefined` while it
 * loads, then its module, or `null` when it could not be loaded (the page shows without that
 * part, not a loader for good).
 */
export function useChunk<M>(c: { preload: () => Promise<M>; loaded: () => M | undefined }, wanted = true): M | null | undefined {
  const [m, setM] = useState<M | null | undefined>(c.loaded);
  useEffect(() => {
    if (!wanted || m !== undefined) return;
    let on = true;
    c.preload().then(
      (got) => on && setM(() => got),
      () => on && setM(null),
    );
    return () => {
      on = false;
    };
  }, [c, m, wanted]);
  return m;
}
