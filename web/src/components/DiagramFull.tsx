import { useEffect, useLayoutEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { Dialog } from "@base-ui/react/dialog";
import { X } from "lucide-react";
import { drawDiagram } from "./diagrams";
import { CopyIcon, useCopy } from "./ui";

/**
 * A diagram of a text over the whole page, on a touch screen (`diagram`: its box there, none while closed): whole
 * at first; one finger moves it, two make it larger, so does a double tap, which then shows it whole again. A
 * phone turned on its side has room for a drawing as it was written, where upright it is laid out for a narrow
 * column.
 */
export function DiagramFull({ diagram, onClose }: { diagram?: HTMLElement; onClose: () => void }) {
  const { t } = useTranslation();
  const [copied, copy] = useCopy();
  const leave = useRef<HTMLButtonElement>(null);
  const open = !!diagram;
  // it stays there while the window fades out
  const shown = useRef<HTMLElement>(undefined);
  if (open) shown.current = diagram;
  const source = shown.current?.dataset.source ?? "";
  // Android's Back, which a finger that moves the drawing from the edge does too: out of the window, not of the page
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (!open || !("CloseWatcher" in window)) return;
    const back = new CloseWatcher();
    back.onclose = () => close.current();
    return () => back.destroy();
  }, [open]);
  return (
    <Dialog.Root
      open={open}
      onOpenChange={(o) => !o && onClose()}
      onOpenChangeComplete={(o) => {
        // the page was laid out again if the phone was turned meanwhile: back on the diagram all the same
        const at = o ? undefined : shown.current?.getBoundingClientRect();
        if (at && (at.bottom < 0 || at.top > window.innerHeight)) shown.current!.scrollIntoView({ block: "center" });
      }}
    >
      <Dialog.Portal>
        <Dialog.Popup className="diagram-full" initialFocus={leave}>
          <Dialog.Title className="visually-hidden">{t("diagram.name")}</Dialog.Title>
          <div className="diagram-bar">
            <button type="button" className="btn" onClick={() => copy(source.replace(/\n$/, ""))}>
              <CopyIcon copied={copied} size={14} /> {t("copy.code")}
            </button>
            <Dialog.Close ref={leave} className="icon-btn" title={t("diagram.close")} aria-label={t("diagram.close")}>
              <X size={20} />
            </Dialog.Close>
          </div>
          <Stage source={source} />
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

type Spot = { x: number; y: number };
const between = (a: Spot, b: Spot) => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
const apart = (a: Spot, b: Spot) => Math.hypot(a.x - b.x, a.y - b.y);
/** What a finger still moves in a tap, in px. */
const TAP = 10;

/** The drawing and the fingers on it. It is the svg's own window on what it draws that moves (`viewBox`): the
 *  words stay sharp at any size. */
function Stage({ source }: { source: string }) {
  const stage = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = stage.current!;
    let drawing: SVGSVGElement;
    let all: DOMRect;
    // how many px a unit of the drawing takes: whole on the screen, and now; and what is at the stage's corner
    let whole = 1;
    let now = { x: 0, y: 0, by: 1 };
    const show = (x: number, y: number, by: number) => {
      const [w, h] = [el.clientWidth / by, el.clientHeight / by];
      // a side that holds in the stage is in its middle, one that does not never leaves its edge
      const kept = (v: number, from: number, size: number, room: number) => (size <= room ? from - (room - size) / 2 : Math.min(Math.max(v, from), from + size - room));
      now = { x: kept(x, all.x, all.width, w), y: kept(y, all.y, all.height, h), by };
      drawing.setAttribute("viewBox", `${now.x} ${now.y} ${w} ${h}`);
    };
    /** What is under `from` goes under `to`, `larger` times as large. */
    const move = (from: Spot, to: Spot, larger = 1) => {
      const by = Math.min(Math.max(now.by * larger, whole), Math.max(whole * 4, 3));
      show(now.x + from.x / now.by - to.x / by, now.y + from.y / now.by - to.y / by, by);
    };
    let room = 0;
    const sized = new ResizeObserver(() => {
      if (!el.clientWidth) return;
      // the browser's own bars come and go, and what is on screen stays as large; another width has another drawing
      const larger = now.by > whole && el.clientWidth === room;
      if (el.clientWidth !== room) {
        room = el.clientWidth;
        drawing = drawDiagram(el, source, room);
        const { x, y, width, height } = drawing.viewBox.baseVal;
        // some air around it
        all = new DOMRect(x - 12, y - 12, width + 24, height + 24);
      }
      whole = Math.min(el.clientWidth / all.width, el.clientHeight / all.height, 1.5);
      show(now.x, now.y, larger ? Math.max(now.by, whole) : whole);
    });
    sized.observe(el);

    const fingers = new Map<number, Spot>();
    let moved = false;
    let tapped: Spot & { at: number } = { x: 0, y: 0, at: -Infinity };
    const spot = (e: PointerEvent) => {
      const box = el.getBoundingClientRect();
      return { x: e.clientX - box.x, y: e.clientY - box.y };
    };
    const down = (e: PointerEvent) => {
      moved = fingers.size > 0;
      fingers.set(e.pointerId, spot(e));
    };
    const slide = (e: PointerEvent) => {
      const was = fingers.get(e.pointerId);
      const to = spot(e);
      if (!was || (!moved && apart(was, to) < TAP)) return;
      const [other] = [...fingers].filter(([id]) => id !== e.pointerId).map(([, s]) => s);
      // what is between two fingers stays between them
      if (other) move(between(was, other), between(to, other), apart(to, other) / Math.max(apart(was, other), 1));
      else if (moved) move(was, to);
      moved = true;
      fingers.set(e.pointerId, to);
    };
    const up = (e: PointerEvent) => {
      const at = fingers.get(e.pointerId);
      fingers.delete(e.pointerId);
      if (!at || moved || e.type !== "pointerup") return;
      const twice = e.timeStamp - tapped.at < 300 && apart(at, tapped) < 30;
      tapped = { ...at, at: twice ? -Infinity : e.timeStamp };
      if (twice) move(at, at, now.by > whole * 1.05 ? 0 : Math.max(2.5, 1 / whole));
    };
    el.addEventListener("pointerdown", down);
    el.addEventListener("pointermove", slide);
    el.addEventListener("pointerup", up);
    el.addEventListener("pointercancel", up);
    return () => {
      sized.disconnect();
      el.removeEventListener("pointerdown", down);
      el.removeEventListener("pointermove", slide);
      el.removeEventListener("pointerup", up);
      el.removeEventListener("pointercancel", up);
    };
  }, [source]);
  return <div ref={stage} className="mermaid-view diagram-stage" />;
}
