import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkRequest } from './windows-rc.mjs';

// The Ubuntu package is a beta: unsigned, x86-64 only, checked by installing it on a clean runner.
const target = 'x86_64-unknown-linux-gnu';
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const files = directory => readdirSync(directory, { recursive: true, withFileTypes: true }).filter(entry => entry.isFile())
  .map(entry => relative(directory, join(entry.parentPath, entry.name))).sort();

export const packageName = version => `Tezcatl_${version}_amd64.deb`;

// What dpkg reports about a package: its control fields and the paths it installs.
export function inspectDeb(path) {
  const field = name => execFileSync('dpkg-deb', ['-f', path, name], { encoding: 'utf8' }).trim();
  const paths = execFileSync('dpkg-deb', ['-c', path], { encoding: 'utf8' }).split('\n').filter(Boolean)
    .map(line => '/' + line.replace(/ -> .*$/, '').split(/\s+/).slice(5).join(' ').replace(/^\.?\//, ''));
  return { name: field('Package'), version: field('Version'), architecture: field('Architecture'), depends: field('Depends'), paths };
}

export function checkDeb(info, version) {
  assert.equal(info.name, 'tezcatl', 'Wrong package name');
  assert.equal(info.version, version, 'Wrong package version');
  assert.equal(info.architecture, 'amd64', 'Wrong package architecture');
  assert.match(info.depends, /libwebkit2gtk-4\.1/, 'The package must depend on WebKitGTK 4.1');
  for (const path of ['/usr/bin/tezcatl', '/usr/bin/tezcatl-cli', '/usr/share/applications/Tezcatl.desktop', '/usr/lib/Tezcatl/pi/tezcatl.ts', '/usr/lib/Tezcatl/THIRD-PARTY-NOTICES.txt']) {
    assert(info.paths.includes(path), `The package must install ${path}`);
  }
}

export function stageLinuxCandidate(root, env, { inspect = inspectDeb } = {}) {
  const version = checkRequest(root, env);
  const name = packageName(version);
  const source = join(root, 'src-tauri/target/release/bundle/deb', name);
  assert(existsSync(source), 'Missing Linux package');
  checkDeb(inspect(source), version);
  const read = file => readFileSync(join(root, file));
  const inventory = JSON.parse(read('licenses/linux/inventory.json'));
  assert.equal(inventory.target, target);
  assert.equal(inventory.cargoLockSha256, hash(read('src-tauri/Cargo.lock')), 'Linux notices must match the locked graph');
  const directory = join(root, '.local/linux-rc');
  assert(!existsSync(directory), 'Candidate staging directory already exists');
  mkdirSync(directory, { recursive: true });
  copyFileSync(source, join(directory, name));
  for (const file of ['LICENSE', 'NOTICE']) copyFileSync(join(root, file), join(directory, file));
  copyFileSync(join(root, 'docs/PRIVACY.md'), join(directory, 'PRIVACY.md'));
  for (const file of ['inventory.json', 'THIRD-PARTY-NOTICES.txt']) copyFileSync(join(root, 'licenses/linux', file), join(directory, file));
  const sources = [];
  for (const pkg of inventory.packages.filter(pkg => pkg.license?.includes('MPL-2.0'))) {
    const crate = `${pkg.name}-${pkg.version}.crate`;
    const cache = join(env.CARGO_HOME || join(homedir(), '.cargo'), 'registry/cache');
    const archive = readdirSync(cache).map(registry => join(cache, registry, crate)).find(existsSync);
    assert(archive, `Missing locked source archive: ${crate}`);
    const block = read('src-tauri/Cargo.lock').toString().split('[[package]]').find(block => block.includes(`\nname = "${pkg.name}"\n`) && block.includes(`\nversion = "${pkg.version}"\n`));
    const checksum = block?.match(/checksum = "([a-f0-9]{64})"/)?.[1];
    assert.equal(hash(readFileSync(archive)), checksum, `Source archive checksum mismatch: ${crate}`);
    mkdirSync(join(directory, 'sources'), { recursive: true });
    copyFileSync(archive, join(directory, 'sources', crate));
    sources.push({ file: `sources/${crate}`, sha256: checksum, source: pkg.source });
  }
  writeFileSync(join(directory, 'SOURCE-ARCHIVES.json'), JSON.stringify(sources, null, 2) + '\n');
  writeFileSync(join(directory, 'BUILDINFO.json'), JSON.stringify({
    version, target, commit: env.GITHUB_SHA, repository: env.GITHUB_REPOSITORY,
    run: env.GITHUB_RUN_ID, attempt: env.GITHUB_RUN_ATTEMPT,
    node: process.version, rust: env.RC_RUST_VERSION, cargo: env.RC_CARGO_VERSION,
    runnerImage: env.ImageOS, runnerImageVersion: env.ImageVersion,
    npmLockSha256: hash(read('package-lock.json')), cargoLockSha256: hash(read('src-tauri/Cargo.lock')),
    signing: 'none (beta)', publicAttestationRequested: env.ATTEST_PUBLIC === 'true',
  }, null, 2) + '\n');
  writeFileSync(join(directory, 'SHA256SUMS'), files(directory).map(file => `${hash(readFileSync(join(directory, file)))}  ${file}`).join('\n') + '\n');
  return directory;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = process.cwd();
  if (process.argv[2] === 'inspect') {
    // Checks a package built from the working tree, as CI does before installing it.
    const version = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8')).version;
    checkDeb(inspectDeb(join(root, 'src-tauri/target/release/bundle/deb', packageName(version))), version);
    console.log(`PASS ${packageName(version)} installs the app, the CLI and a desktop entry`);
  } else {
    assert.equal(process.argv[2], 'stage', 'Use inspect or stage');
    console.log(stageLinuxCandidate(root, process.env));
  }
}
