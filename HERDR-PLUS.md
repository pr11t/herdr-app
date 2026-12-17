# Herdr plus

[Herdr](https://github.com/herdrdev/herdr-app) with the additions below,
for macOS (Apple silicon). Unofficial: not made or endorsed by the Herdr
project. Herdr's own [README](README.md) and [license](LICENSE) apply.

Each addition is one commit on top of Herdr's release, made to be dropped
as soon as Herdr covers it. Build it as Herdr builds, without
`HERDR_APP_RELEASE` (which turns on Herdr's self-updater, telemetry and
feedback; Herdr's `scripts/package` sets it). Tags `herdr-plus-<herdr>.<n>`
mark what was built.

## Changes

- **VNC pane** (`vnc`): a remote screen as a pane, drawn like any pane.
  Upstream: none; [#1323](https://github.com/herdrdev/herdr-app/pull/1323)
  could make it a mod.
- **Pane views** (`pane-views`): a mod shown in a terminal's pane, the
  terminal kept running. Upstream: none.
- **List scroll** (`list-scroll`): scripts scroll measured lists (rows of
  any height). Upstream:
  [#1148](https://github.com/herdrdev/herdr-app/issues/1148).
- **shown()** (`shown`): a mod knows whether it's on screen. Upstream:
  [#1155](https://github.com/herdrdev/herdr-app/issues/1155).
- **replaces** (`replaces`): a mod stands in for a shipped mod. Upstream:
  [#289](https://github.com/herdrdev/herdr-app/issues/289).

## How it's kept

The branch `main` is Herdr's release tag, then one commit of ours (this
file and `scripts/herdr-plus/`; no CI runs here: Actions is off),
then one commit per change. When Herdr releases, `scripts/herdr-plus/move`
moves them onto it, and `scripts/herdr-plus/land` lands work on `main`.
Each script's header says how.
