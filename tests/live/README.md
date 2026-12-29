# Live recording tests

These record a test window on a real screen, so they need a person: macOS must allow Sutra Motion to record the screen
(and the microphone). They start the installed app through `open`, keep its data in `~/.cache/sutra-motion-build/live`, and
play a clip with numbered frames and a beep every second. `ref.swift` (`swiftc -O ref.swift -o ref`) plays it with Apple's
player, which lines sound and picture up itself.

- `t6.py`: panel, pause and resume. `t7.py`: force quit and recovery. `t9.py`: 60 fps.
- `ana.py <movie>`: which frames were recorded, and how far sound is from the picture.

Copy the folder to `~/.cache/sutra-motion-build/live` before running, and delete the recordings afterwards.
A rebuilt app that is signed ad hoc loses its permission and has to be allowed again.
