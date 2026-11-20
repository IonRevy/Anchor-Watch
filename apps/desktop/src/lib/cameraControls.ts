// A camera's own settings (brightness, exposure, focus, zoom...): changed in the camera
// itself, so the same wherever that camera is shown, and saved by camera on this PC.

import { invoke, isTauri } from '@tauri-apps/api/core';

export interface CameraControl {
  /** What it is saved under: "brightness", "exposure"... */
  key: string;
  name: string;
  min: number;
  max: number;
  step: number;
  default: number;
  value: number;
  /** The camera sets it itself; null for a setting with no such mode. */
  auto: boolean | null;
}

export interface CameraControls {
  /** The camera is open, so its settings can be read and changed. */
  open: boolean;
  controls: CameraControl[];
}

// Stand-ins for layout work in a browser.
const sample = (): CameraControl[] => [
  { key: 'brightness', name: 'Brightness', min: 0, max: 255, step: 1, default: 128, value: 128, auto: null },
  { key: 'whiteBalance', name: 'White balance', min: 2000, max: 7500, step: 10, default: 4000, value: 4030, auto: true },
  { key: 'exposure', name: 'Exposure', min: -11, max: -2, step: 1, default: -5, value: -4, auto: true },
  { key: 'backlight', name: 'Backlight compensation', min: 0, max: 1, step: 1, default: 1, value: 1, auto: null },
  { key: 'zoom', name: 'Zoom', min: 100, max: 500, step: 1, default: 100, value: 100, auto: null },
];
let mock = sample();

/** The settings camera `id` offers, as they are now; `open` false while nothing has it open. */
export async function cameraControls(id: string): Promise<CameraControls> {
  if (!isTauri()) return { open: true, controls: structuredClone(mock) };
  return invoke<CameraControls>('camera_controls', { id });
}

/** Gives one setting a value, or has the camera set it itself. Gives the setting as it then is. */
export async function setCameraControl(id: string, key: string, value: number, auto: boolean): Promise<CameraControl> {
  if (!isTauri()) {
    const c = mock.find((m) => m.key === key)!;
    c.value = value;
    if (c.auto !== null) c.auto = auto;
    return { ...c };
  }
  return invoke<CameraControl>('set_camera_control', { id, key, value: Math.round(value), auto });
}

/** Puts every setting back to the camera's own default. */
export async function resetCameraControls(id: string): Promise<CameraControls> {
  if (!isTauri()) {
    mock = sample();
    return { open: true, controls: structuredClone(mock) };
  }
  return invoke<CameraControls>('reset_camera_controls', { id });
}

/** A setting's value as it is shown: the two that have a unit get it. */
export function shownValue(c: CameraControl, value = c.value): string {
  if (c.key === 'whiteBalance') return `${value} K`;
  if (c.key === 'zoom') return `${(value / 100).toFixed(1)}×`;
  if (c.key === 'backlight' && c.max === 1) return value ? 'On' : 'Off';
  // Windows counts exposure in powers of two of a second: -5 is 1/32 s.
  if (c.key === 'exposure' && c.max <= 0) return value < 0 ? `1/${2 ** -value} s` : `${2 ** value} s`;
  return String(value);
}
