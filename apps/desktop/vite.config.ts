import { svelte } from '@sveltejs/vite-plugin-svelte';
import { defineConfig } from 'vite';

// Tauri expects a fixed dev server port and serves the built files from dist/.
export default defineConfig({
  plugins: [svelte()],
  clearScreen: false,
  envPrefix: ['VITE_', 'TAURI_ENV_'],
  // WebView2 is current Chromium, so no older-browser transforms are needed.
  build: { target: 'chrome120' },
  // The icons live in the project's Icons folder, outside the front end.
  server: { port: 1420, strictPort: true, fs: { allow: ['..', '../../../Icons'] } },
});
