# Wing Mix app screenshots

Rendered from the real app (`apps/WingMix`) against `wing-mixd` with the embedded wing-sim (synthetic 16-track song,
degraded scene, reference = the same song through the reference scene, suggest mode). Regenerate:

```sh
cargo build --release -p wing-mixd --example make_fixture && target/release/examples/make_fixture /tmp/wmx-fix 8
make app
WINGMIX_STATE_DIR=/tmp/wmx-app WINGMIX_DEMO=/tmp/wmx-fix WINGMIX_SHOTS=docs/user \
  apps/WingMix/build/WingMix.app/Contents/MacOS/WingMix
```

`screencapture` produced black/failed captures in the headless agent session (no screen-recording permission), so
the app renders each screen itself with SwiftUI `ImageRenderer` (`WINGMIX_SHOTS`); AppKit-backed controls are drawn as
look-alikes in that mode (`Controls.swift`). Files: `target.png`, `listen.png`, `remit.png`, `live.png`.

## Autopilot states (M055)

`live-autopilot.png`: a real autopilot run (moves kept, move log with per-row Undo on the newest kept move, strip
names from the console). `live-stopped.png`: a real STOP. `live-confirmation.png` and `live-safety.png` take the
real snapshot and add a pending confirmation / a feedback trip with an RTA feed (fixtures: the sim cannot produce
them on demand). Same command as above; the run takes about 3 minutes (`Screenshots.swift`).

## Remit bulk editing (M065)

`remit-bulk.png`: the embedded sim loaded with wing-simulator's `fixtures/PUBLIC.snap` ("Scene file (.snap)…"), the
buses whose name contains "IEM" selected, *Set role… monitor* awaiting confirmation (the change list; nothing is
sent before *Apply*). `remit-bulk-applied.png`: after *Apply*, with the one-step *Undo*. Regenerate (about 10 s):

```sh
make app
WINGMIX_STATE_DIR=/tmp/wmx-shot WINGMIX_REMIT_SHOT=/Users/sam/code/wing-simulator/fixtures/PUBLIC.snap \
  WINGMIX_SHOTS=docs/user apps/WingMix/build/WingMix.app/Contents/MacOS/WingMix
```

Using your running wing-sim (console selection, USB-out taps, which direction is which): `setup-wing-simulator.md`.

## Mix slots (M064)

`live-slots.png`: the slot strip on the Live screen after a real run: autopilot towards the demo reference, slot A
stored; then towards the description "warmer, more vocal", slot B stored; then A recalled (keys 1-9 switch; the
comparison pauses tuning and the slot's target becomes active; *Commit* ends it as one undoable change, *Resume
tuning* continues the autopilot). `Original` is the console as the session found it. `live-slots-diff.png`: the
differences between A and B, per strip. On a real console the first recall per connection asks for confirmation
(the audience hears the switch; a model change may click). Regenerate (a few minutes):

```sh
cargo build --release -p wing-mixd --example make_fixture && target/release/examples/make_fixture /tmp/wmx-fix 8
make app
WINGMIX_STATE_DIR=/tmp/wmx-slots WINGMIX_DEMO=/tmp/wmx-fix WINGMIX_SLOTS_SHOT=1 WINGMIX_SHOTS=docs/user \
  apps/WingMix/build/WingMix.app/Contents/MacOS/WingMix
```

## Setup feedback (M075)

`setup.png`: the Setup screen after *Separate finely* and *Measure my channels* on the demo session: the reference's
stem tree (confidence and bleed per stem, and which of your channels each stem is compared with), one card per
channel with its items grouped (tuning and damping, gain staging, channel strip, drive, FX), your numbers next to the
reference's, *Apply* / *Dismiss* or an *Advisory* badge. `setup-install.png`: what *Separate finely* says on a
machine without the fine profile (nothing is downloaded until you run the command yourself). The screenshots use the
stdlib **mock** stem sidecar (band-split stand-ins, no model weights), so the stem tree and numbers show the
mechanics, not real separation quality. Regenerate:

```sh
cargo build --release -p wing-mixd --example make_fixture && target/release/examples/make_fixture /tmp/wmx-fix 8
make app
WINGMIX_STATE_DIR=/tmp/wmx-setup WINGMIX_STEMS_MOCK_DIR=$PWD/tools/stems WINGMIX_DEMO=/tmp/wmx-fix \
  WINGMIX_SETUP_SHOT=1 WINGMIX_SHOTS=docs/user apps/WingMix/build/WingMix.app/Contents/MacOS/WingMix
```

Offline: `wing-mix-cli setup-report ref.wav --multitrack ./show-recording --scene show.snap --format md`.
