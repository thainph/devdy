# Controller Playwright harness

Browser tests for the Remote Control web client (`controller.html`), with no
Host or relay: `vite --mode fake` swaps the relay connection for
`src/controller/testing/fakeConnection.ts`, which replays
`fixtures/<name>.json` (`?fixture=<name>`, default `default`) and records every
command it is sent (`window.__controllerFake`). Production builds never contain
the fake — the bundle guard fails the build if they do.

```bash
pnpm exec playwright install chromium   # once
pnpm test:e2e:controller                # all specs
pnpm test:e2e:controller e2e/controller/phone.spec.ts
```

## Required gate for remote-desktop track PRs

Every PR of the remote-desktop work (T1–T6, and anything touching
`src/controller/`, the shared component dirs or `src/lib/ports/`) must pass
`pnpm test:e2e:controller` **locally before review**, and say so in the PR.
CI does not run it yet.

- `phone.spec.ts` compares the phone layout (390×844 and 820×1180) against the
  committed screenshots in `__screenshots__/` with zero pixel tolerance. The
  phone layout must not change, so a diff is a regression unless the PR is an
  intended phone change.
- The baselines are rendered on **macOS** (Chromium headless, system fonts).
  Run the gate on macOS; another OS renders fonts differently and fails every
  screenshot.
- Re-baseline only for an intended phone change, with the reason in the PR:
  `pnpm test:e2e:controller e2e/controller/phone.spec.ts --update-snapshots`.

## Specs

- `phone.spec.ts` — phone screenshots (link, OTP, inbox, projects, a project's sessions, session, PRs, setting, todo).
- `phone-tabbar.spec.ts` — the scrolling tab bar, Project → Sessions / Setting and Back, the Setting tab, the lists grouped by project (PR, Todo, Radar) and the session list without filters.
- `phone-motion.spec.ts` — the phone session view's chat motion with motion on (`reducedMotion: 'no-preference'`): folded tool steps, live entries rising in, the status line, shimmer paused while hidden, the composer, permission sheet and Newest button; asserted on classes / attributes, not screenshots. Under reduced motion (the rest of the suite) the phone renders without motion.
- `layout.spec.ts` — the 1024px switch keeps one connection; deep links; Back layers.
- `desktop-app-slack.spec.ts` — the desktop app itself (`index.html`) over a mocked Tauri IPC: the Settings menu, Settings → Slack and Discord, links into Settings, the thread banner's Retry.
- `pairing.spec.ts` — pairing links at ≥1024px, reconnect re-pulls in both layouts.

New desktop-layout scenarios go in their own spec file per track.
