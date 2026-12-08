// Usage: node scripts/render-icons.mjs (after node scripts/make-icon.mjs)
//
// Renders every icon size with `tauri icon`, then swaps in the simplified small-size art for 48 px
// and below: the loose PNGs, the small frames of icon.ico and icon.icns, and the in-app masthead mark.
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const icons = 'src-tauri/icons';
const tauri = (source, out) => execFileSync('npx', ['tauri', 'icon', source, '-o', out], { stdio: 'ignore', shell: process.platform === 'win32' });
const work = mkdtempSync(join(tmpdir(), 'tezcatl-icons-'));
try {
  tauri(join(icons, 'app-icon.png'), icons);
  // Tezcatl has no mobile apps.
  for (const folder of ['android', 'ios']) rmSync(join(icons, folder), { recursive: true, force: true });
  const small = join(work, 'small');
  tauri(join(icons, 'app-icon-small.svg'), small);
  for (const file of ['32x32.png', 'Square30x30Logo.png', 'Square44x44Logo.png']) copyFileSync(join(small, file), join(icons, file));
  copyFileSync(join(small, '64x64.png'), 'src/assets/tezcatl-mark.png');

  // Exact pixel sizes, each drawn from the art meant for it.
  const sized = {};
  const render = (file, size) => {
    const out = join(work, `${file}-${size}`);
    execFileSync('npx', ['tauri', 'icon', join(icons, file), '-o', out, '-p', String(size)], { stdio: 'ignore', shell: process.platform === 'win32' });
    return readFileSync(join(out, `${size}x${size}.png`));
  };
  for (const size of [16, 24, 32, 48]) sized[size] = render('app-icon-small.svg', size);
  for (const size of [64, 128, 256, 512, 1024]) sized[size] = render('app-icon.png', size);

  // ICO with PNG frames: a 6-byte header, a 16-byte entry per frame, then the PNGs.
  const icoSizes = [16, 24, 32, 48, 64, 256];
  const header = Buffer.alloc(6 + 16 * icoSizes.length);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(icoSizes.length, 4);
  let offset = header.length;
  icoSizes.forEach((size, i) => {
    const at = 6 + 16 * i;
    header.writeUInt8(size % 256, at);
    header.writeUInt8(size % 256, at + 1);
    header.writeUInt16LE(1, at + 4);
    header.writeUInt16LE(32, at + 6);
    header.writeUInt32LE(sized[size].length, at + 8);
    header.writeUInt32LE(offset, at + 12);
    offset += sized[size].length;
  });
  writeFileSync(join(icons, 'icon.ico'), Buffer.concat([header, ...icoSizes.map(size => sized[size])]));

  // ICNS with PNG entries; the 1x and 2x types share sizes (32 is both icp5 and ic11).
  const icnsTypes = [['icp4', 16], ['icp5', 32], ['ic11', 32], ['icp6', 64], ['ic12', 64], ['ic07', 128], ['ic08', 256], ['ic13', 256], ['ic09', 512], ['ic14', 512], ['ic10', 1024]];
  const entries = icnsTypes.map(([type, size]) => {
    const head = Buffer.alloc(8);
    head.write(type, 0, 'ascii');
    head.writeUInt32BE(8 + sized[size].length, 4);
    return Buffer.concat([head, sized[size]]);
  });
  const icnsHead = Buffer.alloc(8);
  icnsHead.write('icns', 0, 'ascii');
  icnsHead.writeUInt32BE(8 + entries.reduce((total, entry) => total + entry.length, 0), 4);
  writeFileSync(join(icons, 'icon.icns'), Buffer.concat([icnsHead, ...entries]));
} finally {
  rmSync(work, { recursive: true, force: true });
}
console.log(`${icons} and src/assets/tezcatl-mark.png`);
