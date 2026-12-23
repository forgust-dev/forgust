import { lazy, useEffect, useState, type ComponentType } from "react";
import i18next from "i18next";
import { isLeaving, useAsk } from "./shell/arrive";

/** Asks for what an address needs before its page can render, its code first (main.tsx, which knows the
 *  routes): from a link the pointer rests on, or as a navigation starts. */
export const pageCode = { ask: (_pathname: string): Promise<unknown> => Promise.resolve() };

/** How long code that could not be loaded is not asked for again (ms): the page says so meanwhile. */
const FAILED_FOR = 1000;
/** A tab opened this recently has the server's own version of the app (ms). */
const JUST_OPENED = 10_000;

/** Whether the server was updated since this tab was opened: this version's files are gone. */
async function updated() {
  const script = document.querySelector("script[src^='/assets/']")?.getAttribute("src");
  if (!script || performance.now() < JUST_OPENED) return false;
  const now = await fetch("/", { cache: "no-store" }).then((r) => (r.ok ? r.text() : ""), () => "");
  return !!now && !now.includes(script);
}

/**
 * A part of the app's code that loads with its first use, and can be asked for before
 * (`preload`). Its pages (`page`) render at once when the code is already there. `lazy`
 * alone suspends once even then: its fallback shows, and React holds what replaces a
 * fallback for 300 ms, so each level of lazy pages on the way to a page cost a full
 * load that long. While the code is still loading a page suspends as `lazy` does: a
 * navigation keeps the page being left until it comes. Code that cannot be loaded is said in the
 * page's place; where it is gone because the server was updated, the page one goes to is opened
 * from the server instead.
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
    // one request, whoever waits for it; `lazy` keeps its failure for good
    type Code = Promise<{ default: ComponentType<P> }>;
    const attempt = () => {
      let code: Code | undefined;
      const it: { failed?: number; code: () => Code; Lazy: ComponentType<P> } = {
        code: () =>
          (code ??= preload().then(
            (m) => ({ default: pick(m) }),
            async (e) => {
              if ((await updated()) && isLeaving()) {
                window.location.reload();
                // refused (the browser asks, a form not being saved), the page says why it is not there
                await new Promise((done) => setTimeout(done, 5000));
              }
              it.failed = performance.now();
              throw new Error(i18next.t("page_not_loaded"), { cause: e });
            },
          )),
        Lazy: lazy(() => it.code()) as unknown as ComponentType<P>,
      };
      return it;
    };
    let last = attempt();
    return function Page(props: P) {
      // it is asked for again later, not at once: a page on its way is begun anew at each draw, and
      // would ask for ever instead of saying so
      if (last.failed !== undefined && performance.now() - last.failed > FAILED_FOR) last = attempt();
      // chosen as it mounts and kept: changing it later would mount the page again
      const [Loaded] = useState<ComponentType<P>>(() => (mod ? pick(mod) : last.Lazy));
      // a page on its way waits for its code as for its data (shell/arrive.ts)
      const ask = useAsk();
      if (ask && !mod) ask(last.code());
      return <Loaded {...props} />;
    };
  }
  return { preload, page, loaded: () => mod };
}

/**
 * A chunk's code for a part of a page that waits for what it shows (the Overview's chart):
 * asked for as the page mounts, beside its data. `undefined` while it loads, then its module,
 * or `null` when it could not be loaded (the page shows without that part, not a loader for good).
 */
export function useChunk<M>(c: { preload: () => Promise<M>; loaded: () => M | undefined }): M | null | undefined {
  const [m, setM] = useState<M | null | undefined>(c.loaded);
  const ask = useAsk();
  if (ask && m === undefined) ask(c.preload());
  useEffect(() => {
    if (m !== undefined) return;
    let on = true;
    c.preload().then(
      (got) => on && setM(() => got),
      () => on && setM(null),
    );
    return () => {
      on = false;
    };
  }, [c, m]);
  return m;
}
