//! Sequence Index panel (Window ▸ Sequence Index): the active sequence as a table to search and filter. A click on a row
//! selects its clip and moves the playhead to it. The rows are the engine's ([`filmcraft_engine::sequence_index`]).
//!
//! Automation ids: `sequenceIndex.query`, `sequenceIndex.filter`, `sequenceIndex.export`, `sequenceIndex.count`,
//! `sequenceIndex.row.<n>`.

use craft::behavior::{ColumnKey, ColumnWidth, DisplayOrder, IconId, ItemSource};
use craft::host::PickRequest;
use craft::theme::ControlSize;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{
    ActivateOn, Bind, CollectionEvent, ColumnSpec, Entry, Gap, Pad, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Sizing,
};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row as Line, Stack};
use craft::ui::list::{CellStatus, ListRow};
use craft::ui::pickers::Select;
use craft::ui::primitives::IconSpec;
use craft::ui::style::TypeRole;
use craft::ui::table::Table;
use craft::ui::text::TextField;
use egui::Rect;
use filmcraft_engine::sequence_index::{self, Filter, Row, RowKind};
use filmcraft_project::ItemId;
use serde_json::json;

use crate::FilmcraftApp;

const NAME: ColumnKey = ColumnKey::new("name");
const TRACK: ColumnKey = ColumnKey::new("track");
const START: ColumnKey = ColumnKey::new("start");
const END: ColumnKey = ColumnKey::new("end");
const LENGTH: ColumnKey = ColumnKey::new("duration");
const STATUS: ColumnKey = ColumnKey::new("status");
const EFFECTS: ColumnKey = ColumnKey::new("effects");
const LABEL: ColumnKey = ColumnKey::new("label");

/// What the panel keeps between frames. Nothing of it is saved.
#[derive(Default)]
pub struct State {
    query: String,
    filter: Filter,
    /// What `rows` were made for: the sequence, the project's revision, the filter and the query.
    made: Option<(ItemId, u64, Filter, String)>,
    rows: Vec<Row>,
}

struct Rows<'a>(&'a [Row]);

impl DisplayOrder<usize> for Rows<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn key(&self, at: usize) -> usize {
        at
    }
}

impl ItemSource<usize> for Rows<'_> {}

fn filter_name(filter: Filter) -> &'static str {
    match filter {
        Filter::All => tl!("Everything"),
        Filter::Offline => tl!("Offline media"),
        Filter::Flash => tl!("Flash frames"),
        Filter::Transitions => tl!("Transitions"),
        Filter::Effects => tl!("With effects"),
        Filter::Disabled => tl!("Disabled"),
        Filter::Captions => tl!("Captions"),
    }
}

fn icon(kind: RowKind) -> &'static str {
    match kind {
        RowKind::Video => "film",
        RowKind::Audio => "audio",
        RowKind::Graphic => "type",
        RowKind::Transition => "transition",
        RowKind::Caption => "captions",
        RowKind::Gap => "minus",
    }
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    Stack::new().fill().pad(Pad::Regular).show_at(ui, rect, |ui, _| body(app, ui));
}

fn body(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let Some(sequence) = app.session.state.active_sequence else {
        Text::new(tl!("No sequence open")).role(TypeRole::Label).show(ui);
        return;
    };
    let mut state = std::mem::take(&mut app.sequence_index);
    let mut export = false;
    TextField::search(tl!("Search the sequence"), Bind::bound(&mut state.query))
        .placeholder(tl!("Name, track, effect, label"))
        .automation_key("sequenceIndex.query")
        .show(ui);
    Line::new().fill_width().gap(Gap::Item).show(ui, |ui, _| {
        let entries = Filter::ALL.map(|f| Entry::new(f, filter_name(f)).key(f.id()));
        Select::new(tl!("Show"), Bind::bound(&mut state.filter), &entries).automation_key("sequenceIndex.filter").show(ui);
        export = Button::new(tl!("Export CSV…")).size(ControlSize::Sm).automation_key("sequenceIndex.export").show(ui).clicked();
    });
    let wanted = (sequence, app.session.revision, state.filter, state.query.clone());
    if state.made.as_ref() != Some(&wanted) {
        state.rows = app
            .session
            .active_sequence()
            .map(|q| sequence_index::filtered(sequence_index::rows(&app.session, q), state.filter, &state.query))
            .unwrap_or_default();
        state.made = Some(wanted);
    }
    Text::new(tlf!("{count} rows", count = state.rows.len())).role(TypeRole::Caption).shade(Shade::Muted).automation_key("sequenceIndex.count").show(ui);
    let picked = table(app, ui, &state.rows);
    if let Some(row) = picked.and_then(|n| state.rows.get(n)) {
        app.session.set_playhead(row.start);
        if matches!(row.kind, RowKind::Video | RowKind::Audio | RowKind::Graphic)
            && let Some(id) = row.id
            && let Err(e) = app.session.execute("timeline.select", json!({"clips": [id]}))
        {
            app.status(e.to_string());
        }
    }
    if export {
        let params = json!({"filter": state.filter.id(), "query": state.query});
        let name = app.session.project.item(sequence).map_or_else(|| "Sequence".to_owned(), |i| i.name.clone());
        export_as(app, &name, params);
    }
    app.sequence_index = state;
}

/// Ask where the CSV file goes and write the rows shown to it.
fn export_as(app: &mut FilmcraftApp, name: &str, params: serde_json::Value) {
    let pick = PickRequest::save("sequenceIndex").file_name(format!("{name}.csv")).filter("CSV", &["csv"]);
    app.pick_ui(pick, move |app, picked| {
        let Some(path) = picked.first_path().map(|p| p.to_string_lossy().into_owned()) else { return };
        let mut params = params;
        params["path"] = json!(path);
        match app.session.execute("sequence.exportIndex", params) {
            Ok(v) => app.status(tlf!("{count} rows written to {path}", count = v["rows"].as_u64().unwrap_or(0), path)),
            Err(e) => app.status(e.to_string()),
        }
    });
}

/// The table; returns the row that was clicked.
fn table(app: &FilmcraftApp, ui: &mut egui::Ui, rows: &[Row]) -> Option<usize> {
    let q = app.session.active_sequence()?;
    let (rate, drop) = (q.settings.frame_rate, q.settings.drop_frame);
    let clock = |t| filmcraft_time::format_time(t, rate, drop, q.settings.display, i64::from(q.settings.sample_rate));
    let specs = vec![
        ColumnSpec::new(NAME, tl!("Name"), ColumnWidth::Fixed(170.0)).resizable(),
        ColumnSpec::new(TRACK, tl!("Track"), ColumnWidth::Fixed(44.0)).resizable(),
        ColumnSpec::new(START, tl!("Start"), ColumnWidth::Fixed(88.0)).resizable(),
        ColumnSpec::new(END, tl!("End"), ColumnWidth::Fixed(88.0)).resizable(),
        ColumnSpec::new(LENGTH, tl!("Duration"), ColumnWidth::Fixed(88.0)).resizable(),
        ColumnSpec::new(STATUS, tl!("Status"), ColumnWidth::Fixed(84.0)).resizable(),
        ColumnSpec::new(EFFECTS, tl!("Effects"), ColumnWidth::Fixed(140.0)).resizable(),
        ColumnSpec::new(LABEL, tl!("Label"), ColumnWidth::Fixed(72.0)).resizable(),
    ];
    let out = Table::<usize>::new(tl!("Sequence Index"), specs)
        .automation_key("sequenceIndex")
        .select(SelectMode::Single)
        .allow_empty(true)
        .activate(ActivateOn::Click)
        .striped(true)
        .sizing(Sizing::Fill)
        .show_items(ui, &Rows(rows), &mut |at, icx| {
            let Some(row) = rows.get(*at) else { return ListRow::spacer() };
            let name = if row.kind == RowKind::Gap { tl!("Gap").to_owned() } else { row.name.clone() };
            let mut line = ListRow::new(name)
                .cells(icx.cells())
                .striped(icx.row.striped)
                .icon(IconSpec::svg(IconId::new(icon(row.kind))))
                .automation_key(format!("sequenceIndex.row.{at}"))
                .cell(TRACK, row.track.clone())
                .cell(START, clock(row.start))
                .cell(END, clock(row.end))
                .cell(LENGTH, clock(row.end - row.start))
                .cell(EFFECTS, row.effects.join(", "))
                .cell(LABEL, row.label.clone());
            // the state that matters most, in words and in colour
            let status = if row.offline {
                Some((Tone::Bad, tl!("Offline")))
            } else if row.flash {
                Some((Tone::Bad, tl!("Flash frame")))
            } else if !row.enabled {
                Some((Tone::Neutral, tl!("Disabled")))
            } else {
                None
            };
            if let Some((tone, text)) = status {
                line = line.cell_status(STATUS, CellStatus::new(tone, text));
            }
            line
        });
    out.events.into_iter().find_map(|e| if let CollectionEvent::Activate(at) = e { Some(at) } else { None })
}
