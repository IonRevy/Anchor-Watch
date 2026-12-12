// The types of patternKit.js, which is plain JavaScript so its text can be handed to the runner as it is.
export type RGB = [number, number, number];
export interface DrawOptions {
  /** Size in CSS pixels (the context is already scaled for the screen). */
  w: number;
  h: number;
  /** Five colors, top to bottom. */
  stops: RGB[];
  /** 1 is the size in the picture. */
  scale: number;
  /** Seconds since the pattern started moving; 0 when still. */
  time: number;
}
/** A canvas to draw on aside: the page's kind, or a worker's where there is no page. */
export declare function sheet(): HTMLCanvasElement;
export declare function hex(s: string): RGB;
export declare const WHITE: RGB;
export declare const BLACK: RGB;
export declare const clamp01: (v: number) => number;
export declare const smooth: (a: number, b: number, v: number) => number;
export declare const mix: (a: RGB, b: RGB, k: number) => RGB;
export declare const css: (c: RGB, a?: number) => string;
export declare const lum: (c: RGB) => number;
/** The gradient's color at `t` (0 top, 1 bottom). */
export declare function at(stops: RGB[], t: number): RGB;
export type Ink = (c: RGB, t: number, stops: RGB[]) => RGB;
export declare const light: (k: number | ((t: number) => number)) => Ink;
export declare const dark: (k: number) => Ink;
/** Lighter on dark ground, darker on light ground, and nothing in between. */
export declare const auto: (k: number) => Ink;
export declare function ground(ctx: CanvasRenderingContext2D, o: DrawOptions): CanvasGradient;
/** One fill for every mark: the ink's color down the height, so no mark sets a color of its own. */
export declare function inkFill(ctx: CanvasRenderingContext2D, o: DrawOptions, ink: Ink, height?: number): CanvasGradient;
export declare function rnd(x: number, y: number, s?: number): number;
/** Smooth noise: chance values on a grid, blended between. */
export declare function soft(x: number, y: number, s?: number): number;
/** Straight parallel lines whose thickness follows the height. */
export declare function hatch(ctx: CanvasRenderingContext2D, o: DrawOptions, period: number, angle: number, half: (t: number) => number): void;
/** Lines from left to right, one stroke each. */
export declare function lines(ctx: CanvasRenderingContext2D, o: DrawOptions, pitch: number, y: (i: number, x: number, t: number) => number, width: (t: number) => number): void;
/** A grid of marks. `shape` adds one mark to the row's path. */
export declare function marks(ctx: CanvasRenderingContext2D, o: DrawOptions, dx: number, dy: number, stagger: boolean, shape: (x: number, y: number, t: number, col: number, row: number) => void, rule?: CanvasFillRule): void;
/** What `glyphs` keeps between frames: each character drawn once, and which one every cell shows now. */
export interface Glyphs {
  key: string;
  /** Every character of the set, white, side by side. */
  atlas: HTMLCanvasElement;
  /** The characters as they stand, white on nothing. */
  mask: HTMLCanvasElement;
  /** The mask in the ink's colors. */
  inked: HTMLCanvasElement;
  shown: Int16Array;
}
/**
* A grid of characters from `set`, one a cell, in the ink's colors. Text is the slow thing
* to draw, so each character is drawn once into an atlas and copied from there, and from
* one frame to the next only the cells whose character changed are touched.
*/
export declare function glyphs(ctx: CanvasRenderingContext2D, o: DrawOptions, cw: number, ch: number, font: (px: number) => string, size: number, set: string, pick: (col: number, row: number, t: number) => number, ink: Ink): void;
/** Square cells that are either inked or not: drawn one pixel per cell, then enlarged. */
export declare function cells(ctx: CanvasRenderingContext2D, o: DrawOptions, cell: number, on: (x: number, y: number, t: number) => boolean, ink: Ink): void;
export declare function grain(): HTMLCanvasElement;
export declare const bayer: number[][];
