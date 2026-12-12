/**
 * The pattern behind the app's page (Settings, System, Theme): whether there is one, which,
 * what it is drawn in, and how the panels show it. Kept on this PC beside the theme, and
 * followed by every open window. Drawn by PatternBackdrop.svelte.
 */
import type { Harmony, Report } from './patternColors';
import { FILES_KEY, files, ownGradient, ownPattern } from './patternFiles.svelte';
import { gradients, patterns, type Gradient } from './patterns';

export interface PatternSettings {
  on: boolean;
  /** One of the patterns, by id: the app's own or one from a file of the user's. */
  pattern: string;
  /** What it is drawn in: one of the gradients, or the theme's own colors. */
  colors: 'gradient' | 'theme';
  /** One of the gradients, by id. */
  gradient: string;
  /** Pixels of blur between the pattern and what is in a panel. */
  blur: number;
  /** How much of the base color is laid over the pattern in a panel, 0 to 0.9. */
  dim: number;
  /** 1 is the pattern's own size. */
  scale: number;
  moving: boolean;
  /** 1 is the pattern's own speed. */
  speed: number;
  /** Where gold, rose, foam and iris come from while the pattern is drawn in a gradient. */
  accents: Harmony;
  /** Widgets as they were before they were made small panels: filled over the chat, dimmed
   *  as a panel again in a panel. Off: a widget blurs what is under it and is dimmed a little. */
  solidWidgets: boolean;
}

const KEY = 'aw.pattern';

/** A pattern to choose: one of the app's own, or one from a file of the user's (`file` and its place in it). */
export interface PatternChoice {
  id: string;
  name: string;
  moves: boolean;
  file?: string;
  index?: number;
}
/** A gradient to choose; `file` for one from a file of the user's. */
export interface GradientChoice extends Gradient {
  file?: string;
}

const ownPatterns = (): PatternChoice[] => files.list.flatMap((f) => f.patterns.map((p, index) => ({ id: ownPattern(f.name, index), name: p.name, moves: p.moves, file: f.name, index })));
const ownGradients = (): GradientChoice[] => files.list.flatMap((f) => f.gradients.map((g, index) => ({ id: ownGradient(f.name, index), name: g.name, colors: g.colors, file: f.name })));

const DEFAULT: PatternSettings = {
  on: false,
  pattern: patterns[0].id,
  colors: 'gradient',
  gradient: gradients[0].id,
  blur: 12,
  dim: 0.3,
  scale: 1,
  moving: false,
  speed: 1,
  accents: 'square',
  solidWidgets: false,
};

const within = (value: unknown, least: number, most: number, otherwise: number) =>
  typeof value === 'number' && Number.isFinite(value) ? Math.min(most, Math.max(least, value)) : otherwise;

/** Only what a setting may be; anything else is the default's. */
function cleaned(given: unknown): PatternSettings {
  const g = (given && typeof given === 'object' ? given : {}) as Record<string, unknown>;
  return {
    on: g.on === true,
    pattern: patterns.some((p) => p.id === g.pattern) || ownPatterns().some((p) => p.id === g.pattern) ? (g.pattern as string) : DEFAULT.pattern,
    colors: g.colors === 'theme' ? 'theme' : 'gradient',
    gradient: gradients.some((x) => x.id === g.gradient) || ownGradients().some((x) => x.id === g.gradient) ? (g.gradient as string) : DEFAULT.gradient,
    blur: within(g.blur, 0, 40, DEFAULT.blur),
    dim: within(g.dim, 0, 0.9, DEFAULT.dim),
    scale: within(g.scale, 0.5, 3, DEFAULT.scale),
    moving: g.moving === true,
    speed: within(g.speed, 0.1, 4, DEFAULT.speed),
    accents: g.accents === 'tetradic' || g.accents === 'theme' ? g.accents : 'square',
    solidWidgets: g.solidWidgets === true,
  };
}

function load(): PatternSettings {
  try {
    return cleaned(JSON.parse(localStorage.getItem(KEY) ?? '{}'));
  } catch {
    return { ...DEFAULT };
  }
}

class PatternStore {
  settings = $state.raw<PatternSettings>(load());
  /** The last draw: how long it took and how many pixels. */
  drawn = $state.raw({ ms: 0, width: 0, height: 0 });
  /** The colors as last worked out, or null while there is no pattern. */
  report = $state.raw<Report | null>(null);
  /** What went wrong drawing a pattern from a file of the user's, or null. */
  fault = $state.raw<string | null>(null);

  /** Every pattern there is to choose: the app's own, then the user's files'. */
  get patterns(): PatternChoice[] {
    return [...patterns, ...ownPatterns()];
  }
  get gradients(): GradientChoice[] {
    return [...gradients, ...ownGradients()];
  }

  constructor() {
    window.addEventListener('storage', (e) => {
      if (e.key === FILES_KEY) files.reload();
      if (e.key === KEY || e.key === FILES_KEY) this.settings = load();
    });
  }

  /** Every setting back as it comes, with the pattern still on or off as it is. */
  reset() {
    this.set({ ...DEFAULT, on: this.settings.on });
  }

  /** A file of the user's was added, changed or removed: what is chosen may be gone with it. */
  filed() {
    this.set({});
  }

  set(change: Partial<PatternSettings>) {
    this.settings = cleaned({ ...this.settings, ...change });
    try {
      localStorage.setItem(KEY, JSON.stringify(this.settings));
    } catch {
      // Not remembered; it still applies now.
    }
  }
}

export const pattern = new PatternStore();
