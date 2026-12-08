// Serves the real UI with sample data: npx vite --config scripts/screenshots/vite.config.ts
import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'

const here = (file: string) => fileURLToPath(new URL(file, import.meta.url))
export default defineConfig({
  root: here('../..'),
  plugins: [react(), tailwindcss()],
  resolve: { alias: { '@tauri-apps/api/core': here('tauri-core.ts'), '@tauri-apps/api/event': here('tauri-event.ts'), '@tauri-apps/api/window': here('tauri-window.ts') } },
  server: { host: '127.0.0.1', port: 1421, strictPort: true },
})
