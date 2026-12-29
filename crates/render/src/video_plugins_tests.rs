//! Video plug-ins as effects, with a made-up plug-in system that can fail in every way a real one does.

use std::sync::atomic::AtomicU32;

use filmcraft_project::find_effect;

use super::*;

/// What the made-up plug-in does with a picture.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Darken,
    Nothing,
    Fail,
    Crash,
    Hang,
    NotANumber,
    WrongSize,
}

struct Fake {
    act: Mutex<Act>,
    asked: AtomicU32,
}

const ID: &str = "ofx:fake:1";

impl VideoPluginHost for Fake {
    fn list(&self) -> Vec<VideoPluginInfo> {
        vec![VideoPluginInfo { id: ID.into(), name: "Fake".into(), version: "1.0".into(), group: "Maker/Light".into() }]
    }
    fn rescan(&self) -> Vec<VideoPluginInfo> {
        self.list()
    }
    fn searching(&self) -> bool {
        false
    }
    fn unreadable(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    fn describe(&self, id: &str) -> Result<VideoPluginDescription, PluginError> {
        let info = self.list().into_iter().find(|i| i.id == id).ok_or(PluginError::Missing)?;
        let kind = VideoParamKind::Number { min: 0.0, max: 1.0, soft_min: 0.0, soft_max: 1.0, unit: String::new(), decimals: 2 };
        let params = vec![VideoParam { id: "k".into(), label: "K".into(), group: None, kind, default: ParamValue::Float(0.5), animatable: true }];
        Ok(VideoPluginDescription { info, params, left_out: Vec::new(), temporal: false })
    }
    fn render(&self, job: &Job) -> Result<Option<Image>, PluginError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let mut img = job.input.clone();
        match *lock(&self.act) {
            Act::Darken => img.px.iter_mut().for_each(|v| *v *= 0.5),
            Act::Nothing => return Ok(None),
            Act::Fail => return Err(PluginError::Failed("no".into())),
            Act::Crash => return Err(PluginError::Crashed),
            Act::Hang => return Err(PluginError::TimedOut),
            Act::NotANumber => img.px[2] = f32::NAN,
            Act::WrongSize => img = Image::new(1, 1),
        }
        Ok(Some(img))
    }
}

/// One test, because the plug-in system and the list of problems belong to the whole program.
#[test]
fn a_plug_in_changes_the_picture_or_leaves_it_and_says_why() {
    let host = Arc::new(Fake { act: Mutex::new(Act::Darken), asked: AtomicU32::new(0) });
    set_host(Some(host.clone()));
    let def = find_effect(ID).expect("the plug-in is an effect");
    assert_eq!((def.name, def.kind, def.category), ("Fake", EffectKind::Video, &["Video Effects", "Maker / Light"][..]));
    let e = def.instance();
    assert_eq!(e.plugin.as_ref().map(|p| p.name.as_str()), Some("Fake"));

    let mut clear = Image::new(4, 3);
    clear.px.fill(0.8);
    let run = |e: &EffectInstance, act: Act| {
        *lock(&host.act) = act;
        let mut img = clear.clone();
        let cx = FxCtx {
            t: Tick(0),
            px_scale: 1.0,
            mask_scale: 1.0,
            seconds: 0.0,
            timecode: "",
            clip_name: "",
            project: None,
            env: None,
            frame_rate: 25.0,
            working: Default::default(),
        };
        crate::effects::apply(&mut img, e, &cx);
        img
    };
    let half = run(&e, Act::Darken);
    assert!(half.px.iter().all(|v| (*v - 0.4).abs() < 1e-6) && problems().is_empty());
    assert_eq!(run(&e, Act::Nothing), clear);

    // every failure leaves the picture as it was, and is known by name
    for act in [Act::Fail, Act::NotANumber, Act::WrongSize] {
        assert_eq!(run(&e, act), clear, "{act:?}");
        let p = problems().remove(0);
        assert!(p.count == 1 && !p.bypassed() && p.message().starts_with("Fake "), "{act:?}: {p:?}");
        // it is asked again for the next picture, and the one that is missing stays on the list
        assert_eq!(run(&e, Act::Darken), half);
        let p = problems().remove(0);
        assert!(p.count == 0 && p.pictures >= 1, "{act:?}: an export would not know of it: {p:?}");
        retry(ID);
        assert!(problems().is_empty());
    }

    // a crash gets one more chance, silence gets none: whoever waits for it waits for a long time
    for (act, chances) in [(Act::Crash, 2), (Act::Hang, 1)] {
        let before = host.asked.load(Ordering::SeqCst);
        let serial = last_serial();
        (0..5).for_each(|_| assert_eq!(run(&e, act), clear));
        assert_eq!(host.asked.load(Ordering::SeqCst) - before, chances, "{act:?}");
        let p = problems().remove(0);
        assert!(p.bypassed() && p.pictures == 5 && p.serial > serial && p.report().contains("5 pictures"), "{act:?}: {p:?} {}", p.report());
        retry(ID);
        assert_eq!(run(&e, Act::Darken), half, "{act:?}: after Try Again");
    }

    // a plug-in of another computer keeps its name and lets the picture through
    let mut gone = e.clone();
    gone.effect = "ofx:gone:3".into();
    gone.plugin.as_mut().unwrap().name = "Vanished Glow".into();
    set_host(None);
    assert_eq!(run(&gone, Act::Darken), clear);
    assert!(problems()[0].message().starts_with("Vanished Glow is not installed"), "{:?}", problems());
    let def = gone.def().unwrap();
    assert!(def.name.contains("Vanished Glow") && def.kind == EffectKind::Video);
    set_host(None);
}
