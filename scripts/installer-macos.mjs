// Host-architecture Developer ID installer. Credentials stay in the login Keychain.
import { execFileSync } from 'node:child_process'
import { cpSync, mkdirSync, mkdtempSync, readFileSync, symlinkSync, writeFileSync } from 'node:fs'
import { createHash } from 'node:crypto'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import assert from 'node:assert/strict'

process.chdir(fileURLToPath(new URL('..', import.meta.url)))
assert.equal(process.platform, 'darwin', 'Build the Mac installer on macOS.')
const identity = process.env.APPLE_SIGNING_IDENTITY
const profile = process.env.TEZCATL_NOTARY_PROFILE
const signOnly = process.argv.includes('--sign-only')
assert.ok(identity && identity !== '-', 'Set APPLE_SIGNING_IDENTITY to your Developer ID Application identity.')
assert.ok(signOnly || profile, 'Set TEZCATL_NOTARY_PROFILE to an existing notarytool Keychain profile, or use --sign-only.')
const run = (command, args) => execFileSync(command, args, { stdio: 'inherit' })
const capture = (command, args) => execFileSync(command, args, { encoding: 'utf8' }).trim()
const host = capture('rustc', ['-vV']).match(/^host: (.+)$/m)?.[1]
assert.ok(host?.endsWith('-apple-darwin'), 'Expected a native Apple Rust toolchain.')
const version = JSON.parse(readFileSync('package.json', 'utf8')).version
mkdirSync('output', { recursive: true })
const delivery = mkdtempSync(resolve('output', 'macos-release-'))
run('npm', ['run', 'build'])
run('cargo', ['build', '--locked', '--release', '--bin', 'tezcatl-cli', '--manifest-path', 'src-tauri/Cargo.toml'])
cpSync('src-tauri/target/release/tezcatl-cli', `src-tauri/target/release/tezcatl-cli-${host}`)
// Notarize explicitly with a Keychain profile after Tauri signs the app and its sidecar.
run('node_modules/.bin/tauri', ['build', '--bundles', 'app', '--config', 'src-tauri/tauri.macos-installer.conf.json'])
const stage = join(delivery, 'stage')
mkdirSync(stage)
const app = join(stage, 'Tezcatl.app')
cpSync('src-tauri/target/release/bundle/macos/Tezcatl.app', app, { recursive: true, verbatimSymlinks: true })
for (const target of [join(app, 'Contents/MacOS/tezcatl-cli'), app]) {
  run('codesign', ['--verify', '--strict', '--verbose=2', target])
}
const notarize = (path, receipt) => {
  const result = JSON.parse(capture('xcrun', ['notarytool', 'submit', path, '--keychain-profile', profile, '--wait', '--output-format', 'json']))
  writeFileSync(join(delivery, receipt), JSON.stringify(result, null, 2) + '\n')
  assert.equal(result.status, 'Accepted', `Notarization failed; see ${receipt}.`)
}
const zip = join(delivery, 'Tezcatl.zip')
run('ditto', ['-c', '-k', '--keepParent', app, zip])
if (!signOnly) {
  notarize(zip, 'app-notarization.json')
  run('xcrun', ['stapler', 'staple', app])
}
symlinkSync('/Applications', join(stage, 'Applications'))
const dmg = join(delivery, `Tezcatl_${version}_${process.arch}.dmg`)
run('hdiutil', ['create', '-volname', 'Tezcatl', '-srcfolder', stage, '-ov', '-format', 'UDZO', dmg])
run('codesign', ['--sign', identity, '--timestamp', dmg])
run('codesign', ['--verify', '--strict', '--verbose=2', dmg])
if (!signOnly) {
  notarize(dmg, 'dmg-notarization.json')
  run('xcrun', ['stapler', 'staple', dmg])
  run('xcrun', ['stapler', 'validate', dmg])
  run('spctl', ['--assess', '--type', 'execute', '--verbose=2', app])
  run('spctl', ['--assess', '--type', 'open', '--context', 'context:primary-signature', '--verbose=2', dmg])
}
const sha256 = createHash('sha256').update(readFileSync(dmg)).digest('hex')
writeFileSync(join(delivery, 'SHA256SUMS'), `${sha256}  ${dmg.split('/').pop()}\n`)
writeFileSync(join(delivery, 'build.json'), JSON.stringify({
  version, host, source: capture('git', ['rev-parse', 'HEAD']),
  changes: capture('git', ['status', '--short']), identity, notarized: !signOnly, dmg, sha256,
}, null, 2) + '\n')
console.log(`Signed${signOnly ? ' (not notarized)' : ' and notarized'} installer: ${dmg}\nSHA-256: ${sha256}`)
