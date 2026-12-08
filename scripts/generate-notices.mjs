// Usage: node scripts/generate-notices.mjs [x86_64-pc-windows-msvc|aarch64-apple-darwin|x86_64-unknown-linux-gnu]
//
// Writes the third-party notices for one release target from the locked dependency graphs:
// Windows to THIRD-PARTY-NOTICES.txt and licenses/inventory.json, macOS under licenses/macos/ and
// Linux under licenses/linux/.
// Run it after `npm ci` and `cargo fetch --locked`; release builds check the output is unchanged.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import assert from 'node:assert/strict';

// Build dependencies are included conservatively; none of these upstream packages is modified.
const root = resolve(import.meta.dirname, '..');
const target = process.argv[2] ?? 'x86_64-pc-windows-msvc';
assert(['x86_64-pc-windows-msvc', 'aarch64-apple-darwin', 'x86_64-unknown-linux-gnu'].includes(target), 'Qualify notices for this target first');
const mac = target === 'aarch64-apple-darwin';
const linux = target === 'x86_64-unknown-linux-gnu';
const output = mac ? join(root, 'licenses/macos') : linux ? join(root, 'licenses/linux') : root;
mkdirSync(output, { recursive: true });
const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--manifest-path', join(root, 'src-tauri/Cargo.toml'), '--format-version', '1', '--locked', '--offline', '--filter-platform', target], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }));
const nodes = new Map(metadata.resolve.nodes.map(node => [node.id, node]));
const selected = new Set();
function visit(id) {
  if (selected.has(id)) return;
  selected.add(id);
  for (const dep of nodes.get(id)?.deps ?? []) if (dep.dep_kinds.some(kind => kind.kind !== 'dev')) visit(dep.pkg);
}
visit(metadata.resolve.root);
const packages = metadata.packages.filter(pkg => selected.has(pkg.id) && pkg.id !== metadata.resolve.root).sort((a, b) => `${a.name}@${a.version}`.localeCompare(`${b.name}@${b.version}`));
const supplemental = JSON.parse(readFileSync(join(root, 'licenses/supplemental.json'), 'utf8'))
  .filter(item => !(mac || linux) || item.packages || item.file.startsWith('Rust-'));
if (mac) supplemental.push(...JSON.parse(readFileSync(join(root, 'licenses/macos/supplemental.json'), 'utf8')));
if (linux && existsSync(join(root, 'licenses/linux/supplemental.json'))) supplemental.push(...JSON.parse(readFileSync(join(root, 'licenses/linux/supplemental.json'), 'utf8')));
const sections = [];
const inventory = [];
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const canonical = file => readFileSync(join(root, file), 'utf8').replaceAll('\r\n', '\n');
function add(label, source, files) {
  assert(files.length, `No license text found for ${label}`);
  sections.push(`\n${'='.repeat(78)}\n${label}\nSource: ${source}\n`);
  return files.map(file => {
    const bytes = readFileSync(file.path);
    assert(bytes.length > 0, `Empty notice: ${file.path}`);
    sections.push(`\n--- ${file.label} ---\n${bytes.toString('utf8')}\n`);
    return { file: file.label, sha256: hash(bytes) };
  });
}
function noticeFiles(directory, base = directory, deep = true) {
  // Byte order on every host, so each target's output is the same wherever it is generated.
  return readdirSync(directory, { withFileTypes: true })
    .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
    .flatMap(entry => {
      const path = join(directory, entry.name);
      if (entry.isDirectory()) return deep && entry.name !== 'node_modules' ? noticeFiles(path, base) : [];
      return entry.isFile() && /^(licen[cs]e|copying|notice|copyright)([._-]|$)/i.test(entry.name) && !/\.(rs|c|h|nsh|js|ts|d\.ts)$/i.test(entry.name)
        ? [{ path, label: relative(base, path).replaceAll('\\', '/') }] : [];
    });
}
for (const pkg of packages) {
  const id = `${pkg.name}@${pkg.version}`;
  const source = `https://crates.io/api/v1/crates/${pkg.name}/${pkg.version}/download`;
  const files = noticeFiles(dirname(pkg.manifest_path));
  for (const extra of supplemental.filter(item => item.packages?.includes(id))) files.push({ path: join(root, 'licenses', extra.file), label: extra.file });
  inventory.push({ name: pkg.name, version: pkg.version, license: pkg.license, source, repository: pkg.repository, notices: add(`${id} (${pkg.license})`, source, files) });
}
// The frontend bundles every production npm dependency.
const lock = JSON.parse(readFileSync(join(root, 'package-lock.json'), 'utf8'));
const npm = Object.entries(lock.packages)
  .filter(([path, pkg]) => path.startsWith('node_modules/') && !pkg.dev && !pkg.optional && !pkg.devOptional)
  .map(([path, pkg]) => ({ path, name: path.slice(path.lastIndexOf('node_modules/') + 'node_modules/'.length), ...pkg }))
  .sort((a, b) => `${a.name}@${a.version}`.localeCompare(`${b.name}@${b.version}`));
for (const pkg of npm) {
  const directory = join(root, pkg.path);
  assert(existsSync(directory), `Install locked npm dependencies first: ${pkg.name}`);
  const source = `https://www.npmjs.com/package/${pkg.name}/v/${pkg.version}`;
  const files = noticeFiles(directory, directory, false);
  for (const extra of supplemental.filter(item => item.packages?.includes(`npm:${pkg.name}@${pkg.version}`))) files.push({ path: join(root, 'licenses', extra.file), label: extra.file });
  inventory.push({ name: pkg.name, version: pkg.version, license: pkg.license, source, notices: add(`${pkg.name}@${pkg.version} (npm, ${pkg.license})`, source, files) });
}
for (const [name, file, source] of [
  ['Space Grotesk', 'space-grotesk', 'https://github.com/floriankarsten/space-grotesk'],
  ['Geist', 'geist', 'https://github.com/vercel/geist-font'],
  ['Geist Mono', 'geist-mono', 'https://github.com/vercel/geist-font'],
]) {
  const license = `${file}-LICENSE.txt`;
  inventory.push({ name, license: 'OFL-1.1', source, notices: add(name, source, [{ path: join(root, 'src/fonts', license), label: license }]) });
}
for (const item of supplemental.filter(item => !item.packages)) {
  inventory.push({ name: item.name, source: item.source, notices: add(item.name, item.source, [{ path: join(root, 'licenses', item.file), label: item.file }]) });
}
const header = `Tezcatl third-party notices\n\nTarget: ${target}\nGenerated with scripts/generate-notices.mjs from the locked Cargo and npm dependency graphs.\nIncludes build-time Rust dependencies conservatively, not just code linked into the app.\nDependencies are unmodified. Their licenses remain independent of Tezcatl's Apache 2.0 license.\n\nFor each Rust crate, the Source URL below downloads its exact published source package\nwithout charge. This includes MPL-2.0 components and preserves their source-code rights.\nRelease packages must preserve this source availability and include the unmodified\nMPL component archives described in licenses/README.md.\n\n${mac ? 'macOS provides WebKit. Coding agents and the GitHub CLI are not bundled.' : linux ? 'The system provides WebKitGTK and GTK. Coding agents and the GitHub CLI are not bundled.' : 'Microsoft WebView2 Runtime is installed and updated separately by Microsoft.\nThe linked WebView2 SDK loader terms are included below. Coding agents and the GitHub CLI are not bundled.'}\n`;
writeFileSync(join(output, 'THIRD-PARTY-NOTICES.txt'), header + sections.join(''));
writeFileSync(mac || linux ? join(output, 'inventory.json') : join(root, 'licenses/inventory.json'), JSON.stringify({ target, cargoLockSha256: hash(canonical('src-tauri/Cargo.lock')), npmLockSha256: hash(canonical('package-lock.json')), packages: inventory }, null, 2) + '\n');
console.log(`Wrote ${target} notices for ${packages.length} Rust packages, ${npm.length} npm packages and ${supplemental.filter(item => !item.packages).length} supplemental components.`);
