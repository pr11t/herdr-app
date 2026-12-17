# Herdr plus

[Herdr](https://github.com/herdrdev/herdr-app) with the additions below,
macOS (Apple silicon) only, built without Herdr's self-updater, telemetry
or feedback. Unofficial: not made or endorsed by the Herdr project. Herdr's
own [README](README.md) and [license](LICENSE) apply.

Each addition is one commit on top of Herdr's release, made to be dropped
as soon as Herdr covers it. Releases: `herdr-plus-<herdr>.<n>`.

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

The branch `main` is Herdr's release tag, then one commit of ours
(this file, `scripts/herdr-plus/`, the `herdr-plus-*` workflows; Herdr's own
workflows removed), then one commit per change. When Herdr releases, a pull
request moves them onto it; landing it releases. Each script's header says
how it works.
