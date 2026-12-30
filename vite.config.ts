import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

// Tauri conventions: fixed port (strictPort so devCsp's ws:// entry is
// truthful), no clearScreen so cargo output stays visible.
export default defineConfig({
  test: {
    // Playwright owns e2e/ — vitest must not pick those specs up.
    exclude: ["e2e/**", "node_modules/**", "dist/**"],
  },
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    target: 'es2022',
    outDir: 'dist',
  },
});
