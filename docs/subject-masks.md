# Subject masks

A mask can be an object, or the people, of a clip instead of a drawn shape. The app cuts the subject
out of every picture of the clip, on this Mac, with the models that come with macOS. Nothing is
uploaded and nothing is downloaded.

## Using them

In Effect Controls, under an effect's mask buttons (Opacity, or any video effect):

- **Select Object**, then click the object in the Program monitor. Its outline is drawn; nothing is
  analysed yet. If the outline takes in something else, undo and pick the object in a picture where
  it stands by itself: things that touch look like one thing.
- **Select People** makes a mask of everyone in the clip.
- **Analyze** cuts the subject out of the whole clip in the background. **Stop** keeps what is done,
  and Analyze goes on from there; a clip that is made longer has only its new pictures analysed.
- **Check** lists the places where the subject was not surely found, and goes there. The target button
  points at the object in the picture shown as well: following it starts there again.
- **Clip ▸ Video Options ▸ Remove Background** does the usual case in one step: the people of the
  picture shown, or else its most prominent object, as an Opacity mask, analysed at once.

Feather, expansion, opacity, inversion and mode work as for drawn masks. Put the mask on a blur and
invert it to blur the background; put it on a colour effect to colour only the subject; put text on
a track between two copies of the clip, the upper one with its background removed, to have it
behind the subject.

Until it is analysed a subject mask is **off**: the clip shows as if it was not there, Effect
Controls says "Needs analysis", and an export refuses to start and names the clip. The same happens
when the mattes were deleted from the media cache.

## Commands

| command | does |
|---|---|
| `masks.pickSubject {"clip","at":[x,y],"time"?,"mask"?}` | point at an object, in clip pixels; with `mask`, correct that mask |
| `masks.selectPeople {"clip"}` | a mask of every person |
| `masks.analyze {"clip","mask"?,"wait"?}` / `masks.cancelAnalysis` | cut it out; stop |
| `masks.removeBackground {"clip","at"?,"subject"?,"wait"?}` | everything in one step |
| `masks.uncertain {"clip"}` | status, and the ranges to look at with the reason of each: `notFound`, `covered`, `joined` |
| `masks.subjectSupport` | what this Mac can do, and why not |

`effect` (default `opacity`) and `mask` address another mask, as for the other `masks.*` commands.

## How it works

| part | where |
|---|---|
| finding things and people in one picture: Vision's foreground instance mask and person segmentation requests | `crates/platform/src/vision`, behind `smart_mask::segment::Segmenter` |
| which of the things is the subject, from picture to picture | `smart_mask/follow.rs` |
| keeping it apart from something it touches | `smart_mask/layers.rs` |
| the background job | `smart_mask/analyse.rs` |
| mattes on disk, the steadied edge | `smart_mask/store.rs` |
| the edge, and moving the matte with the picture | `crates/render/src/matte.rs` |

- **Following.** Vision numbers the things of every picture afresh. The subject is the one that is
  where it should be, with its size and colours. The other things are followed as well, and one of
  them is never taken for the subject. When it is not found the mask is empty there, unless it is
  missed for no more than six pictures, which are filled in from their neighbours.
- **Touching things** are one thing to Vision. Then the subject's last own outline is carried along
  by the features inside it, and separates the two. These pictures are listed as `joined`.
- **The edge** is averaged with the pictures before and after, each brought to where the subject is
  now, so it is steadier and does not trail.
- **The old background** does not stay in the edge: where an Opacity mask shows a subject, partly
  covered pixels take the colour of the subject beside them (`render::mask::clean_edge`), so there is
  no rim over a new background. A positive expansion shows the surroundings on purpose and keeps
  them.
- **Time.** Mattes are kept by the media time of their picture, also for films with pictures of uneven
  length, so trims, cuts, speed changes, ramps, holds and frame blending show the right one.
- **Files.** `<media cache>/Subject Masks/<key>.mattes`; the key is made of the media file's content and
  the picks, so relinking keeps the mattes and another file never gets them. They are deleted with the
  media cache.

## Limits

- Video clips and pictures only; a nested sequence or a graphic has none (use the mask on the clip
  inside the nest). A clip on a 3D device cannot have one after the device.
- Mattes are at most 1920 pixels on their longer side.
- What Vision takes for one thing at the place that was clicked is one subject.
