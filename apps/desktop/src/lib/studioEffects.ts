// What the effects windows show: each effect's name, what it starts as, and the sliders
// that set it. The effects themselves run in the back end (aw-canvas for video,
// aw-mixer's effects.rs for audio).
import type { AudioEffect } from './studioAudio';
import type { VideoEffect } from './studioScene';

/** One slider: which field it sets and how it is shown. */
export interface Param {
  key: string;
  label: string;
  min: number;
  max: number;
  step: number;
  /** What the value is multiplied by to be shown (100 for a share shown in %). */
  show?: number;
  unit?: string;
}

export interface EffectKind<E> {
  kind: string;
  name: string;
  about: string;
  /** A new effect of this kind. */
  make: () => E;
  params: Param[];
  /** Colors it has, each set with a color picker. */
  colors?: { key: string; label: string }[];
  /** What it has that is on or off. */
  toggles?: { key: string; label: string }[];
  /** It changes the picture's size or shape, so it cannot be kept to an area of it. */
  whole?: boolean;
  /** The kinds of audio source it is offered for (none: every kind). */
  sources?: string[];
}

const percent = (key: string, label: string, max = 1, min = 0): Param => ({ key, label, min, max, step: 0.01, show: 100, unit: '%' });
/** A share of the picture's shorter side, shown in %, in finer steps than `percent`. */
const share = (key: string, label: string, max: number, min = 0): Param => ({ key, label, min, max, step: 0.002, show: 100, unit: '%' });
/** A place or a size within the picture, as a share of it. */
const place = (key: string, label: string, min = 0): Param => ({ key, label, min, max: 1, step: 0.005, show: 100, unit: '%' });
const db = (key: string, label: string, min: number, max: number): Param => ({ key, label, min, max, step: 0.5, unit: ' dB' });
const ms = (key: string, label: string, min: number, max: number, step = 1): Param => ({ key, label, min, max, step, unit: ' ms' });

export const VIDEO_EFFECTS: EffectKind<VideoEffect>[] = [
  {
    kind: 'color',
    name: 'Color',
    about: 'Brightness, contrast, saturation, hue, a tint and opacity.',
    make: () => ({ kind: 'color', brightness: 0, contrast: 1, saturation: 1, hue: 0, tint: '#ffffff', tintAmount: 0, opacity: 1 }),
    params: [
      percent('brightness', 'Brightness', 1, -1),
      percent('contrast', 'Contrast', 2),
      percent('saturation', 'Saturation', 2),
      { key: 'hue', label: 'Hue', min: -180, max: 180, step: 1, unit: '°' },
      percent('tintAmount', 'Tint'),
      percent('opacity', 'Opacity'),
    ],
  },
  {
    kind: 'sharpen',
    name: 'Sharpness',
    about: 'Brings out edges: for a soft camera or a picture drawn larger than it is.',
    make: () => ({ kind: 'sharpen', amount: 0.5 }),
    params: [percent('amount', 'Amount', 2)],
  },
  {
    kind: 'crop',
    name: 'Crop',
    about: 'Cuts the edges away. What is left is the source from then on.',
    make: () => ({ kind: 'crop', left: 0, top: 0, right: 0, bottom: 0 }),
    params: [percent('left', 'Left', 0.95), percent('top', 'Top', 0.95), percent('right', 'Right', 0.95), percent('bottom', 'Bottom', 0.95)],
    whole: true,
  },
  {
    kind: 'mask',
    name: 'Mask',
    about: 'Keeps a shape, or what an image says: its white stays, its black goes.',
    make: () => ({ kind: 'mask', shape: 'ellipse', image: null, feather: 0, radius: 0.1, invert: false, x: 0.5, y: 0.5, w: 1, h: 1 }),
    params: [place('x', 'Horizontal position'), place('y', 'Vertical position'), place('w', 'Width', 0.01), place('h', 'Height', 0.01), percent('feather', 'Soft edge', 0.5), percent('radius', 'Corner radius', 0.5)],
    // A mask has a place and a size of its own.
    whole: true,
  },
  {
    kind: 'chromaKey',
    name: 'Chroma key',
    about: 'Makes one color see-through: a green screen.',
    make: () => ({ kind: 'chromaKey', color: '#00ff00', similarity: 0.4, smoothness: 0.08, spill: 0.1 }),
    params: [percent('similarity', 'Similarity'), percent('smoothness', 'Smoothness'), percent('spill', 'Spill reduction')],
  },
  {
    kind: 'levels',
    name: 'Levels',
    about: 'A camera’s corrections: exposure, white balance, highlights and shadows, the black and white points and gamma.',
    make: () => ({ kind: 'levels', exposure: 0, temperature: 0, tint: 0, highlights: 0, shadows: 0, black: 0, white: 1, gamma: 1 }),
    params: [
      { key: 'exposure', label: 'Exposure', min: -3, max: 3, step: 0.05, unit: ' stops' },
      percent('temperature', 'Warmth', 1, -1),
      percent('tint', 'Green or magenta', 1, -1),
      percent('highlights', 'Highlights', 1, -1),
      percent('shadows', 'Shadows', 1, -1),
      percent('black', 'Black point', 0.5),
      percent('white', 'White point', 1, 0.5),
      { key: 'gamma', label: 'Gamma', min: 0.3, max: 3, step: 0.01 },
    ],
  },
  {
    kind: 'lut',
    name: 'Color table (LUT)',
    about: 'Every color looked up in a table: a look made elsewhere, from a .cube file or a picture of the table.',
    make: () => ({ kind: 'lut', image: null, amount: 1 }),
    params: [percent('amount', 'Amount')],
  },
  {
    kind: 'grayscale',
    name: 'Grayscale',
    about: 'Takes the color out.',
    make: () => ({ kind: 'grayscale', amount: 1 }),
    params: [percent('amount', 'Amount')],
  },
  {
    kind: 'blur',
    name: 'Blur',
    about: 'Soft all over: a background, or what is not to be read.',
    make: () => ({ kind: 'blur', radius: 0.02 }),
    params: [share('radius', 'Radius', 0.2)],
  },
  {
    kind: 'pixelate',
    name: 'Pixelate',
    about: 'Squares of one color each: hides what is under them.',
    make: () => ({ kind: 'pixelate', size: 0.02 }),
    params: [share('size', 'Square size', 0.1, 0.004)],
  },
  {
    kind: 'vignette',
    name: 'Vignette',
    about: 'Dark towards the corners.',
    make: () => ({ kind: 'vignette', amount: 0.5, radius: 0.6, softness: 0.4 }),
    params: [percent('amount', 'Amount'), percent('radius', 'Starts at', 1.2), percent('softness', 'Soft over', 1.2)],
  },
  {
    kind: 'dropShadow',
    name: 'Drop shadow',
    about: 'The source’s shape as a shadow behind it. It is drawn outside the source, so put it after a crop or a mask.',
    make: () => ({ kind: 'dropShadow', color: '#000000', opacity: 0.6, blur: 0.02, x: 0.01, y: 0.01 }),
    params: [percent('opacity', 'Opacity'), share('blur', 'Softness', 0.1), share('x', 'Horizontal position', 0.1, -0.1), share('y', 'Vertical position', 0.1, -0.1)],
    colors: [{ key: 'color', label: 'Color' }],
    whole: true,
  },
  {
    kind: 'outline',
    name: 'Outline',
    about: 'A line round the source’s shape, whatever a mask or a chroma key left of it.',
    make: () => ({ kind: 'outline', color: '#ffffff', opacity: 1, thickness: 0.01 }),
    params: [share('thickness', 'Thickness', 0.05, 0.002), percent('opacity', 'Opacity')],
    colors: [{ key: 'color', label: 'Color' }],
    whole: true,
  },
  {
    kind: 'glow',
    name: 'Glow',
    about: 'Light round the source’s shape.',
    make: () => ({ kind: 'glow', color: '#ffffff', strength: 2, distance: 0.03 }),
    params: [share('distance', 'Reach', 0.1), { key: 'strength', label: 'Strength', min: 0, max: 6, step: 0.1 }],
    colors: [{ key: 'color', label: 'Color' }],
    whole: true,
  },
  {
    kind: 'crt',
    name: 'CRT',
    about: 'An old television: a curved screen, scan lines, dark corners and noise.',
    make: () => ({ kind: 'crt', curvature: 0.3, scanlines: 0.5, vignette: 0.3, noise: 0.15 }),
    params: [percent('curvature', 'Curve'), percent('scanlines', 'Scan lines'), percent('vignette', 'Dark corners'), percent('noise', 'Noise')],
  },
  {
    kind: 'oldFilm',
    name: 'Old film',
    about: 'Sepia, grain, scratches and a flicker, 24 times a second.',
    make: () => ({ kind: 'oldFilm', sepia: 0.6, noise: 0.3, scratches: 0.4, vignette: 0.4 }),
    params: [percent('sepia', 'Sepia'), percent('noise', 'Grain'), percent('scratches', 'Scratches'), percent('vignette', 'Dark corners')],
  },
  {
    kind: 'glitch',
    name: 'Glitch',
    about: 'Slices of the picture jump aside and its colors come apart, now and then.',
    make: () => ({ kind: 'glitch', amount: 0.05, slices: 12, split: 0.4, speed: 1 }),
    params: [share('amount', 'How far', 0.3), { key: 'slices', label: 'Slices', min: 2, max: 60, step: 1 }, percent('split', 'Color split'), { key: 'speed', label: 'Speed', min: 0, max: 4, step: 0.1, unit: '×' }],
  },
  {
    kind: 'ascii',
    name: 'ASCII',
    about: 'The picture made of characters: the lighter a part, the fuller the character.',
    make: () => ({ kind: 'ascii', size: 0.03, atlas: null, count: 0, color: true, preset: 'standard', chars: ' .:-=+*#%@' }),
    params: [share('size', 'Character height', 0.1, 0.01)],
    toggles: [{ key: 'color', label: 'In the picture’s colors (off: white on black)' }],
  },
  {
    kind: 'dot',
    name: 'Dots',
    about: 'Dots, as print is made of.',
    make: () => ({ kind: 'dot', scale: 0.01, angle: 30, grayscale: true }),
    params: [share('scale', 'Dot size', 0.05, 0.004), { key: 'angle', label: 'Angle', min: 0, max: 90, step: 1, unit: '°' }],
    toggles: [{ key: 'grayscale', label: 'Black and white' }],
  },
];

export const AUDIO_EFFECTS: EffectKind<AudioEffect>[] = [
  {
    kind: 'gain',
    name: 'Gain',
    about: 'Louder or quieter, before the volume.',
    make: () => ({ kind: 'gain', db: 0 }),
    params: [db('db', 'Gain', -30, 30)],
  },
  {
    kind: 'noiseGate',
    name: 'Noise gate',
    about: 'Silence while the source is quieter than the threshold: a keyboard or a fan between sentences.',
    make: () => ({ kind: 'noiseGate', thresholdDb: -40, attackMs: 10, holdMs: 200, releaseMs: 150 }),
    params: [db('thresholdDb', 'Opens above', -80, 0), ms('attackMs', 'Opens in', 1, 200), ms('holdMs', 'Stays open', 0, 1000, 10), ms('releaseMs', 'Closes in', 10, 1000, 10)],
  },
  {
    kind: 'compressor',
    name: 'Compressor',
    about: 'Turns down what is louder than the threshold, so quiet and loud are nearer each other.',
    make: () => ({ kind: 'compressor', thresholdDb: -18, ratio: 4, attackMs: 6, releaseMs: 120, makeupDb: 0 }),
    params: [
      db('thresholdDb', 'Threshold', -60, 0),
      { key: 'ratio', label: 'Ratio', min: 1, max: 20, step: 0.5, unit: ' : 1' },
      ms('attackMs', 'Attack', 1, 200),
      ms('releaseMs', 'Release', 10, 1000, 10),
      db('makeupDb', 'Make-up gain', 0, 24),
    ],
  },
  {
    kind: 'limiter',
    name: 'Limiter',
    about: 'Nothing gets louder than the ceiling.',
    make: () => ({ kind: 'limiter', ceilingDb: -1, releaseMs: 60 }),
    params: [db('ceilingDb', 'Ceiling', -20, 0), ms('releaseMs', 'Release', 10, 500, 10)],
  },
  {
    kind: 'equalizer',
    name: 'Equalizer',
    about: 'Bass, middle and treble, each up or down.',
    make: () => ({ kind: 'equalizer', lowDb: 0, midDb: 0, highDb: 0 }),
    params: [db('lowDb', 'Bass', -20, 20), db('midDb', 'Middle', -20, 20), db('highDb', 'Treble', -20, 20)],
  },
  {
    kind: 'highPass',
    name: 'High-pass',
    about: 'Takes out what is lower than a frequency: rumble, a desk being knocked.',
    make: () => ({ kind: 'highPass', hz: 80 }),
    params: [{ key: 'hz', label: 'Cuts below', min: 20, max: 500, step: 5, unit: ' Hz' }],
  },
  {
    kind: 'noiseSuppression',
    name: 'Noise suppression',
    about: 'Turns down what is not a voice, while you talk too: a fan, a PC, the street. For a microphone; it has nothing to set.',
    make: () => ({ kind: 'noiseSuppression' }),
    params: [],
  },
  {
    kind: 'leaveOut',
    name: 'Leave out apps',
    about: 'Takes apps out of what this PC plays: the ones that are audio sources of their own, so they are not heard twice, and any you pick below. While it leaves any out, an app is heard half a second after it starts to play, and Windows’ own system sounds are not heard.',
    make: () => ({ kind: 'leaveOut', sources: true, apps: [] }),
    params: [],
    toggles: [{ key: 'sources', label: 'Leave out the other audio sources' }],
    sources: ['desktop'],
  },
];

/** How a slider's value reads: "40%", "-18 dB". */
export function shown(p: Param, value: number): string {
  const v = value * (p.show ?? 1);
  const digits = p.step * (p.show ?? 1) < 1 ? 1 : 0;
  return `${v.toFixed(digits).replace(/\.0$/, '')}${p.unit ?? ''}`;
}
