/**
 * The rustX terminal palette, organized by *semantic role*.
 *
 * Three layers, deliberately:
 *
 * ```text
 * palette raw colour values          (which colour)
 * style   SGR wrappers               (what a colour is)
 * role    presentation vocabulary    (what a colour means)
 * ```
 *
 * Components reference roles, never raw colours, so "denied" and "cancelled"
 * look the same everywhere and a specialized tool renderer cannot invent its
 * own colour language. There is no per-tool palette: a tool may choose a
 * *renderer*, it may not choose a colour system.
 *
 * Tool lifecycle uses bounded foreground accents. Tool content has one neutral
 * surface, independent of settlement. The shell fills surfaces; specialized
 * renderers only format content and cannot select lifecycle palettes.
 */

import { visibleWidth } from "@earendil-works/pi-tui";

const wrap = (open: string) => (text: string) => `[${open}m${text}[0m`;

/**
 * The raw palette, derived from Pi's dark theme with a neutral Tool surface
 * and readable supporting text. Every role below references this one table.
 */
export const palette = {
  cyan: "#00d7ff",
  blue: "#5f87ff",
  green: "#b5bd68",
  red: "#d78787",
  yellow: "#ffff00",
  text: "#d4d4d4",
  gray: "#808080",
  dimGray: "#666666",
  darkGray: "#505050",
  accent: "#8abeb7",
  heading: "#f0c674",
  link: "#81a2be",
  userMessageBg: "#343541",
  toolBg: "#282828",
  compactionBg: '#3a3055',
  compactionLabel: '#a798d7',
  compactionText: '#9da5a9',
  secondaryText: "#a0a0a0",
  popupBg: "#2a2a3a",
} as const;

const truecolor =
  process.env["COLORTERM"] === "truecolor" || process.env["COLORTERM"] === "24bit";

function hexToRgb(hex: string): { r: number; g: number; b: number } {
  const cleaned = hex.replace("#", "");
  return {
    r: Number.parseInt(cleaned.slice(0, 2), 16),
    g: Number.parseInt(cleaned.slice(2, 4), 16),
    b: Number.parseInt(cleaned.slice(4, 6), 16),
  };
}

const CUBE = [0, 95, 135, 175, 215, 255];
const GRAYS = Array.from({ length: 24 }, (_, index) => 8 + index * 10);

function closest(values: readonly number[], value: number): number {
  let best = 0;
  let bestDistance = Number.POSITIVE_INFINITY;
  for (const [index, candidate] of values.entries()) {
    const distance = Math.abs(value - candidate);
    if (distance < bestDistance) {
      bestDistance = distance;
      best = index;
    }
  }
  return best;
}

function distance(
  r1: number,
  g1: number,
  b1: number,
  r2: number,
  g2: number,
  b2: number,
): number {
  return (
    (r1 - r2) ** 2 * 0.299 + (g1 - g2) ** 2 * 0.587 + (b1 - b2) ** 2 * 0.114
  );
}

function rgbTo256(r: number, g: number, b: number): number {
  const rIndex = closest(CUBE, r);
  const gIndex = closest(CUBE, g);
  const bIndex = closest(CUBE, b);
  const cubeDistance = distance(
    r,
    g,
    b,
    CUBE[rIndex]!,
    CUBE[gIndex]!,
    CUBE[bIndex]!,
  );

  const luminance = Math.round(0.299 * r + 0.587 * g + 0.114 * b);
  const grayIndex = closest(GRAYS, luminance);
  const gray = GRAYS[grayIndex]!;
  const grayDistance = distance(r, g, b, gray, gray, gray);

  const spread = Math.max(r, g, b) - Math.min(r, g, b);
  if (spread < 10 && grayDistance < cubeDistance) {
    return 232 + grayIndex;
  }
  return 16 + 36 * rIndex + 6 * gIndex + bIndex;
}

/**
 * A foreground colour wrapper.
 *
 * Only the foreground is reset, so colouring a fragment inside a background
 * band never punches a hole in the band.
 */
function fg(hex: string): (text: string) => string {
  const { r, g, b } = hexToRgb(hex);
  const open = truecolor
    ? `[38;2;${r};${g};${b}m`
    : `[38;5;${rgbTo256(r, g, b)}m`;
  return (text: string) => `${open}${text}[39m`;
}

/** A background band wrapper plus its raw SGR opener. */
export interface BackgroundBand {
  (text: string): string;
  /** The band's raw SGR opener, for re-opening after a mid-line full reset. */
  readonly open: string;
}

/**
 * A background colour wrapper. Only the background is reset.
 *
 * The raw SGR opener is exposed as {@link BackgroundBand.open} so the layout
 * shell that owns a band can re-open it after a full reset (`[0m`) inside the
 * content: emphasis styles like bold end in a full reset, and without a
 * re-open they would punch a hole in the band for the rest of the line.
 */
function bg(hex: string): BackgroundBand {
  const { r, g, b } = hexToRgb(hex);
  const open = truecolor
    ? `[48;2;${r};${g};${b}m`
    : `[48;5;${rgbTo256(r, g, b)}m`;
  const band = Object.assign(
    (text: string) => `${open}${text}[49m`,
    { open },
  );
  return band;
}

export const style = {
  dim: fg(palette.dimGray),
  bold: wrap("1"),
  italic: wrap("3"),
  red: fg(palette.red),
  green: fg(palette.green),
  yellow: fg(palette.yellow),
  blue: fg(palette.blue),
  magenta: fg(palette.accent),
  cyan: fg(palette.cyan),
  grey: fg(palette.gray),
  text: fg(palette.text),
  accent: fg(palette.accent),
  heading: fg(palette.heading),
  link: fg(palette.link),
  plain: (text: string) => text,
};

/**
 * The semantic presentation roles.
 *
 * Every visible component picks from this vocabulary. Adding a role is a
 * presentation decision; adding a *meaning* is not — a role must correspond
 * to something the runtime already distinguishes.
 */
export const role = {
  assistant: style.plain,
  reasoning: style.grey,
  user: style.text,
  accent: style.accent,
  pending: style.yellow,
  success: style.green,
  warning: style.yellow,
  error: style.red,
  toolTitle: style.text,
  toolSubject: style.yellow,
  diffAdded: style.green,
  diffRemoved: style.red,
  toolOutput: style.text,
  meta: fg(palette.secondaryText),
  compactionLabel: fg(palette.compactionLabel),
  compactionText: fg(palette.compactionText),
  chrome: style.grey,
  strong: style.bold,
};

/**
 * The background bands.
 *
 * One entry per *visual block* the transcript can draw, not per colour. A
 * block names its band by role and the layout shell fills the terminal width
 * with it; no component composes a background into a string of its own,
 * because no component knows how wide the line will be.
 */
export const background = {
  user: bg(palette.userMessageBg),
  tool: bg(palette.toolBg),
  compaction: bg(palette.compactionBg),
  popup: bg(palette.popupBg),
};

/** The name of one background band. */
export type BackgroundRole = keyof typeof background;

/**
 * Fills one laid-out line with a background band, edge to edge.
 *
 * This is the shell-level composition the band language reserves for the
 * layer that knows the width: the line is padded to `width` first, and the
 * band is re-opened after every full reset inside the content so an emphasis
 * style cannot leave the remainder of the line — including the padding that
 * makes the band a rectangle — on the terminal's default background.
 */
export function fillBand(band: BackgroundBand, line: string, width: number): string {
  const padded = line + " ".repeat(Math.max(0, width - visibleWidth(line)));
  return `${band.open}${padded.replaceAll(`[0m`, `[0m${band.open}`)}[49m`;
}

/** The markdown theme handed to Pi's renderer. */
export const markdownTheme = {
  heading: (text: string) => style.bold(style.heading(text)),
  link: style.link,
  linkUrl: style.dim,
  code: style.accent,
  codeBlock: style.green,
  codeBlockBorder: style.grey,
  quote: style.grey,
  quoteBorder: style.grey,
  hr: style.grey,
  listBullet: style.accent,
  bold: style.bold,
  italic: style.italic,
  strikethrough: style.dim,
  underline: wrap("4"),
};

/** The select-list theme handed to Pi's overlay lists and the editor. */
export const selectListTheme = {
  selectedPrefix: style.accent,
  selectedText: style.bold,
  description: style.dim,
  scrollInfo: style.grey,
  noMatch: style.dim,
};

export const editorTheme = {
  borderColor: style.grey,
  selectList: selectListTheme,
};

/** Strips SGR sequences. Width maths and tests both need the plain text. */
// eslint-disable-next-line no-control-regex
const SGR = /\[[0-9;]*m/g;

export function plainText(text: string): string {
  return text.replace(SGR, "");
}

/** The visible column count of a styled string, ignoring SGR sequences. */
export function plainWidth(text: string): number {
  return visibleWidth(text);
}
