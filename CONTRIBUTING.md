# Contributing

Please open an issue before you write a larger change.

**Contributor agreement:** outside code needs an agreement that also lets the maintainer offer Lith under other licences. It is not written yet. Before starting a larger outside code change, ask the maintainer in the issue how to proceed and wait for confirmation.

## Build

You need a current stable [Rust toolchain](https://rustup.rs).

- **Linux:** on Debian or Ubuntu, `build-essential pkg-config libclang-dev libpipewire-0.3-dev libspa-0.2-dev libasound2-dev`. For capture and tests, install FFmpeg 5.1 or newer with `libx264` and `ffprobe`; see the [Linux setup](README.md#linux) for desktop requirements.
- **Windows:** the MSVC build tools, and `ffmpeg` (with `libx264`) and `ffprobe` on `PATH` for the tests.

```sh
cargo build --locked --release -p lith-client
```

## Checks

Use the committed `Cargo.lock`. For Rust changes, run from the workspace root:

```sh
cargo fmt --all -- --check
cargo check --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
```

On Linux run `cargo test --locked --workspace`. On Windows, CI checks all targets and runs the audio tests separately so they do not contend for devices:

```sh
cargo check --locked --workspace --all-targets
cargo test --locked --workspace -- --skip windows_audio
cargo test --locked -p lith-client windows_audio -- --test-threads=1
```

In your PR, list the commands you actually ran and their results. For docs or configuration, describe what you checked instead. [CI](.github/workflows/ci.yml) also generates the licence report, builds the packages and smoke-tests them. On Linux, CI also runs the packaged client's `--check` and the client tests in a Debian 12 container. After `packaging/package-linux.sh`, use [`packaging/test-linux-oldest.sh`](packaging/test-linux-oldest.sh) to repeat that check locally; it needs Docker and `jq`.

Passing CI does not verify physical capture, audio sync or driver behaviour. For those changes, use the relevant steps in the [Windows hardware checklist](docs/windows-testing.md) and say what remains untested. For a release, follow the [release checklist](docs/releasing.md). Do not claim a speed-up without a measurement.

## Dependency changes

Dependabot proposes weekly Cargo and GitHub Actions updates. Minor and patch version updates are grouped per ecosystem; majors are reviewed separately. Review the manifest and lockfile diffs, keep actions pinned to full commit SHAs, and use the same PR checks as any other change. Nothing here auto-merges.

The separate [Rust advisory check](.github/workflows/rust-advisories.yml) checks the lockfile weekly or on demand, not on releases. To run it locally:

```sh
cargo install --locked --version 0.23.0 cargo-audit
cargo audit --file Cargo.lock
```

Review advisories against the affected dependency and platform; do not silence them just to get a green run.

## Public reports

Use a synthetic recording or a redacted excerpt. Do not attach private clips, unredacted diagnostics, local paths or tokens. For a suspected vulnerability, see [security reporting](SECURITY.md) before posting.

## Commits

- One logical change per commit, and each one builds and passes the checks.
- Imperative subject, prefixed with the part it changes: `recorder: Keep audio gaps`.
- Say why the change is needed.
- Keep refactoring apart from changes in behaviour.
- Never commit secrets or generated files.

Keep changes small: no speculative features, and no new dependency without a reason.
