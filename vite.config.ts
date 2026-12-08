import { defineConfig } from 'vitest/config'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: { port: 1420, strictPort: true },
  clearScreen: false,
  // Whole-journey UI tests take 1–2 s alone and passed 5 s when the PC was busy (for example during
  // a Rust build), so they get more room.
  test: { include: ['src/**/*.test.{ts,tsx}', 'plugins/**/*.test.ts'], environment: 'jsdom', setupFiles: ['./src/test-setup.ts'], testTimeout: 15_000 },
})
