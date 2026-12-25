# Contributing

Contributions to `tmd750-linux` are welcome. This document covers setup,
checks, commit conventions, the `kenwood` submodule pin, bundle updates, and
the release process.

## Setup

- Rust: the development toolchain is pinned to `1.99.1` in
  `rust-toolchain.toml`; the MSRV is `1.99`.
- Clone with the submodule:

  ```sh
  git clone --recurse-submodules https://github.com/swiftraccoon/tmd750-linux
  ```

  For an existing checkout:

  ```sh
  git submodule update --init --recursive
  ```

- `cargo-deny` is needed for the dependency check: `cargo install --locked
  cargo-deny`.
- No firmware images or firmware keys are needed for the default tests. They
  are needed only for the ignored emulator, systemd, and kenwood `panel_update`
  tests; see `docs/testing.md`.

## Checks

Run these in the repository root before opening a pull request:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo doc --no-deps
cargo deny check
```

CI also sets `CARGO_BUILD_WARNINGS=deny` and `RUSTDOCFLAGS=-D warnings`, runs
`cargo test --locked` on Rust 1.99.0 and 1.99.1 on Linux, macOS, and Windows,
and checks out submodules recursively. The test job sets `RUSTUP_TOOLCHAIN` to
the matrix version and asserts `rustc --version`, so the `rust-toolchain.toml`
override does not hide the MSRV run. A separate job runs
`cargo test --locked --all-features` for the `emulator` feature, and clippy
runs with `--all-features`. The `.rust-reference` maintenance crate keeps its
own checks and toolchain; see `.rust-reference/AGENTS.md`. When the pack
changes, run:

```sh
cargo run --locked --manifest-path .rust-reference/tools/reference-maintenance/Cargo.toml -- sync --check
```

The ignored tests need firmware files and are documented in `docs/testing.md`.
Run them when changing the URL write, the bundle, the overlay, or the HTTP
command channel:

```sh
TMD750_V102_RELEASE=/path/to/release.bin.gz \
  cargo test --release --features emulator --test emulator -- --ignored

TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_V103_KEY=<hex> TMD750_V103_PREFIX_MASK=<hex> \
  cargo test --release --features emulator --test emulator -- --ignored

TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_V103_KEY=<hex> TMD750_V103_PREFIX_MASK=<hex> \
  cargo test --release --test systemd -- --ignored

TMD750_V102_RELEASE=/path/to/release.bin.gz \
TMD750_V103_ZIP=/path/to/TM-D750_V103.zip \
TMD750_DROPBEAR_BUNDLE="$PWD/bundle" \
  cargo test --release --manifest-path kenwood/Cargo.toml -p tmd750-emu \
    --test panel_update -- --ignored
```

## Code and documentation conventions

- Follow the strict lints in `Cargo.toml`: no `unwrap`, `expect`, `panic`, or
  indexing in non-test code; use `?`, `get`, and `ok_or`. Public items need
  documentation. No `unsafe` code. Tests may use `unwrap`, `expect`, and
  indexing (`clippy.toml`).
- Use `crate::error::{Error, Result}`. Do not add broad lint allowances; a
  narrow exception must state its reason.
- Prose style: plain, factual prose. No em dashes; use commas, semicolons, or
  parentheses. Avoid relative claims ("currently", "new", "latest", "not
  yet") in reference material. Update documentation in the same change as the
  behavior it describes.
- No Python. Project-owned tools and automation are Rust.
- No firmware images or firmware keys in the repository. The bundle holds
  third-party open-source binaries only.
- The installer must restore the URL and keep backups. Never overwrite the
  user's private key.

## Commit messages

Use [Conventional Commits 1.0.0](https://www.conventionalcommits.org/en/v1.0.0/)
and [Semantic Versioning 2.0.0](https://semver.org/). The project defaults are
in `.rust-reference/docs/commits-and-releases.md`:

```text
type(optional-scope)!: concise description

Optional body explaining the reason and relevant behavior.

BREAKING CHANGE: describe the incompatible change and migration.
```

Use lowercase types and scopes and an imperative description without a
trailing period. Types: `feat`, `fix`, `docs`, `refactor`, `perf`, `test`,
`build`, `ci`, `style`, `chore`, `revert`.

Make one commit per purpose, including the code, tests, docs, and settings it
needs. Choose the type by that purpose. Mark breaking changes with `!` and a
`BREAKING CHANGE:` footer.

Pre-1.0 policy: compatible fixes bump `0.y.(z+1)`; incompatible changes and
new functionality bump `0.(y+1).0`; mark breaking commits and explain
migration. The compatibility surface includes CLI commands, options, and exit
codes; configuration keys and defaults; the state file format; the p19 layout
and installed files; the URL payload and HTTP endpoints.

## Kenwood submodule pin

The `kenwood` directory is a git submodule pinned to a recorded commit
(`shallow = true` in `.gitmodules`). Kenwood crate changes go in the `kenwood`
repository, not inside the submodule.

To update the pin:

```sh
cd kenwood
git fetch
git checkout <new-commit>
cd ..
git add kenwood
git commit -m "build: pin kenwood to <short-commit>"
```

Run the checks after updating the pin. `WRITE_TARGETS` admits firmware `1.02`
and `1.03` with type `K,2,1`. If a physical radio reports another `FV`
string, adding it to `WRITE_TARGETS` and updating the kenwood tests and docs
is a kenwood repository change that must be committed there and pinned here.

## Bundle updates

`bundle/` mirrors `/etc/dropbear` and is embedded in the binary. To update it:

1. Replace the files under `bundle/` (Dropbear, `lib/*`, symlinks, and the
   test host key if needed).
2. Update `bundle/manifest.json` with names, sizes, SHA-256, versions, and
   licenses.
3. Update `bundle/LICENSES/` for any changed third-party component.
4. Run `cargo test` (the bundle tests verify the embedded files and hashes).
5. Run the ignored `systemd` test, then the kenwood `panel_update` test with
   `TMD750_DROPBEAR_BUNDLE="$PWD/bundle"`.
6. Commit the bundle, manifest, and licenses together.

Do not change bundle files without updating the manifest and hashes. Do not
add Kenwood firmware images or firmware keys.

## Release process

1. Ensure the checks pass on Rust 1.99.0 and 1.99.1.
2. Update the version in `Cargo.toml` and `Cargo.lock` per SemVer and the
   pre-1.0 policy.
3. Move the `Unreleased` entries in `CHANGELOG.md` under the new version.
   Update the [Verified on table](README.md#verified-on) with installer
   results. Identify the check and any prior radio modifications. Record
   independent backup checks in `docs/testing.md`, separate from installer
   runs.
4. Tag `v<version>` and push the tag. The release workflow builds macOS
   (arm64, x86_64), Linux (x86_64, aarch64), and Windows (x86_64) binaries and
   uploads them with SHA-256 checksums to the GitHub Release. Linux binaries
   are built on Ubuntu 22.04 (glibc 2.35) and need `libudev.so.1` at runtime.
   Every archive includes `LICENSE`, `LICENSES/` (from `bundle/LICENSES/`),
   and `BUNDLE-README.md`.
5. `cargo install --git https://github.com/swiftraccoon/tmd750-linux` is the
   fallback installation method.

`Cargo.lock` is committed and CI uses `--locked`. The `kenwood` submodule is
pinned; its own CI is separate.

## Where to read more

- `AGENTS.md`: project rules, checks, ignored tests, configuration defaults,
  and repository layout.
- `docs/agent-guide.md`: install, diagnosis, recovery, and verification
  playbook.
- `docs/architecture.md`: modules, state machine, HTTP protocol, p19 layout,
  and bundle.
- `docs/testing.md`: test suites, environment variables, and live checklist.
- `.rust-reference/`: Rust expectations, documentation rules, and commits and
  releases.
