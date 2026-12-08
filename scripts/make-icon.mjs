// Usage: node scripts/make-icon.mjs, then node scripts/render-icons.mjs
// Needs Playwright with Chromium (not a project dependency: `npm i -g playwright`).
//
// Builds the Tezcatl app icon from the obsidian mirror artwork in art/obsidian-mirror:
// - src-tauri/icons/app-icon.png: the detailed Drift mirror cut out of its square master as a
//   transparent disc, for 64 px and up. A baked square background would show as a box in the
//   Windows taskbar and the macOS Dock.
// - src-tauri/icons/app-icon-small.svg: the simplified three-ribbon drawing, for 48 px and below,
//   where the detailed mist turns to grey haze.
/* global Image, document */
import { chromium } from 'playwright';
import { copyFileSync, readFileSync, writeFileSync } from 'node:fs';

const master = 'art/obsidian-mirror/masters/06-appicon-drift-on-light.png';
// The disc in the 1254 px master: its centre and the outer edge of the rim.
const disc = { x: 619, y: 617, r: 470 };
const size = 1024;
const radius = 448; // the disc's radius in the 1024 px icon, leaving room for the platform's margin

const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined });
const page = await browser.newPage();
const png = await page.evaluate(async ({ src, disc, size, radius }) => {
  const image = new Image();
  image.src = src;
  await image.decode();
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = size;
  const context = canvas.getContext('2d');
  context.beginPath();
  context.arc(size / 2, size / 2, radius, 0, Math.PI * 2);
  context.clip();
  context.drawImage(image, disc.x - disc.r, disc.y - disc.r, disc.r * 2, disc.r * 2, size / 2 - radius, size / 2 - radius, radius * 2, radius * 2);
  return canvas.toDataURL('image/png').split(',')[1];
}, { src: `data:image/png;base64,${readFileSync(master).toString('base64')}`, disc, size, radius });
await browser.close();

writeFileSync('src-tauri/icons/app-icon.png', Buffer.from(png, 'base64'));
copyFileSync('art/obsidian-mirror/vector/mirror-icon-on-dark.svg', 'src-tauri/icons/app-icon-small.svg');
console.log('src-tauri/icons/app-icon.png, src-tauri/icons/app-icon-small.svg');
