//! Between the parameters a plug-in has and the ones a project keeps.
//!
//! One parameter of a plug-in can be several in the project (a size in three directions), and some
//! count differently: OpenFX measures from the bottom left corner, a project from the top left.

use filmcraft_project::{EffectInstance, ParamValue};
use filmcraft_render::video_plugins::{Job, VideoParam, VideoParamKind};
use filmcraft_time::Tick;

use super::service::{Said, Set, has_value};

/// A number beyond which a limit is no limit.
const HUGE: f64 = 1e9;
/// Frames before and after a picture for which the values of a moving parameter are sent along.
const AROUND: i32 = 32;

/// How the numbers of a parameter become the ones of the project.
#[derive(Clone, Debug, PartialEq)]
enum How {
    Plain,
    /// Hundredths of the picture's width (0) or height (1), by number.
    Percent(Vec<usize>),
    /// A position in the picture.
    Point,
    /// Red, green, blue and perhaps transparency.
    Color(usize),
    Text,
    /// A choice that the plug-in knows by name.
    Names(Vec<String>),
}

/// A parameter of the plug-in and the ones that stand for it in a project.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    name: String,
    how: How,
    ids: Vec<String>,
}

/// The parameters a project shows, what they are to the plug-in, and the names of those left out.
pub fn table(said: &[Said]) -> (Vec<VideoParam>, Vec<Entry>, Vec<String>) {
    let (mut shown, mut entries, mut left) = (Vec::new(), Vec::new(), Vec::new());
    for s in said {
        if s.secret || matches!(s.kind.as_str(), "Group" | "Page") {
            continue;
        }
        // text that is no setting but a note between the others
        let known = has_value(&s.kind) && s.kind != "Custom";
        if !known {
            left.push(s.label.clone());
            continue;
        }
        let group = said.iter().find(|g| g.kind == "Group" && g.name == s.parent).map(|g| g.label.clone());
        let (how, parts) = parts(s);
        let mut ids = Vec::new();
        for (suffix, label, kind, default) in parts {
            let id = format!("{}{suffix}", s.name);
            ids.push(id.clone());
            shown.push(VideoParam {
                id,
                label: format!("{}{label}", s.label),
                group: group.clone(),
                kind,
                default,
                animatable: s.animates && s.kind != "String",
            });
        }
        entries.push(Entry { name: s.name.clone(), how, ids });
    }
    (shown, entries, left)
}

type Part = (&'static str, &'static str, VideoParamKind, ParamValue);

fn parts(s: &Said) -> (How, Vec<Part>) {
    let d = |i: usize| s.default.get(i).copied().unwrap_or(0.0);
    let float = |v: f64| ParamValue::Float(v);
    match s.kind.as_str() {
        "Boolean" => (How::Plain, vec![("", "", VideoParamKind::Switch, ParamValue::Bool(d(0) != 0.0))]),
        "Choice" => {
            let names = if s.options.is_empty() { vec!["1".to_owned()] } else { s.options.clone() };
            let n = names.len() as f64 - 1.0;
            (How::Plain, vec![("", "", VideoParamKind::Choice(names), ParamValue::Choice(d(0).clamp(0.0, n) as u32))])
        }
        "StrChoice" => {
            let names = if s.enums.is_empty() { s.options.clone() } else { s.enums.clone() };
            let at = names.iter().position(|n| *n == s.text).unwrap_or(0);
            let labels = if s.options.len() == names.len() && !names.is_empty() { s.options.clone() } else { names.clone() };
            let labels = if labels.is_empty() { vec!["1".to_owned()] } else { labels };
            (How::Names(names), vec![("", "", VideoParamKind::Choice(labels), ParamValue::Choice(at as u32))])
        }
        "RGB" | "RGBA" => {
            let n = s.kind.len();
            let c = |i: usize| if i < n { d(i) as f32 } else { 1.0 };
            (How::Color(n), vec![("", "", VideoParamKind::Color, ParamValue::Color([c(0), c(1), c(2), c(3)]))])
        }
        "String" => (How::Text, vec![("", "", VideoParamKind::Text, ParamValue::Text(s.text.clone()))]),
        // a position that starts in the middle is a point on the monitor; "nowhere yet" is the middle
        "Double2D" if s.double == "XYAbsolute" && s.normalised && (d(0), d(1)) == (0.5, 0.5) => {
            (How::Point, vec![("", "", VideoParamKind::Point, ParamValue::Vec2(filmcraft_geom::Vec2::new(f64::NAN, f64::NAN)))])
        }
        "Double" if s.double == "Angle" => (How::Plain, vec![("", "", VideoParamKind::Angle, float(d(0)))]),
        kind => {
            let names: &[(&str, &str)] = match kind.as_bytes().last() {
                Some(b'2') | Some(b'D') if kind.ends_with("2D") => &[(":x", " X"), (":y", " Y")],
                Some(b'D') => &[(":x", " X"), (":y", " Y"), (":z", " Z")],
                _ => &[("", "")],
            };
            let whole = kind.starts_with("Integer");
            // sizes that are a part of the picture are shown as one; how large it is comes later
            if s.normalised || s.double.starts_with("Normalised") {
                let axis = |i: usize| usize::from(i == 1 || s.double.ends_with('Y') && names.len() == 1);
                let how = How::Percent((0..names.len()).map(axis).collect());
                let kind = VideoParamKind::Number { min: -1000.0, max: 1000.0, soft_min: 0.0, soft_max: 100.0, unit: "%".into(), decimals: 1 };
                return (how, names.iter().enumerate().map(|(i, n)| (n.0, n.1, kind.clone(), float(d(i) * 100.0))).collect());
            }
            let kind = |i: usize| {
                let at = |v: &[f64], none: f64| v.get(i).copied().filter(|x| x.abs() < HUGE).unwrap_or(none);
                let (min, max) = (at(&s.min, f64::NEG_INFINITY), at(&s.max, f64::INFINITY));
                let reach = (d(i).abs() * 4.0).max(if whole { 10.0 } else { 1.0 });
                let soft = (at(&s.display_min, min), at(&s.display_max, max));
                let soft = (if soft.0.is_finite() { soft.0 } else { d(i) - reach }, if soft.1.is_finite() { soft.1 } else { d(i) + reach });
                let soft = if soft.0 < soft.1 { soft } else { (d(i) - reach, d(i) + reach) };
                let (min, max) =
                    (if min.is_finite() { min } else { -1e6f64.max(-soft.0 * 10.0) }, if max.is_finite() { max } else { 1e6f64.max(soft.1 * 10.0) });
                let (min, max) = (min.min(soft.0).min(d(i)), max.max(soft.1).max(d(i)));
                let decimals = if whole { 0 } else { s.digits.clamp(0, 4) as u8 };
                VideoParamKind::Number { min, max, soft_min: soft.0, soft_max: soft.1, unit: String::new(), decimals }
            };
            (How::Plain, names.iter().enumerate().map(|(i, n)| (n.0, n.1, kind(i), float(d(i)))).collect())
        }
    }
}

impl Entry {
    /// The plug-in's numbers at media time `t`, for a picture of `size` full-resolution pixels.
    /// `None` when the project has no value: the plug-in's own then counts.
    fn numbers(&self, e: &EffectInstance, t: Tick, size: [f64; 2]) -> Option<Vec<f64>> {
        let one = |i: usize| self.ids.get(i).and_then(|id| e.params.get(id));
        Some(match &self.how {
            How::Plain => (0..self.ids.len()).map(|i| one(i).map(|p| p.scalar_at(t))).collect::<Option<_>>()?,
            How::Percent(axes) => axes.iter().enumerate().map(|(i, a)| one(i).map(|p| p.scalar_at(t) / 100.0 * size[*a])).collect::<Option<_>>()?,
            How::Point => {
                let v = one(0)?.vec2_at(t);
                let middle = |v: f64, n: f64| if v.is_nan() { n / 2.0 } else { v };
                vec![middle(v.x, size[0]), size[1] - middle(v.y, size[1])]
            }
            How::Color(n) => one(0)?.value_at(t).as_color()?.iter().take(*n).map(|c| f64::from(*c)).collect(),
            How::Text | How::Names(_) => Vec::new(),
        })
    }

    fn text(&self, e: &EffectInstance, t: Tick) -> Option<String> {
        let p = e.params.get(self.ids.first()?)?;
        match &self.how {
            How::Text => {
                if let ParamValue::Text(s) = &p.value {
                    Some(s.clone())
                } else {
                    None
                }
            }
            How::Names(names) => names.get(p.scalar_at(t).max(0.0) as usize).cloned(),
            _ => None,
        }
    }

    /// The value for the picture of `job`, with what it was and will be if it moves.
    pub fn set(&self, job: &Job) -> Option<Set> {
        let size = [job.input.w as f64 / job.scale, job.input.h as f64 / job.scale];
        let (e, now) = (job.effect, job.seconds * job.frame_rate);
        let mut set = Set { name: self.name.clone(), now: self.numbers(e, job.t, size)?, text: self.text(e, job.t), ..Default::default() };
        if matches!(self.how, How::Text | How::Names(_)) {
            set.text.as_ref()?;
            return Some(set);
        }
        let mut keys: Vec<f64> =
            self.ids.iter().filter_map(|id| e.params.get(id)).flat_map(|p| &p.keyframes).map(|k| now + (k.time - job.t).seconds() * job.frame_rate).collect();
        keys.sort_by(f64::total_cmp);
        keys.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        if !keys.is_empty() {
            let at = |n: i32| job.t + Tick::from_seconds_f64(f64::from(n) / job.frame_rate);
            set.samples = (-AROUND..=AROUND).filter_map(|n| Some((now + f64::from(n), self.numbers(e, at(n), size)?))).collect();
            set.keys = keys;
        }
        Some(set)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use filmcraft_project::Param;
    use filmcraft_render::image::Image;

    fn number(name: &str, kind: &str, default: &[f64]) -> Said {
        let n = default.len();
        Said {
            name: name.into(),
            kind: kind.into(),
            label: name.to_uppercase(),
            animates: true,
            default: default.into(),
            min: vec![-1e12; n],
            max: vec![1e12; n],
            display_min: vec![-1e12; n],
            display_max: vec![1e12; n],
            digits: 2,
            double: "Plain".into(),
            ..Default::default()
        }
    }

    #[test]
    fn every_kind_of_parameter_has_a_place_and_a_range_that_holds_its_default() {
        let mut angle = number("a", "Double", &[45.0]);
        angle.double = "Angle".into();
        let mut point = number("p", "Double2D", &[0.5, 0.5]);
        (point.double, point.normalised) = ("XYAbsolute".into(), true);
        let mut part = number("w", "Double", &[0.25]);
        (part.double, part.normalised) = ("X".into(), true);
        let mut inside = number("n", "Double", &[3.0]);
        inside.parent = "g".into();
        let group = Said { name: "g".into(), kind: "Group".into(), label: "Lens".into(), ..Default::default() };
        let hidden = Said { secret: true, ..number("h", "Double", &[1.0]) };
        let button = Said { name: "b".into(), kind: "PushButton".into(), label: "Analyse".into(), ..Default::default() };
        let said = [
            group,
            number("s", "Double3D", &[1.0, 2.0, 5e7]),
            number("i", "Integer", &[7.0]),
            number("c", "RGBA", &[1.0, 0.5, 0.0, 1.0]),
            angle,
            point,
            part,
            inside,
            hidden,
            button,
        ];
        let (shown, entries, left) = table(&said);
        assert_eq!(shown.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["s:x", "s:y", "s:z", "i", "c", "a", "p", "w", "n"]);
        assert_eq!((left, entries.len()), (vec!["Analyse".to_owned()], 7));
        assert_eq!(shown[8].group.as_deref(), Some("Lens"));
        for p in &shown {
            if let (VideoParamKind::Number { min, max, soft_min, soft_max, .. }, ParamValue::Float(v)) = (&p.kind, &p.default) {
                assert!(min <= soft_min && soft_min < soft_max && soft_max <= max && (*min..=*max).contains(v), "{p:?}");
            }
        }
    }

    /// One second into a clip of four, at half size.
    fn job<'a>(effect: &'a EffectInstance, input: &'a Image) -> Job<'a> {
        const NONE: &dyn Fn(f64) -> Option<Image> = &|_| None;
        Job { effect, t: Tick::from_seconds_f64(1.0), input, scale: 0.5, seconds: 1.0, length: 4.0, frame_rate: 25.0, frame: NONE, offline: true }
    }

    #[test]
    fn positions_count_from_the_other_corner_and_movement_is_sent_along() {
        let mut point = number("p", "Double2D", &[0.5, 0.5]);
        (point.double, point.normalised) = ("XYAbsolute".into(), true);
        let mut part = number("w", "Double", &[0.25]);
        (part.double, part.normalised) = ("X".into(), true);
        let (shown, entries, _) = table(&[point, part, number("g", "Double", &[0.0])]);
        let mut e = EffectInstance::bare("ofx:x:1");
        shown.iter().for_each(|p| drop(e.params.insert(p.id.clone(), Param::new(p.default.clone()))));
        let image = Image::new(100, 50);
        let key = |s: f64, v: f64| filmcraft_project::Keyframe::new(Tick::from_seconds_f64(s), ParamValue::Float(v));
        e.params.get_mut("g").unwrap().keyframes = vec![key(0.0, 0.0), key(2.0, 50.0)];
        let sets: Vec<Set> = entries.iter().map(|x| x.set(&job(&e, &image)).unwrap()).collect();
        // the picture is 200 by 100 full-resolution pixels
        assert_eq!((&sets[0].now[..], &sets[1].now[..]), (&[100.0, 50.0][..], &[50.0][..]));
        assert!((sets[2].now[0] - 25.0).abs() < 1e-3 && sets[2].keys == [0.0, 50.0], "{:?}", sets[2]);
        let next = sets[2].samples.iter().find(|s| (s.0 - 26.0).abs() < 1e-6).unwrap();
        assert!((next.1[0] - 26.0).abs() < 1e-2, "{next:?}");
        e.params.get_mut("p").unwrap().value = ParamValue::Vec2(filmcraft_geom::Vec2::new(10.0, 20.0));
        assert_eq!(entries[0].set(&job(&e, &image)).unwrap().now, [10.0, 80.0]);
    }
}
