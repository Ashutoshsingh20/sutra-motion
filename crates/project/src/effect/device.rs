//! 3D Device Scene: the clip shown on the screen of a 3D phone, laptop, desktop monitor or tablet.
//!
//! One effect holds the whole scene (device, material, camera, lights, shadows and background), so
//! keyframes, undo, copy and paste and saved projects need nothing of their own. The renderer is
//! `filmcraft_render::device3d`.

use super::{EffectDef, EffectInstance, PERSPECTIVE, ParamDef, ang, b, ch, col, fs, grp, txt, video};

/// The effect's id.
pub const DEVICE_SCENE: &str = "device_scene";

/// The `device` choices, in order.
pub const DEVICES: &[&str] = &["Phone", "Laptop", "Desktop Monitor", "Tablet", "Your Own Model"];
/// The `device` choice that is no device but the model in the file [`MODEL_FILE`] names.
pub const OWN_MODEL: u32 = 4;
/// The path of the user's own model.
pub const MODEL_FILE: &str = "model_file";
/// The number of its material that shows the clip, counted from 1; 0 shows it nowhere.
pub const MODEL_SCREEN: &str = "model_screen";
/// The `fit` choices: how the picture fills a screen of another shape.
pub const SCREEN_FITS: &[&str] = &["Fit", "Fill", "Stretch"];
/// The `screen_shape` choices: the device's own screen shape, or a screen shaped like the clip.
pub const SCREEN_SHAPES: &[&str] = &["Device Standard", "Match Clip"];
/// The `screen_rotation` choices, clockwise.
pub const SCREEN_ROTATIONS: &[&str] = &["0°", "90°", "180°", "270°"];
/// The `background` choices.
pub const BACKGROUNDS: &[&str] = &["Transparent", "Solid", "Linear Gradient", "Radial Gradient"];

/// The camera parameters Reset Camera puts back.
pub const CAMERA_PARAMS: &[&str] = &["cam_yaw", "cam_pitch", "cam_roll", "cam_distance", "cam_fov", "cam_pan_x", "cam_pan_y"];
/// The parameters that place the device in the scene.
pub const PLACEMENT_PARAMS: &[&str] = &["pos_x", "pos_y", "pos_z", "rot_x", "rot_y", "rot_z", "scale"];
/// The light parameters.
pub const LIGHT_PARAMS: &[&str] = &[
    "key_yaw",
    "key_pitch",
    "key_intensity",
    "key_color",
    "key_size",
    "fill_intensity",
    "fill_color",
    "rim_intensity",
    "rim_color",
    "ambient",
    "ambient_color",
];

const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

fn pct(id: &'static str, label: &'static str, def: f64, max: f64) -> ParamDef {
    fs(id, label, def, (0.0, max), (0.0, max), "%", 1)
}

/// A distance in percent of the frame height at the device (100 % camera distance).
fn offset(id: &'static str, label: &'static str) -> ParamDef {
    fs(id, label, 0.0, (-2000.0, 2000.0), (-100.0, 100.0), "%", 2)
}

fn group(g: &'static str, params: Vec<ParamDef>) -> impl Iterator<Item = ParamDef> {
    params.into_iter().map(move |p| grp(p, g))
}

fn params() -> Vec<ParamDef> {
    let mut v = Vec::new();
    v.extend(group(
        "Device",
        vec![
            ch("device", "Device", DEVICES, 0),
            col("body_color", "Body Color", [0.60, 0.615, 0.64, 1.0]),
            pct("roughness", "Roughness", 34.0, 100.0),
            pct("metalness", "Metalness", 90.0, 100.0),
            col("bezel_color", "Bezel Color", [0.035, 0.037, 0.042, 1.0]),
            fs("lid_angle", "Lid Angle", 108.0, (0.0, 180.0), (0.0, 180.0), "°", 1),
            fs("bezel", "Bezel", 100.0, (0.0, 500.0), (0.0, 300.0), "%", 1),
            fs("corner", "Corner Radius", 100.0, (0.0, 300.0), (0.0, 200.0), "%", 1),
            fs("thickness", "Thickness", 100.0, (10.0, 500.0), (25.0, 250.0), "%", 1),
            pct("bevel", "Edge Bevel", 100.0, 200.0),
        ],
    ));
    v.extend(group(
        "Your Own Model",
        vec![txt(MODEL_FILE, "Model File"), ParamDef { animatable: false, ..fs(MODEL_SCREEN, "Screen Material", 0.0, (0.0, 1000.0), (0.0, 20.0), "", 0) }],
    ));
    v.extend(group(
        "Screen",
        vec![
            ch("screen_shape", "Screen Shape", SCREEN_SHAPES, 0),
            ch("fit", "Fit Clip", SCREEN_FITS, 0),
            ch("screen_rotation", "Rotate Clip", SCREEN_ROTATIONS, 0),
            b("screen_mirror", "Mirror Clip", false),
            fs("content_scale", "Clip Scale", 100.0, (1.0, 5000.0), (25.0, 400.0), "%", 1),
            fs("content_x", "Clip Offset X", 0.0, (-1000.0, 1000.0), (-100.0, 100.0), "%", 2),
            fs("content_y", "Clip Offset Y", 0.0, (-1000.0, 1000.0), (-100.0, 100.0), "%", 2),
            pct("crop_left", "Crop Left", 0.0, 100.0),
            pct("crop_top", "Crop Top", 0.0, 100.0),
            pct("crop_right", "Crop Right", 0.0, 100.0),
            pct("crop_bottom", "Crop Bottom", 0.0, 100.0),
            fs("brightness", "Screen Brightness", 100.0, (0.0, 1000.0), (0.0, 200.0), "%", 1),
            pct("reflection", "Screen Reflection", 35.0, 100.0),
        ],
    ));
    v.extend(group(
        "Placement",
        vec![
            offset("pos_x", "Position X"),
            offset("pos_y", "Position Y"),
            offset("pos_z", "Position Z"),
            ang("rot_x", "Rotation X", 0.0),
            ang("rot_y", "Rotation Y", 0.0),
            ang("rot_z", "Rotation Z", 0.0),
            fs("scale", "Device Scale", 100.0, (1.0, 2000.0), (10.0, 300.0), "%", 1),
        ],
    ));
    v.extend(group(
        "Camera",
        vec![
            ang("cam_yaw", "Orbit Yaw", 24.0),
            ang("cam_pitch", "Orbit Pitch", 10.0),
            ang("cam_roll", "Roll", 0.0),
            fs("cam_distance", "Distance", 100.0, (1.0, 5000.0), (20.0, 300.0), "%", 1),
            fs("cam_fov", "Field of View", 30.0, (5.0, 120.0), (10.0, 90.0), "°", 1),
            offset("cam_pan_x", "Pan X"),
            offset("cam_pan_y", "Pan Y"),
        ],
    ));
    v.extend(group(
        "Lighting",
        vec![
            ang("key_yaw", "Key Direction", -38.0),
            fs("key_pitch", "Key Height", 48.0, (-90.0, 90.0), (-90.0, 90.0), "°", 1),
            fs("key_intensity", "Key Intensity", 100.0, (0.0, 1000.0), (0.0, 300.0), "%", 1),
            col("key_color", "Key Color", WHITE),
            pct("key_size", "Key Softness", 50.0, 100.0),
            fs("fill_intensity", "Fill Intensity", 35.0, (0.0, 1000.0), (0.0, 300.0), "%", 1),
            col("fill_color", "Fill Color", [0.86, 0.92, 1.0, 1.0]),
            fs("rim_intensity", "Rim Intensity", 60.0, (0.0, 1000.0), (0.0, 300.0), "%", 1),
            col("rim_color", "Rim Color", WHITE),
            fs("ambient", "Ambient", 100.0, (0.0, 1000.0), (0.0, 300.0), "%", 1),
            col("ambient_color", "Ambient Color", WHITE),
        ],
    ));
    v.extend(group(
        "Shadows",
        vec![
            pct("contact_shadow", "Contact Shadow", 55.0, 100.0),
            pct("floor_shadow", "Floor Shadow", 45.0, 100.0),
            pct("shadow_softness", "Shadow Softness", 50.0, 100.0),
            fs("floor_gap", "Floor Distance", 0.0, (-500.0, 500.0), (0.0, 50.0), "%", 1),
            pct("floor_reflection", "Floor Reflection", 0.0, 100.0),
        ],
    ));
    v.extend(group(
        "Background",
        vec![
            ch("background", "Background", BACKGROUNDS, 0),
            col("bg_color", "Color", [0.93, 0.94, 0.96, 1.0]),
            col("bg_color2", "Second Color", [0.72, 0.775, 0.86, 1.0]),
            ang("bg_angle", "Gradient Angle", 180.0),
        ],
    ));
    v
}

pub(super) fn def() -> EffectDef {
    video(DEVICE_SCENE, "3D Device Scene", PERSPECTIVE, params())
}

/// Whether `e` is an enabled device scene: its output is the whole sequence frame, not the clip's
/// own picture.
pub fn is_scene(e: &EffectInstance) -> bool {
    e.enabled && e.effect == DEVICE_SCENE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effect::find_effect;

    #[test]
    fn the_scene_is_a_perspective_effect_with_every_listed_parameter() {
        let d = find_effect(DEVICE_SCENE).unwrap();
        assert_eq!(d.name, "3D Device Scene");
        assert_eq!(d.category, PERSPECTIVE);
        for id in CAMERA_PARAMS.iter().chain(PLACEMENT_PARAMS).chain(LIGHT_PARAMS) {
            assert!(d.param(id).is_some_and(|p| p.animatable), "{id}");
        }
        assert_eq!(d.instance().params.len(), d.params.len());
        assert!(d.params.iter().all(|p| p.group.is_some()));
    }

    #[test]
    fn only_an_enabled_scene_takes_the_frame() {
        let mut e = find_effect(DEVICE_SCENE).unwrap().instance();
        assert!(is_scene(&e));
        e.enabled = false;
        assert!(!is_scene(&e));
        assert!(!is_scene(&find_effect("basic_3d").unwrap().instance()));
    }
}
