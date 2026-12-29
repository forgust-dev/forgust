import type { Mermaid, MermaidConfig } from "mermaid";

/** Categories (a pie's parts, a git graph's branches, a mind map's), told apart in both themes. */
const HUES = ["--fi-blue", "--fi-green", "--fi-purple", "--fi-yellow", "--fi-red", "--fi-teal", "--fi-pink", "--fi-orange"];
/** The same as grounds under the text's color (a journey's sections). */
const GROUNDS = ["--info-soft", "--ok-soft", "--merged-soft", "--warn-soft", "--danger-soft", "--chip-bg"];

/**
 * Mermaid's settings for its diagrams in the site's own colors and type, from the tokens as they are
 * in this theme. Its base theme works the rest out of a few colors: from quiet greys it would draw a
 * pie or a branch nobody could tell from the next, so whatever is told apart by its color is named here.
 */
export function diagramLook(dark: boolean): MermaidConfig {
  const css = getComputedStyle(document.documentElement);
  const v = (token: string) => css.getPropertyValue(token).trim();
  const [text, ground, line, sans] = [v("--text"), v("--bg"), v("--chart-other"), v("--sans")];
  const hues = HUES.map(v);
  const all: Record<string, unknown> = {
    darkMode: dark,
    fontFamily: sans,
    fontSize: "14px",
    dropShadow: "none",
    useGradient: false,
    // boxes, what holds several, the lines between them and their words
    background: ground,
    primaryColor: v("--bg-side"),
    primaryTextColor: text,
    primaryBorderColor: line,
    secondaryColor: v("--chip-bg"),
    secondaryTextColor: text,
    secondaryBorderColor: line,
    tertiaryColor: v("--bg-subtle"),
    tertiaryTextColor: text,
    tertiaryBorderColor: v("--border-strong"),
    lineColor: v("--text-muted"),
    textColor: text,
    edgeLabelBackground: ground,
    relationLabelBackground: ground,
    rowOdd: ground,
    rowEven: v("--bg-subtle"),
    archEdgeColor: v("--text-muted"),
    archEdgeArrowColor: v("--text-muted"),
    archGroupBorderColor: line,
    // a sequence's notes and what is at work
    noteBkgColor: v("--warn-soft"),
    noteBorderColor: v("--warn-border"),
    noteTextColor: text,
    activationBkgColor: v("--chip-bg"),
    activationBorderColor: line,
    sequenceNumberColor: ground,
    // a calendar's tasks: done green, going on blue, critical red, the others grey
    sectionBkgColor: v("--bg-subtle"),
    sectionBkgColor2: v("--bg-subtle"),
    altSectionBkgColor: ground,
    excludeBkgColor: v("--bg-hover"),
    gridColor: v("--border"),
    taskBkgColor: v("--chip-bg"),
    taskBorderColor: line,
    doneTaskBkgColor: v("--ok-soft"),
    doneTaskBorderColor: v("--ok"),
    activeTaskBkgColor: v("--info-soft"),
    activeTaskBorderColor: v("--info"),
    critBkgColor: v("--danger-soft"),
    critBorderColor: v("--danger"),
    todayLineColor: v("--danger"),
    vertLineColor: v("--info"),
    taskTextClickableColor: text,
    pieOpacity: "1",
    pieStrokeColor: ground,
    pieOuterStrokeWidth: "0px",
    pieSectionTextColor: v("--on-tone"),
    quadrant1Fill: v("--bg-subtle"),
    quadrant2Fill: ground,
    quadrant3Fill: v("--bg-subtle"),
    quadrant4Fill: ground,
    quadrantPointFill: v("--info"),
    xyChart: { plotColorPalette: hues.join(",") },
    packet: { startByteColor: text, endByteColor: text, labelColor: text, titleColor: text, blockStrokeColor: line, blockFillColor: v("--bg-side") },
    commitLabelColor: text,
    commitLabelBackground: v("--chip-bg"),
    commitLabelFontSize: "12px",
    tagLabelFontSize: "12px",
  };
  for (let i = 0; i < 12; i++) {
    const hue = hues[i % hues.length];
    all[`pie${i + 1}`] = hue;
    all[`cScale${i}`] = hue;
    all[`cScalePeer${i}`] = hue;
    all[`cScaleInv${i}`] = v("--text-muted");
    all[`cScaleLabel${i}`] = v("--on-tone");
    if (i > 7) continue;
    all[`git${i}`] = hue;
    all[`gitInv${i}`] = text;
    all[`gitBranchLabel${i}`] = v("--on-tone");
    all[`venn${i + 1}`] = hue;
    all[`fillType${i}`] = v(GROUNDS[i % GROUNDS.length]);
  }
  return {
    theme: "base",
    themeVariables: all,
    journey: { titleFontFamily: sans, taskFontFamily: sans },
  };
}

/** A column narrower than this is a phone's. Under it Mermaid also turns a drawing that runs across to run down. */
export const NARROW = 640;

/**
 * For a narrow column, `room` px wide: boxes no wider than their words and less air between them, so that most
 * drawings hold in it with their text at its size. What is drawn at a size of its own takes the column's.
 */
function snug(room: number): MermaidConfig {
  return {
    flowchart: { minNodeWidth: 0, wrappingWidth: 110, padding: 10, nodeSpacing: 16, rankSpacing: 28, diagramPadding: 1 },
    state: { minNodeWidth: 0, nodeSpacing: 20, rankSpacing: 28 },
    class: { nodeSpacing: 20, rankSpacing: 30, diagramPadding: 1 },
    er: { nodeSpacing: 24, rankSpacing: 32, diagramPadding: 1 },
    // the columns as far apart as what is said between them: Mermaid wraps in the middle of a word
    sequence: { width: 64, height: 36, actorMargin: 8, diagramMarginX: 1, messageMargin: 28, wrapPadding: 6, boxMargin: 6 },
    journey: { width: 96, taskMargin: 10, leftMargin: 60, diagramMarginX: 4 },
    timeline: { leftMargin: 0, padding: 4 },
    gitGraph: { diagramPadding: 1 },
    pie: { legendPosition: room < 480 ? "bottom" : "right" },
    // narrower, the names of its tasks go over those of its sections
    gantt: { useWidth: Math.max(room, 460) },
    quadrantChart: { chartWidth: Math.min(room, 500), chartHeight: Math.min(room, 500) },
    xyChart: { width: room, height: Math.max(240, room * 0.6), titleFontSize: 14, xAxis: { labelFontSize: 11, titleFontSize: 12 }, yAxis: { labelFontSize: 11, titleFontSize: 12 } },
    radar: { width: Math.min(room, 500) - 100, height: Math.min(room, 500) - 100 },
    sankey: { width: room, height: Math.max(260, room * 0.6) },
    treemap: { nodeWidth: room / 10, nodeHeight: 30 },
  };
}

let mermaid: Mermaid | undefined;
let drawn = 0;

function dark() {
  const picked = document.documentElement.dataset.theme;
  return picked === "dark" || (picked !== "light" && window.matchMedia("(prefers-color-scheme: dark)").matches);
}

/** Strict: no scripts, no click handlers, labels sanitized; in the colors of the theme as it is now. */
const setUp = () => mermaid!.initialize({ startOnLoad: false, securityLevel: "strict", ...diagramLook(dark()) });

/** Loads Mermaid, only for a page that has a diagram, and what it draws this one with; throws when it is not one. */
export async function readDiagram(source: string) {
  mermaid ??= (await import("mermaid")).default;
  setUp();
  await mermaid.prepare(source);
}

/** Draws in `view` a diagram that was read (`readDiagram`), for a column `room` px wide. */
export function drawDiagram(view: HTMLElement, source: string, room: number) {
  const narrow = room > 0 && room < NARROW;
  setUp();
  view.innerHTML = mermaid!.renderSync(source, { id: `mermaid-${++drawn}`, ...(narrow && { config: snug(room), availableWidth: room }) }).svg;
  const drawing = view.querySelector("svg")!;
  if (narrow) fewerDates(drawing);
  return drawing;
}

/** A calendar writes a dozen dates however narrow it is: those that would run into the one before go. */
function fewerDates(drawing: SVGSVGElement) {
  let last = -Infinity;
  let end = -Infinity;
  for (const date of drawing.querySelectorAll<SVGTextElement>(".grid .tick > text")) {
    const x = Number(date.getAttribute("x"));
    const half = (date.textContent.length * Number(date.getAttribute("font-size")) * 0.6) / 2;
    // back to the left: the axis over the chart, for one that has it
    if (x < last) end = -Infinity;
    last = x;
    if (x - half < end) date.remove();
    else end = x + half;
  }
}

/** The size of a diagram's words in a page, in px: the least when it shows whole, and once it has to scroll. */
const LEAST = 9;
const READABLE = 10.5;

/**
 * How wide a drawing is shown in a box `room` px wide that scrolls sideways: wider than the box when its words
 * could not be read there; nothing when they can, or when it would take more than four boxes (it shows whole).
 */
export function readableWidth(drawing: SVGSVGElement, room: number) {
  // the size most of its letters have
  const letters = new Map<number, number>();
  for (const text of drawing.querySelectorAll("text")) {
    const size = parseFloat(getComputedStyle(text).fontSize);
    letters.set(size, (letters.get(size) ?? 0) + text.textContent.length);
  }
  const [size] = [...letters].sort((a, b) => b[1] - a[1])[0] ?? [READABLE];
  const { width } = drawing.viewBox.baseVal;
  const wide = width * Math.min(1, READABLE / size);
  return size * (room / width) < Math.min(LEAST, size) && wide < 4 * room ? Math.round(wide) : undefined;
}

/** What spreads from its middle, or down from its top as all do in a narrow column: one that scrolls sideways
 *  there starts at its middle, the others at their left. */
export const startsInMiddle = (drawing: SVGSVGElement) => /^(flowchart|state|class|er|mindmap|requirement)/.test(drawing.getAttribute("aria-roledescription") ?? "");
