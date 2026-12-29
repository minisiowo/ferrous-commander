# Project rules

The app lives in `app/` (Ferrous Commander, Rust). It is developed on two
computers, one Windows and one Linux, and both pull from `main`.

## Everything goes on `main`

- Work and commit directly on `main`. Do not create branches.
- Push finished work to `origin/main`, so the other computer can pull it.

## `main` must build on both Windows and Linux

A commit that builds on only one system breaks the other computer. For routine
changes, run tests that cover the behavior you changed and any shared behavior it
affects. Use a focused command such as `cargo test --locked <filter>` from `app/`.
Reserve the full test suite for [release verification](#releases).

Choose compile checks for the platforms the change affects. These are the
commands to use from `app/` when applicable:

```sh
cargo check --locked --all-targets                                # the current system
cargo check --locked --all-targets --target x86_64-pc-windows-msvc  # from Linux
cargo check --locked --all-targets --target x86_64-unknown-linux-gnu # from Windows
```

- Fix any failure before committing, on either platform.
- If the other platform cannot be checked on this computer, say so plainly. Do
  not report the work as verified on that platform.
- A cross-target `cargo check` type-checks the other platform's code, but it does
  not link, run tests or run that platform's branch of `build.rs`. Report it as
  a compile check, not a full build.
- Be careful around `#[cfg(windows)]` and `#[cfg(target_os = "linux")]`. When
  removing a field or item, remove its `cfg` attribute too, because a leftover
  attribute silently applies to the next item and breaks the other platform.

## Linux security report

`app/LINUX_SECURITY_REPORT.md` is the Linux security assessment. Update it only
when the user asks, by following `.claude/skills/linux-security-report/SKILL.md`
(`/linux-security-report`).

## Releases

`app/Cargo.toml` holds the one version number. To publish a release, on `main`:

1. Set `version` in `app/Cargo.toml`, then run `cargo check` so `Cargo.lock` follows.
2. Commit and push.
3. Tag and push: `git tag v0.2.0 && git push origin v0.2.0`.

The tag starts `.github/workflows/release.yml`, which tests and builds on Linux and
Windows and publishes a release. A version with a suffix (`0.5.0-beta.1`, tag
`v0.5.0-beta.1`) publishes a pre-release instead, and the app shows "Release" or
"Pre-release" next to its version from the same suffix. A tag that differs from
`Cargo.toml` fails.
Pushing a tag publishes to testers, so only do it when the user asks for a release.
Before tagging, run the workflow on `main` by hand (`gh workflow run release.yml`)
and wait for the full test suite and release builds to pass on both Windows and
Linux. If a tag's build still fails, leave the tag where it is and release the next
version number.

### Release notes

Prepare release notes only when the user explicitly identifies changes to announce.
Before tagging, write a user-facing summary in `.github/release-notes/<tag>.md`
with one plain Markdown bullet per change. The workflow uses that text for the
GitHub release description and the app's **What's new** window. A release with
no explicitly requested announcement can publish without that file. Keep note
writing manual and use the user's instructions to choose what to include.

## Packaging

Full packaging builds: `sh packaging/build-linux.sh` on Linux and
`powershell -File packaging\build-windows.ps1` on Windows.

Immediately after every successful local app build for the current OS, install
the freshly built executable for the current user unless the user asks to skip
installation. Tests and `cargo check` do not trigger installation.

For packaged builds, run the matching command from `app/`.

- Linux — `./dist/ferrous-commander/install.sh`
- Windows — `Start-Process -FilePath .\dist\FerrousCommander-windows-x64\ferrous-commander.exe -ArgumentList '--install' -Wait -PassThru` and check the returned process's exit code.

For other builds, run the actual build output with `--install`. Verify that the
installed executable matches the build. Briefly tell the user which OS the app
was installed on. If installation fails, report the failure clearly.

On Linux, launch the installed app with `setsid -f "$HOME/.local/bin/ferrous-commander"`
and confirm it is running. If installation was skipped, launch the fresh build
directly unless the user also asked to skip launching it.
