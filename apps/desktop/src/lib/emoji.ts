// Every emoji that is one character and drawn in color by default, for pickers: faces
// and people first, then animals, food, places, things and symbols, as Unicode orders
// them. Which exist is asked of the browser, so newer ones appear as it learns them.

const RANGES: [number, number][] = [
  [0x1f600, 0x1f64f],
  [0x1f910, 0x1f9ff],
  [0x1fa70, 0x1faff],
  [0x1f400, 0x1f4ff],
  [0x1f300, 0x1f3fa],
  [0x1f500, 0x1f5ff],
  [0x1f680, 0x1f6ff],
  [0x2600, 0x27bf],
  [0x2b00, 0x2bff],
  [0x231a, 0x23ff],
];
/** Drawn as text unless asked otherwise, and too well used to leave out. */
const EXTRA = ['❤️', '☀️', '☁️', '☂️', '✈️', '✌️', '☠️', '☢️', '♻️', '⚠️'];

let all: string[] | null = null;

export function allEmoji(): string[] {
  if (all) return all;
  const color = /^\p{Emoji_Presentation}$/u;
  const found: string[] = [];
  for (const [from, to] of RANGES) {
    for (let code = from; code <= to; code++) {
      const c = String.fromCodePoint(code);
      if (color.test(c)) found.push(c);
    }
  }
  all = [...found, ...EXTRA];
  return all;
}
