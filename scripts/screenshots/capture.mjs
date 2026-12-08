// Usage: npx vite --config scripts/screenshots/vite.config.ts, then in another terminal
//   node scripts/screenshots/capture.mjs docs/assets/today.png
// Needs Playwright with Chromium (not a project dependency: `npm i -g playwright`).
import { chromium } from 'playwright'

const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined })
const page = await browser.newPage({ viewport: { width: 1280, height: 860 }, deviceScaleFactor: 2 })
const morning = new Date()
morning.setHours(10, 15, 0, 0)
await page.clock.setFixedTime(morning)
await page.goto('http://127.0.0.1:1421/')
await page.waitForTimeout(2500)
await page.screenshot({ path: process.argv[2] ?? 'today.png' })
await browser.close()
