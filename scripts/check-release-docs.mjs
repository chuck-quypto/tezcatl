// Checks license metadata, bundled notices and every relative link in the Markdown docs.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';

const root = resolve(import.meta.dirname, '..');
const read = file => readFileSync(join(root, file), 'utf8');
const json = file => JSON.parse(read(file));
const hash = text => createHash('sha256').update(text).digest('hex');
assert(read('LICENSE').includes('Apache License'));
assert(read('NOTICE').includes('Copyright 2026 Chuck Dudley'));
for (const file of ['THIRD-PARTY-NOTICES.txt', 'licenses/macos/THIRD-PARTY-NOTICES.txt', 'licenses/linux/THIRD-PARTY-NOTICES.txt']) {
  assert(read(file).includes("Tezcatl's Apache 2.0 license"), `${file} license header`);
}
for (const file of ['licenses/inventory.json', 'licenses/macos/inventory.json', 'licenses/linux/inventory.json']) {
  assert.equal(json(file).cargoLockSha256, hash(read('src-tauri/Cargo.lock').replaceAll('\r\n', '\n')), `${file}: regenerate notices for the current Cargo.lock`);
  assert.equal(json(file).npmLockSha256, hash(read('package-lock.json').replaceAll('\r\n', '\n')), `${file}: regenerate notices for the current package-lock.json`);
}
assert.equal(json('package.json').license, 'Apache-2.0');
assert.equal(json('package.json').private, true, 'package.json must not publish to npm');
assert.equal(json('package-lock.json').packages[''].license, 'Apache-2.0');
assert.match(read('src-tauri/Cargo.toml'), /^license = "Apache-2.0"$/m);
// Harnesses update a plugin only when its version changes, so it moves with the app.
for (const file of ['plugins/tezcatl/.claude-plugin/plugin.json', 'plugins/tezcatl/.codex-plugin/plugin.json']) {
  assert.equal(json(file).version, json('package.json').version, `${file}: use the app version`);
}
const resources = json('src-tauri/tauri.conf.json').bundle.resources;
for (const file of ['LICENSE', 'NOTICE', 'THIRD-PARTY-NOTICES.txt']) {
  assert.equal(resources[`../${file}`], file, `Installers must include ${file}`);
}
const tracked = execFileSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8' }).split('\0');
const docs = tracked.filter(file => file.endsWith('.md') && !file.startsWith('licenses/') && existsSync(join(root, file)));
const failures = [];
for (const file of docs) {
  for (const match of read(file).matchAll(/!?\[[^\]]*\]\(([^)]+)\)/g)) {
    const target = match[1].replace(/^<|>$/g, '').split('#')[0];
    if (!target || /^[a-z]+:/i.test(target)) continue;
    if (!existsSync(resolve(root, dirname(file), decodeURIComponent(target)))) failures.push(`${file}: missing ${target}`);
  }
}
assert.deepEqual(failures, [], 'Broken documentation links');
console.log(`PASS license metadata, bundled notices and links in ${docs.length} Markdown files`);
