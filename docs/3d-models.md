# Your own 3D models

A 3D Device Scene can hold a model of your own in place of the phone, laptop, monitor or tablet: a product, a stand, a room. It is lit,
stands on the floor, throws a shadow and moves with the scene's camera like the devices.

Choose **Your Own Model…** in the 3D Device Studio panel, or run `device.setModel` with the `file`. Models are **glTF 2.0**, the open
format of the Khronos Group that most 3D programs export: one `.glb` file, or a `.gltf` with its data and pictures beside it. Nothing is
taken from the network, and a model can only name files in its own folder or below.

## The clip on the model

**Clip Shown On** is the material that shows the clip, as a device shows it on its screen. A material called "screen" or "display" is
chosen for you, or else the largest flat one that looks at the viewer. Fit, crop, mirroring, brightness and reflection are in the Screen section as
for a device, and the camera presets and **Move 3D Camera to Region** find the screen too. The clip lies flat on the part of the material that looks the same
way, upright as the model stands; texture positions are not needed. With **Nowhere** only the model is seen.

## What is shown

- Triangles, strips and fans, placed, turned, sized and mirrored by the file's nodes, and seen from both sides where the material says so.
- Smooth or flat shading by the model's normals; without any its sides are flat.
- The base colour of each material and its picture (PNG or JPEG, repeated or not), and its metal and roughness. Of a picture for metal and
  roughness the average counts.
- A model is made to fill the frame whatever its units are; Device Scale, position and rotation then work from there. Finish, bezel and the other measures are for devices only.

## What is not

These are left out, and the panel names the ones a model has: animation, bones and shape changes, transparency (it is drawn solid), pictures
for bumps, glow and shading, colours painted on points, shifted or scaled pictures, and the file's own cameras and lights. The parts of a model throw their shadow on the
floor and not on each other; that shadow is made from slices of the model, so fine shapes such as the spokes of a wheel do not show in it.

A model may have 300,000 triangles and 512 MB with everything in it. Pictures are kept at 2048 pixels, or less when there are many. Models compressed with
Draco or meshopt, or with KTX2 or WebP pictures, are refused with the words to export them without.

## The file

A project keeps the path of the model and not the model: collecting files or sending the project does not take it along. When the file is
gone or damaged the clip is shown as it is, the panel says why, and an export says it in its warnings. Put it back, or choose it again.

Save the model anew in your 3D program and the monitors show the new one about a second later; rendered previews made with the old one count as out of
date. For a `.gltf`, the `.gltf` file itself has to be saved: a change to only a file beside it is not noticed.

## How it works

`filmcraft_render::device3d::gltf` reads a model and trusts nothing in it: every offset, count and name is checked, and memory is paid for by
bytes that are there. `imported` turns it into the renderer's own mesh; the screen becomes the same glass front the devices have. The last three models are
kept until their files change.
