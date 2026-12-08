# Contributing

Thanks for helping improve Tezcatl. Windows x64 and Apple Silicon macOS are the
release targets, with a beta `.deb` for Ubuntu 24.04 x64.

## Before you start

- **Bugs and harness changes:** open an issue using the matching form. Coding
  agents change their session formats without notice, so include the agent's
  version and a redacted sample of what changed.
- **Features and larger changes:** open an issue or discussion first so we can
  agree on scope before you write code.
- **Security problems:** do not open a public issue. Follow [SECURITY.md](SECURITY.md).

## Making a change

Follow the development instructions in the [README](README.md#develop). Keep
changes focused and add a small regression test for a behavior fix. Before opening
a pull request, run the checks that apply to your change:

```sh
npm run typecheck
npm run lint
npm test
npm run build
cargo fmt --manifest-path src-tauri/Cargo.toml --check
cargo clippy --manifest-path src-tauri/Cargo.toml --locked --all-targets -- -D warnings
cargo test --manifest-path src-tauri/Cargo.toml --locked
node scripts/check-release-docs.mjs
```

Pull requests run the same checks on Windows, macOS and Ubuntu. State which
platforms you tested by hand.

A dependency change also changes the generated license notices. Regenerate them as
described in [licenses/README.md](licenses/README.md), or say in the pull request
that you could not, and a maintainer will.

## Ground rules

- Use synthetic sessions and fixtures. Never commit real transcripts, databases,
  credentials or signing material.
- Tests must not contact real agent accounts or GitHub, or make paid model calls.
- Preserve user data during failures and upgrades. Never write into a user's
  session logs.
- Coding agents keep control of their own sign-in. Tezcatl never extracts it.

## Sign your commits (DCO)

Contributions are accepted under the [Apache License 2.0](LICENSE), the same
license as the project. Each commit must include a `Signed-off-by` line certifying
the [Developer Certificate of Origin](https://developercertificate.org/): that you
wrote the change or otherwise have the right to submit it under this license.

```sh
git commit -s -m "Describe the change"
```

Third-party code must keep its license and attribution. Don't imply endorsement
by any AI provider.

Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).
