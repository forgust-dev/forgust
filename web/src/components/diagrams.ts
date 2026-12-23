/** Categories (a pie's parts, a git graph's branches, a mind map's), told apart in both themes. */
const HUES = ["--fi-blue", "--fi-green", "--fi-purple", "--fi-yellow", "--fi-red", "--fi-teal", "--fi-pink", "--fi-orange"];
/** The same as grounds under the text's color (a journey's sections). */
const GROUNDS = ["--info-soft", "--ok-soft", "--merged-soft", "--warn-soft", "--danger-soft", "--chip-bg"];

/**
 * Mermaid's settings for its diagrams in the site's own colors and type, from the tokens as they are
 * in this theme. Its base theme works the rest out of a few colors: from quiet greys it would draw a
 * pie or a branch nobody could tell from the next, so whatever is told apart by its color is named here.
 */
export function diagramLook(dark: boolean) {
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
    theme: "base" as const,
    themeVariables: all,
    journey: { titleFontFamily: sans, taskFontFamily: sans },
    // what no variable reaches: a timeline's axis (it takes its labels' color), a board's columns, the
    // flows of a sankey (they only darken what is under them: nothing in the dark), a person's shadow,
    // the links of a C4 (one grey, lost in the dark), the words of a treemap (on a color half drawn)
    themeCSS: `.lineWrapper line { stroke: ${v("--text-muted")}; }
      .sections .cluster rect { fill: ${v("--chip-bg")}; stroke: ${v("--chip-bg")}; }
      .link { mix-blend-mode: normal !important; }
      .actor { filter: none; }
      :is(line, path)[stroke="#444444"] { stroke: ${v("--text-muted")}; }
      text[fill="#444444"] { fill: ${text}; }
      :is(.treemapLabel, .treemapValue, .treemapSectionLabel, .treemapSectionValue) { fill: ${text} !important; }`,
  };
}
