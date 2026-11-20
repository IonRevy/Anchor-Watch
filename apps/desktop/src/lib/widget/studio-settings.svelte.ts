// How a widget is drawn as a layer of the Studio's scene: the settings every widget comes
// with (the "Widget" entry of its effects), by widget part. A widget has one picture in
// the Studio, so they are the same wherever it is shown there; the chat's widget is
// another thing and has none of them.

const KEY = 'aw.studioWidgets';

export interface StudioWidget {
  /** How wide it is laid out, in the theme's pixels: narrower makes its content larger on the canvas. */
  width: number;
  /** How much of its background shows, 0 to 1. */
  background: number;
  border: boolean;
  /** The part's own settings, where they differ in the Studio. */
  values: Record<string, number>;
}

export const WIDGET_WIDTH = { min: 240, max: 960, step: 10 };
export const WIDGET_DEFAULT: StudioWidget = { width: 480, background: 1, border: true, values: {} };

function read(): Record<string, Partial<StudioWidget>> {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? 'null');
    return v && typeof v === 'object' ? v : {};
  } catch {
    return {};
  }
}

class StudioWidgets {
  private all = $state<Record<string, Partial<StudioWidget>>>(read());

  of(part: string): StudioWidget {
    const s = this.all[part] ?? {};
    const width = Number(s.width);
    const background = Number(s.background);
    return {
      width: Number.isFinite(width) ? Math.min(WIDGET_WIDTH.max, Math.max(WIDGET_WIDTH.min, width)) : WIDGET_DEFAULT.width,
      background: Number.isFinite(background) ? Math.min(1, Math.max(0, background)) : WIDGET_DEFAULT.background,
      border: s.border ?? WIDGET_DEFAULT.border,
      values: { ...(s.values ?? {}) },
    };
  }

  set(part: string, fields: Partial<StudioWidget>) {
    this.all = { ...this.all, [part]: { ...this.of(part), ...fields } };
    this.keep();
  }

  /** As a widget comes. */
  reset(part: string) {
    const { [part]: _, ...rest } = this.all;
    this.all = rest;
    this.keep();
  }

  private keep() {
    try {
      localStorage.setItem(KEY, JSON.stringify(this.all));
    } catch {
      // Not kept: it holds until the app closes.
    }
  }
}

export const studioWidgets = new StudioWidgets();
