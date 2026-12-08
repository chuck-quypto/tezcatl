// Usage: node scripts/make-installer-art.mjs
// Needs Playwright with Chromium (not a project dependency: `npm i -g playwright`).
//
// Draws the Windows installer's welcome sidebar (164 x 314) and page header (150 x 57) from the
// obsidian mirror artwork, and writes them as the 24-bit BMPs NSIS expects.
/* global Image, document */
import { chromium } from 'playwright';
import { readFileSync, writeFileSync } from 'node:fs';

const data = (file) => `data:image/png;base64,${readFileSync(file).toString('base64')}`;
const mirror = data('art/obsidian-mirror/masters/01-mirror-drift-transparent.png');
const monogram = data('art/brand/cnd-monogram-hybrid-transparent.png');

const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH || undefined });
const page = await browser.newPage();
const draw = (width, height, scene) => page.evaluate(async ({ width, height, scene, mirror, monogram }) => {
  const load = async (src) => { const image = new Image(); image.src = src; await image.decode(); return image; };
  const canvas = document.createElement('canvas');
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext('2d');
  context.imageSmoothingQuality = 'high';
  // The transparent master's disc spans x 118-1118 and y 128-1128 of its 1254 px canvas.
  const disc = (image, x, y, size) => context.drawImage(image, 118, 128, 1000, 1000, x, y, size, size);
  if (scene === 'sidebar') {
    const ground = context.createLinearGradient(0, 0, 0, height);
    ground.addColorStop(0, '#0B1117');
    ground.addColorStop(1, '#05080B');
    context.fillStyle = ground;
    context.fillRect(0, 0, width, height);
    const glow = context.createRadialGradient(82, 118, 10, 82, 118, 110);
    glow.addColorStop(0, 'rgba(103, 232, 249, 0.10)');
    glow.addColorStop(1, 'rgba(103, 232, 249, 0)');
    context.fillStyle = glow;
    context.fillRect(0, 0, width, height);
    disc(await load(mirror), 16, 52, 132);
    // The brush monogram is black ink; light ink on a dark ground, as on chuckdudley.net.
    context.filter = 'invert(1) hue-rotate(180deg)';
    context.drawImage(await load(monogram), 52, 250, 60, 45);
    context.filter = 'none';
  } else {
    context.fillStyle = '#FFFFFF';
    context.fillRect(0, 0, width, height);
    disc(await load(mirror), width - 54, 5, 47);
  }
  return Array.from(context.getImageData(0, 0, width, height).data);
}, { width, height, scene, mirror, monogram });

// A bottom-up 24-bit BMP with rows padded to four bytes.
function bmp(width, height, rgba) {
  const row = Math.ceil((width * 3) / 4) * 4;
  const file = Buffer.alloc(54 + row * height);
  file.write('BM', 0, 'ascii');
  file.writeUInt32LE(file.length, 2);
  file.writeUInt32LE(54, 10);
  file.writeUInt32LE(40, 14);
  file.writeInt32LE(width, 18);
  file.writeInt32LE(height, 22);
  file.writeUInt16LE(1, 26);
  file.writeUInt16LE(24, 28);
  file.writeUInt32LE(row * height, 34);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const from = (y * width + x) * 4;
      const to = 54 + (height - 1 - y) * row + x * 3;
      file[to] = rgba[from + 2];
      file[to + 1] = rgba[from + 1];
      file[to + 2] = rgba[from];
    }
  }
  return file;
}

writeFileSync('src-tauri/installer/sidebar.bmp', bmp(164, 314, await draw(164, 314, 'sidebar')));
writeFileSync('src-tauri/installer/header.bmp', bmp(150, 57, await draw(150, 57, 'header')));
await browser.close();
console.log('src-tauri/installer/sidebar.bmp, src-tauri/installer/header.bmp');
