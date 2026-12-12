// The app's icons: the SVG files in the project's `Icons` folder, built into the app.
// Each uses `currentColor`, so it takes the color of the text around it. To change one,
// replace its file (same name) and rebuild; a name with no file shows as a red crossed
// box.
//
// The icons are drawn with 1-unit lines, so a dot drawn as a zero-length line (`h.01`,
// as in the tunnel icon's three dots) would be a single pixel. Each such dot is drawn
// again as a small filled circle.
const files = import.meta.glob('../../../../Icons/*.svg', { query: '?raw', import: 'default', eager: true }) as Record<string, string>;

const DOT_RADIUS = 1;
const TOKENS = /[MmLlHhVvCcSsQqTtAaZz]|-?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?/g;
const PARAMS: Record<string, number> = { m: 2, l: 2, h: 1, v: 1, c: 6, s: 4, q: 4, t: 2, a: 7, z: 0 };

/** The dots in a path: sub-paths that are one move and one line too short to see. */
export function pathDots(d: string): [number, number][] {
  const tokens = d.match(TOKENS) ?? [];
  const dots: [number, number][] = [];
  let cmd = '';
  let [x, y, startX, startY] = [0, 0, 0, 0];
  let sub: { x: number; y: number; segments: number; tiny: boolean } | null = null;
  const close = () => sub && sub.segments === 1 && sub.tiny && dots.push([sub.x, sub.y]);
  let i = 0;
  while (i < tokens.length) {
    if (/[a-z]/i.test(tokens[i])) cmd = tokens[i++];
    else if (!cmd) break;
    const lower = cmd.toLowerCase();
    const rel = cmd === lower;
    if (lower === 'z') {
      [x, y] = [startX, startY];
      if (sub) (sub.segments++, (sub.tiny = false));
      continue;
    }
    const n = PARAMS[lower];
    const a = tokens.slice(i, i + n).map(Number);
    i += n;
    if (n === undefined || a.length < n || a.some(Number.isNaN)) break;
    if (lower === 'm') {
      close();
      [x, y] = rel ? [x + a[0], y + a[1]] : [a[0], a[1]];
      [startX, startY] = [x, y];
      sub = { x, y, segments: 0, tiny: true };
      cmd = rel ? 'l' : 'L';
      continue;
    }
    let [nx, ny] = [x, y];
    if (lower === 'h') nx = rel ? x + a[0] : a[0];
    else if (lower === 'v') ny = rel ? y + a[0] : a[0];
    else [nx, ny] = rel ? [x + a[n - 2], y + a[n - 1]] : [a[n - 2], a[n - 1]];
    if (sub) {
      sub.segments++;
      if (!'lhv'.includes(lower) || Math.hypot(nx - x, ny - y) > 0.05) sub.tiny = false;
    }
    [x, y] = [nx, ny];
  }
  close();
  return dots;
}

const icons: Record<string, string> = {};
for (const [path, file] of Object.entries(files)) {
  const name = path.split('/').pop()!.replace(/\.svg$/, '');
  let svg = file
    .replace(/<!--[\s\S]*?-->/g, '')
    .replace(/\swidth="[^"]*"/, ' width="100%"')
    .replace(/\sheight="[^"]*"/, ' height="100%"')
    .trim();
  const dots = [...svg.matchAll(/\sd="([^"]*)"/g)].flatMap((m) => pathDots(m[1]));
  if (dots.length) {
    const circles = dots.map(([cx, cy]) => `<circle cx="${cx}" cy="${cy}" r="${DOT_RADIUS}" fill="currentColor" stroke="none"/>`).join('');
    svg = svg.replace(/<\/svg>$/, `${circles}</svg>`);
  }
  icons[name] = svg;
}

export type IconName =
  | 'anchor-watch-logo'
  | 'brush-cleaning'
  | 'camera'
  | 'camera-off'
  | 'check'
  | 'crosshair'
  | 'chevron-down'
  | 'chevron-left'
  | 'chevron-right'
  | 'chevron-up'
  | 'chevrons-left-right-ellipsis'
  | 'circle-loading'
  | 'circle-plus'
  | 'circle-x'
  | 'clip'
  | 'component'
  | 'copy'
  | 'debug'
  | 'debug-off'
  | 'download'
  | 'edit'
  | 'effect'
  | 'eye'
  | 'eye-off'
  | 'fast-forward'
  | 'file'
  | 'flip-horizontal'
  | 'flip-vertical'
  | 'folder'
  | 'gamepad'
  | 'gamepad-off'
  | 'grip-vertical'
  | 'headphone-off'
  | 'keyboard'
  | 'keyboard-off'
  | 'headphones'
  | 'link'
  | 'live'
  | 'live-off'
  | 'lock'
  | 'llm'
  | 'logs'
  | 'maximize'
  | 'megaphone'
  | 'message-square-more'
  | 'message-square-plus'
  | 'messages-square'
  | 'mic'
  | 'mic-off'
  | 'minimize'
  | 'monitor'
  | 'mouse'
  | 'mouse-off'
  | 'music'
  | 'music-off'
  | 'twitch'
  | 'youtube'
  | 'kick'
  | 'muted'
  | 'pause'
  | 'phone-off'
  | 'play'
  | 'plug'
  | 'poll'
  | 'pop-out-player'
  | 'refresh'
  | 'rewind'
  | 'rotate-left'
  | 'rss'
  | 'screen-share'
  | 'screen-share-off'
  | 'send'
  | 'settings'
  | 'smile'
  | 'square'
  | 'square-arrow-out'
  | 'sticker'
  | 'trash'
  | 'upload'
  | 'user-plus'
  | 'user-x'
  | 'unlock'
  | 'users'
  | 'window'
  | 'volume-max'
  | 'volume-mid'
  | 'volume-min'
  | 'zoom-in'
  | 'zoom-out';

const MISSING = '<svg viewBox="0 0 24 24" width="100%" height="100%" fill="none" stroke="#ff0000" stroke-width="2"><rect x="3" y="3" width="18" height="18" rx="3"/><path d="M3 3l18 18M21 3L3 21"/></svg>';

export function iconSvg(name: IconName): string {
  return icons[name] ?? MISSING;
}

/**
 * The volume icon for a slider's setting (0 to 1): muted at nothing or when muted, then
 * low, middle and full by thirds.
 */
export function volumeIcon(level: number, muted = false): IconName {
  if (muted || level <= 0) return 'muted';
  return level <= 1 / 3 ? 'volume-min' : level <= 2 / 3 ? 'volume-mid' : 'volume-max';
}
