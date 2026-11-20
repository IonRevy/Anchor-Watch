// Builds crates/aw-denoise/wasm for the page and puts it where the page loads it from
// (public/denoise/denoise.wasm). Needs `rustup target add wasm32-unknown-unknown` once.
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const crate = join(here, '..', '..', '..', 'crates', 'aw-denoise', 'wasm');
execFileSync('cargo', ['build', '--release', '--target', 'wasm32-unknown-unknown'], { cwd: crate, stdio: 'inherit' });
const built = join(crate, 'target', 'wasm32-unknown-unknown', 'release', 'aw_denoise_wasm.wasm');
const to = join(here, '..', 'public', 'denoise', 'denoise.wasm');
mkdirSync(dirname(to), { recursive: true });
copyFileSync(built, to);
console.log(`denoise.wasm: ${statSync(to).size} bytes`);
