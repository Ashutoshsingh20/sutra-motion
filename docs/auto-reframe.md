# Auto Reframe Sequence

Sequence ▸ Auto Reframe Sequence makes a copy of the open sequence in another shape: vertical 9:16, portrait 4:5, square 1:1
or horizontal 16:9. The original is not touched, and one Undo removes the copy.

Each clip that fills the frame is looked at twice a second with the Vision framework of macOS, on this Mac. The crop shows as
much as it can of the people and faces, nearer ones first; where there are none, of the thing that stands out most. Its path is smoothed,
small movement is ignored, and where the subject jumps (a cut inside the clip) the crop jumps too. The result is ordinary
Scale and Position keyframes on the copy's clips, to correct by hand.

- Titles, logos and pictures in picture are not cropped: they keep their relative place and get smaller to fit.
- A clip whose Motion is already animated keeps its own keyframes. Check it in the new shape.
- The new frame keeps the shorter side of the old one: 1920 × 1080 becomes 1080 × 1920.

`sequence.autoReframe` takes any `aspect` (`"9:16"`) or a `width` and `height`, `motion` (`slower`, `default`, `faster`) and a
`name`; the four menu items are `sequence.autoReframe.vertical`, `.portrait`, `.square` and `.wide`
(`crates/engine/src/reframe.rs`). The older Auto Reframe effect, which guesses the subject from contrast while it renders, is
still in the Effects panel.
