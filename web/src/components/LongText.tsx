/* A text that may be very long, in a list: folded at the height its style gives it (`--fold`), a button showing the rest. */
import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { flushSync } from "react-dom";
import { ChevronDown } from "lucide-react";

/** Longer than its fold by no more than this, it shows whole: the button would only bring a few lines. */
const SPARED = 80;

export function LongText({ more, less, children }: { more: string; less: string; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const [long, setLong] = useState(false);
  const [open, setOpen] = useState(false);
  // its pictures come after it, and the window changes: measured again each time
  useLayoutEffect(() => {
    const el = box.current!;
    const text = el.firstElementChild!;
    const measure = () => setLong(text.scrollHeight > parseFloat(getComputedStyle(el).getPropertyValue("--fold")) + SPARED);
    measure();
    const watch = new ResizeObserver(measure);
    watch.observe(text);
    return () => watch.disconnect();
  }, []);
  const folded = long && !open;
  return (
    <>
      {/* the browser scrolls it to what is looked for past the fold, or reached with the keyboard: it opens there */}
      <div
        ref={box}
        className={`long-text${folded ? " folded" : ""}`}
        onScroll={(e) => {
          const by = e.currentTarget.scrollTop;
          if (!folded || !by) return;
          flushSync(() => setOpen(true));
          window.scrollBy(0, by);
        }}
      >
        <div>{children}</div>
      </div>
      {long && (
        <button
          type="button"
          className="btn small flow-fold"
          aria-expanded={open}
          onClick={(e) => {
            const button = e.currentTarget;
            const before = button.getBoundingClientRect().top;
            flushSync(() => setOpen(!open));
            // folded again, the button stays under the pointer
            if (open) window.scrollBy(0, button.getBoundingClientRect().top - before);
          }}
        >
          {open ? less : more} <ChevronDown size={13} aria-hidden />
        </button>
      )}
    </>
  );
}
