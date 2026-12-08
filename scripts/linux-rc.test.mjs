import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { checkDeb, stageLinuxCandidate } from './linux-rc.mjs';

const sha = 'a'.repeat(40);
const request = {
  GITHUB_SHA: sha, REQUESTED_SHA: sha, REPOSITORY_PRIVATE: 'true',
  ATTEST_PUBLIC: 'false', PUBLIC_ATTESTATIONS_ENABLED: '',
};
const lock = '[[package]]\nname = "tezcatl"\nversion = "1.0.0"\n';
const good = {
  name: 'tezcatl', version: '1.0.0', architecture: 'amd64', depends: 'libwebkit2gtk-4.1-0, libgtk-3-0',
  paths: ['/usr/bin/tezcatl', '/usr/bin/tezcatl-cli', '/usr/share/applications/Tezcatl.desktop', '/usr/lib/Tezcatl/pi/tezcatl.ts', '/usr/lib/Tezcatl/THIRD-PARTY-NOTICES.txt'],
};

test('the package must install the app, the CLI on PATH and a desktop entry', () => {
  checkDeb(good, '1.0.0');
  assert.throws(() => checkDeb({ ...good, paths: good.paths.filter(path => path !== '/usr/bin/tezcatl-cli') }, '1.0.0'), /tezcatl-cli/);
  assert.throws(() => checkDeb({ ...good, architecture: 'arm64' }, '1.0.0'), /architecture/);
  assert.throws(() => checkDeb(good, '1.0.1'), /version/);
});

test('stage the package and release materials with verifiable hashes', t => {
  const root = mkdtempSync(join(tmpdir(), 'tezcatl-linux-rc-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const put = (file, value) => {
    mkdirSync(join(root, file, '..'), { recursive: true });
    writeFileSync(join(root, file), typeof value === 'object' ? JSON.stringify(value) : value);
  };
  put('package.json', { version: '1.0.0' });
  put('package-lock.json', { version: '1.0.0', packages: { '': { version: '1.0.0' } } });
  put('src-tauri/tauri.conf.json', { version: '1.0.0' });
  put('src-tauri/Cargo.toml', '[package]\nname = "tezcatl"\nversion = "1.0.0"\n');
  put('src-tauri/Cargo.lock', lock);
  put('src-tauri/target/release/bundle/deb/Tezcatl_1.0.0_amd64.deb', 'synthetic package');
  for (const name of ['LICENSE', 'NOTICE', 'docs/PRIVACY.md', 'licenses/linux/THIRD-PARTY-NOTICES.txt']) put(name, 'fixture');
  const inventory = { target: 'x86_64-unknown-linux-gnu', cargoLockSha256: createHash('sha256').update(lock).digest('hex'), packages: [] };
  put('licenses/linux/inventory.json', inventory);
  const directory = stageLinuxCandidate(root, request, { inspect: () => good });
  const sums = readFileSync(join(directory, 'SHA256SUMS'), 'utf8');
  assert.match(sums, /^[a-f0-9]{64} {2}Tezcatl_1\.0\.0_amd64\.deb$/m);
  for (const line of sums.trim().split('\n')) {
    const [expected, file] = line.split('  ');
    assert.equal(createHash('sha256').update(readFileSync(join(directory, file))).digest('hex'), expected);
  }
  assert.equal(JSON.parse(readFileSync(join(directory, 'BUILDINFO.json'), 'utf8')).signing, 'none (beta)');
  assert.throws(() => stageLinuxCandidate(root, request, { inspect: () => good }), /already exists/);
});
