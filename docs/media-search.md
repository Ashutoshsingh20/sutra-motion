# Searching footage

Window ▸ Search (Cmd+Shift+F, or the magnifier in the header) finds moments in the project's clips. A click on a result
opens the clip in the Source monitor at that moment.

| Looks in | Needs |
|---|---|
| Clip names, notes and other metadata, marker names and comments | nothing |
| What is said | a transcript of the clip (Text ▸ Transcript) |
| What the picture shows, and writing in it | Look Through Clips, once for each clip |
| Shots that look alike (Find Shots Like the Source Monitor, or a right click on a result's picture) | Look Through Clips |

Look Through Clips looks at one picture every two seconds (fewer in clips longer than half an hour) with the Vision
framework of macOS. Nothing leaves the Mac. The results are kept in the media cache, in `Content Index`, under the file's
content: a moved or relinked file keeps them, a changed file is looked at again. Stopping keeps the clips that are done.

Writing is found when it is large and clear, such as a sign, a title or a slide; small text on a screen often is not.

Words for what a picture shows are English (`beach`, `laptop`, `dog`): that is what Vision names things in. A search for
several words finds pictures that show all of them, and speech in which they are said one after another.

Commands: `footage.search`, `footage.analyze`, `footage.cancelAnalysis`, `footage.findSimilar`,
`footage.status` (`crates/engine/src/media_search.rs`). The picture reader is
`crates/platform/src/vision/viewer.rs`. Without it (Linux, Windows) names, notes, markers, speech and earlier results are
still searched.
