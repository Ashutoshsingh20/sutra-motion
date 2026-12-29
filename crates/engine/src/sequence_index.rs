//! The sequence as a list: every clip, transition, caption and short gap with its place and state, to search, filter
//! and write to a CSV file.
//!
//! | command | does |
//! |---|---|
//! | `sequence.index` | the rows, filtered |
//! | `sequence.exportIndex` | the same rows as a CSV file |

use filmcraft_project::{ItemKind, MediaRef, Sequence, Track, TrackKind, graphic};
use filmcraft_time::Tick;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, NamedKeys, bad, has_seq, str_p};
use crate::{EngineError, Result, Session};

/// A clip or gap this many frames long or shorter is one nobody meant to be there.
const FLASH_FRAMES: i64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RowKind {
    Video,
    Audio,
    Graphic,
    Transition,
    Caption,
    Gap,
}

impl RowKind {
    pub fn id(self) -> &'static str {
        match self {
            RowKind::Video => "video",
            RowKind::Audio => "audio",
            RowKind::Graphic => "graphic",
            RowKind::Transition => "transition",
            RowKind::Caption => "caption",
            RowKind::Gap => "gap",
        }
    }
}

/// Which rows are wanted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Filter {
    #[default]
    All,
    Offline,
    Flash,
    Transitions,
    Effects,
    Disabled,
    Captions,
}

impl Filter {
    pub const ALL: [Filter; 7] = [Filter::All, Filter::Offline, Filter::Flash, Filter::Transitions, Filter::Effects, Filter::Disabled, Filter::Captions];
    pub fn id(self) -> &'static str {
        match self {
            Filter::All => "all",
            Filter::Offline => "offline",
            Filter::Flash => "flash",
            Filter::Transitions => "transitions",
            Filter::Effects => "effects",
            Filter::Disabled => "disabled",
            Filter::Captions => "captions",
        }
    }
    fn takes(self, row: &Row) -> bool {
        match self {
            Filter::All => true,
            Filter::Offline => row.offline,
            Filter::Flash => row.flash,
            Filter::Transitions => row.kind == RowKind::Transition,
            Filter::Effects => !row.effects.is_empty() && row.kind != RowKind::Transition,
            Filter::Disabled => !row.enabled,
            Filter::Captions => row.kind == RowKind::Caption,
        }
    }
}

/// One line of the list.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// The clip, transition or caption; a gap has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub kind: RowKind,
    pub name: String,
    /// `V1`, `A2`, `C1`.
    pub track: String,
    pub start: Tick,
    pub end: Tick,
    /// The media time the clip starts at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Tick>,
    pub speed: f64,
    /// Names of the effects a person added.
    pub effects: Vec<String>,
    /// The media file's path, or what makes the picture.
    pub media: String,
    pub label: String,
    pub enabled: bool,
    pub offline: bool,
    /// So short that it is probably a mistake.
    pub flash: bool,
}

/// The rows of `q` in timeline order, those of one time from the top track down.
pub fn rows(s: &Session, q: &Sequence) -> Vec<Row> {
    let flash = q.settings.frame_rate.frame_duration().0 * FLASH_FRAMES;
    let short = |a: Tick, b: Tick| (b - a).0 <= flash;
    let mut out = Vec::new();
    let named = |prefix: &str, i: usize| format!("{prefix}{}", i + 1);
    let mut clips = |tracks: &[Track], prefix: &str| {
        for (i, tr) in tracks.iter().enumerate().rev() {
            let track = named(prefix, i);
            let mut before: Option<Tick> = None;
            for it in &tr.items {
                // a hole of a frame or two between clips shows as a flash of black, or a click
                if let Some(end) = before.filter(|end| it.start > *end && short(*end, it.start)) {
                    out.push(Row {
                        id: None,
                        kind: RowKind::Gap,
                        name: String::new(),
                        track: track.clone(),
                        start: end,
                        end: it.start,
                        source: None,
                        speed: 1.0,
                        effects: Vec::new(),
                        media: String::new(),
                        label: String::new(),
                        enabled: true,
                        offline: false,
                        flash: true,
                    });
                }
                before = Some(it.end());
                let item = s.project.item(it.item);
                let (media, offline) = match item.map(|i| &i.kind) {
                    Some(ItemKind::Media(m)) => (if let MediaRef::File { path, .. } = &m.media { path.clone() } else { String::new() }, m.offline),
                    Some(ItemKind::Subclip { parent, .. }) => match s.project.item(*parent).map(|i| &i.kind) {
                        Some(ItemKind::Media(m)) => (if let MediaRef::File { path, .. } = &m.media { path.clone() } else { String::new() }, m.offline),
                        _ => (String::new(), false),
                    },
                    None => (String::new(), true),
                    _ => (String::new(), false),
                };
                let kind = match (tr.kind, item.map(|i| &i.kind)) {
                    (_, Some(ItemKind::Graphic { .. })) => RowKind::Graphic,
                    (TrackKind::Audio, _) => RowKind::Audio,
                    _ => RowKind::Video,
                };
                let effects = it.effects.iter().filter(|e| !graphic::is_layer(e)).filter_map(|e| e.def().filter(|d| !d.intrinsic)).map(|d| d.name.to_string());
                out.push(Row {
                    id: Some(it.id.0),
                    kind,
                    name: it.name.clone(),
                    track: track.clone(),
                    start: it.start,
                    end: it.end(),
                    source: Some(it.source_in),
                    speed: if it.reverse { -it.speed } else { it.speed },
                    effects: effects.collect(),
                    media,
                    label: it.label.name().to_string(),
                    enabled: it.enabled,
                    offline,
                    flash: short(it.start, it.end()),
                });
            }
            for t in &tr.transitions {
                out.push(Row {
                    id: Some(t.id.0),
                    kind: RowKind::Transition,
                    name: t.effect.def().map_or_else(|| t.effect.effect.clone(), |d| d.name.to_string()),
                    track: track.clone(),
                    start: t.start,
                    end: t.end(),
                    source: None,
                    speed: 1.0,
                    effects: Vec::new(),
                    media: String::new(),
                    label: String::new(),
                    enabled: t.effect.enabled,
                    offline: false,
                    flash: false,
                });
            }
        }
    };
    clips(&q.video_tracks, "V");
    clips(&q.audio_tracks, "A");
    for (i, tr) in q.caption_tracks.iter().enumerate() {
        out.extend(tr.captions.iter().map(|c| Row {
            id: Some(c.id.0),
            kind: RowKind::Caption,
            name: c.plain_lines().join(" "),
            track: named("C", i),
            start: c.start,
            end: c.end(),
            source: None,
            speed: 1.0,
            effects: Vec::new(),
            media: String::new(),
            label: String::new(),
            enabled: tr.enabled,
            offline: false,
            flash: short(c.start, c.end()),
        }));
    }
    out.sort_by_key(|r| r.start);
    out
}

/// The rows `filter` and `query` leave: every word of the query is in the name, track, effects, media, label or kind.
pub fn filtered(rows: Vec<Row>, filter: Filter, query: &str) -> Vec<Row> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    rows.into_iter()
        .filter(|r| filter.takes(r))
        .filter(|r| {
            let text = format!("{} {} {} {} {} {}", r.name, r.track, r.effects.join(" "), r.media, r.label, r.kind.id()).to_lowercase();
            words.iter().all(|w| text.contains(w.as_str()))
        })
        .collect()
}

fn wanted(s: &Session, p: &Value, id: &str) -> Result<Vec<Row>> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let filter = match str_p(p, "filter") {
        Some(f) => Filter::ALL.into_iter().find(|x| x.id() == f).ok_or_else(|| bad(id, format!("unknown filter `{f}`")))?,
        None => Filter::All,
    };
    Ok(filtered(rows(s, q), filter, str_p(p, "query").unwrap_or_default()))
}

fn list(s: &mut Session, p: &Value) -> Result<Value> {
    Ok(json!({"rows": wanted(s, p, "sequence.index")?}))
}

/// `text` as one CSV field. A field that a spreadsheet would run as a formula is kept as text.
fn field(text: &str) -> String {
    let text = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{text}") } else { text.to_string() };
    if text.contains([',', '"', '\n', '\r']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text }
}

/// The rows as a table with timecodes of the sequence.
pub fn csv(q: &Sequence, rows: &[Row]) -> String {
    let (rate, drop) = (q.settings.frame_rate, q.settings.drop_frame);
    let clock = |t: Tick| filmcraft_time::format_time(t, rate, drop, q.settings.display, i64::from(q.settings.sample_rate));
    let mut out = String::from("Name,Type,Track,Start,End,Duration,Media Start,Speed,Effects,Label,Status,Media\n");
    for r in rows {
        let status: Vec<&str> =
            [(r.offline, "Offline"), (!r.enabled, "Disabled"), (r.flash, "Flash frame")].into_iter().filter(|(on, _)| *on).map(|(_, s)| s).collect();
        let speed = if (r.speed - 1.0).abs() < 1e-9 { "100%".to_string() } else { format!("{:.2}%", r.speed * 100.0) };
        // the speed of a reversed clip is a number, not a formula
        let fields = [
            field(&r.name),
            r.kind.id().to_string(),
            r.track.clone(),
            clock(r.start),
            clock(r.end),
            clock(r.end - r.start),
            r.source.map(clock).unwrap_or_default(),
            speed,
            field(&r.effects.join("; ")),
            field(&r.label),
            status.join("; "),
            field(&r.media),
        ];
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

fn export(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "sequence.exportIndex";
    let path = str_p(p, "path").ok_or_else(|| bad(ID, "need `path`"))?.to_string();
    let rows = wanted(s, p, ID)?;
    let text = csv(s.active_sequence().ok_or(EngineError::NoSequence)?, &rows);
    s.services.write_file(&path, text.as_bytes()).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    Ok(json!({"path": path, "rows": rows.len()}))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    let spec =
        |id, label, params, run| CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: has_seq, run, journal: false, named: NamedKeys::NONE };
    const FILTER: &str = r#"{"filter":"all|offline|flash|transitions|effects|disabled|captions"?,"query":str?}"#;
    vec![
        spec("sequence.index", "Sequence Index", FILTER, list as fn(&mut Session, &Value) -> Result<Value>),
        spec(
            "sequence.exportIndex",
            "Export Sequence Index…",
            r#"{"path":str,"filter":"all|offline|flash|transitions|effects|disabled|captions"?,"query":str?} (a CSV file)"#,
            export,
        ),
    ]
}
