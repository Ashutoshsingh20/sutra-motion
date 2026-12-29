//! Search panel (Window ▸ Search): finds moments in the project's clips by what the picture shows, writing in it, what
//! is said, names, markers and notes ([`filmcraft_engine::media_search`]). Looking through the clips runs in the
//! background, on this computer, when the user asks for it. A result opens in the Source monitor at its moment.
//!
//! Automation ids: `search.query`, `search.kind.<all|name|spoken|visual|text|marker|note>`, `search.analyze`,
//! `search.cancel`, `search.similar`, `search.hit.<n>` (opens it), `search.hit.<n>.similar`.

use craft::theme::ControlSize;
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, Entry, Gap, Pad, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::{Rect, Sense, vec2};
use filmcraft_engine::media_search::{self, Hit, Kind};
use filmcraft_project::ItemId;
use filmcraft_time::Tick;
use serde_json::json;

use crate::FilmcraftApp;
use crate::dock::PanelKind;

/// The most results drawn; more would only be scrolled past.
const SHOWN: usize = 200;
const THUMB: egui::Vec2 = vec2(96.0, 54.0);

/// What the panel keeps between frames. Nothing of it is saved.
#[derive(Default)]
pub struct State {
    pub query: String,
    /// `None`: everything.
    kind: Option<Kind>,
    /// The results are of the picture that was in the Source monitor, not of the query.
    similar: Option<(ItemId, Tick)>,
    /// What the results shown were found for, and at which state of the project and the analysis.
    asked: Option<(String, Option<Kind>, Option<(ItemId, Tick)>, u64, usize)>,
    hits: Vec<Hit>,
    /// Why there are no results.
    problem: Option<String>,
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Name => tl!("Name"),
        Kind::Spoken => tl!("Spoken"),
        Kind::Visual => tl!("In the picture"),
        Kind::Text => tl!("Writing"),
        Kind::Marker => tl!("Marker"),
        Kind::Note => tl!("Note"),
    }
}

/// Open the panel with the cursor in its search field.
pub(crate) fn open(app: &mut FilmcraftApp, ctx: &egui::Context) {
    app.show_panel(PanelKind::Search);
    ctx.data_mut(|d| d.insert_temp(focus_id(), true));
}

fn focus_id() -> egui::Id {
    egui::Id::unique("filmcraft.mediaSearch.focus")
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    Stack::new().fill().pad(Pad::Regular).show_at(ui, rect, |ui, _| body(app, ui));
}

fn body(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let mut state = std::mem::take(&mut app.footage);
    let field = TextField::search(tl!("Search footage"), Bind::bound(&mut state.query))
        .placeholder(tl!("Objects, places, words said, names"))
        .automation_key("search.query")
        .show(ui);
    if ui.ctx().data_mut(|d| d.remove_temp::<bool>(focus_id())).unwrap_or(false) {
        ui.ctx().memory_mut(|m| m.request_focus(field.response.id));
    }
    let entries =
        std::iter::once(Entry::new(None, tl!("All")).key("all")).chain(Kind::ALL.map(|k| Entry::new(Some(k), kind_name(k)).key(k.id()))).collect::<Vec<_>>();
    egui::ScrollArea::horizontal().id_salt("search.kinds").show(ui, |ui| {
        if let Some(kind) = Segmented::new(tl!("Search in"), Bind::given(state.kind), &entries).automation_key("search.kind").show(ui).value() {
            state.kind = *kind;
        }
    });
    analysis(app, ui);

    let source = app.session.state.source_item.map(|item| (item, app.session.state.source_playhead));
    if app.session.media_search.viewer.is_some()
        && let Some(now) = source
        && Button::new(tl!("Find Shots Like the Source Monitor")).size(ControlSize::Sm).automation_key("search.similar").show(ui).clicked()
    {
        state.similar = Some(now);
        state.query.clear();
    }
    if !state.query.trim().is_empty() {
        state.similar = None;
    }
    refresh(app, &mut state);
    results(app, ui, &mut state);
    app.footage = state;
}

/// How many clips were looked through, and the button that looks through the others.
fn analysis(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    let (clips, done) = media_search::coverage(&app.session);
    if clips == 0 {
        return;
    }
    if let Some((_, progress)) = media_search::running(&app.session) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        Row::new().fill_width().show(ui, |ui, _| {
            Text::new(tlf!("Looking through the clips: {percent} %", percent = (progress * 100.0).round() as u32)).role(TypeRole::Caption).show(ui);
            if Button::new(tl!("Stop")).size(ControlSize::Sm).automation_key("search.cancel").show(ui).clicked() {
                run(app, "footage.cancelAnalysis", json!({}));
            }
        });
        return;
    }
    if done == clips {
        Text::new(tlf!("All {count} clips can be searched by what they show.", count = clips)).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        return;
    }
    if app.session.media_search.viewer.is_none() {
        Text::new(tl!("Searching by what a picture shows needs the Mac app.")).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        return;
    }
    Row::new().fill_width().show(ui, |ui, _| {
        Text::new(tlf!("{done} of {count} clips looked through", done = done, count = clips)).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
        let tip = tl!("Looks at a picture every two seconds, on this Mac. Nothing is sent anywhere.");
        if Button::new(tl!("Look Through Clips")).size(ControlSize::Sm).tooltip(tip).automation_key("search.analyze").show(ui).clicked() {
            run(app, "footage.analyze", json!({}));
        }
    });
}

fn run(app: &mut FilmcraftApp, command: &str, params: serde_json::Value) {
    if let Err(e) = app.session.execute(command, params) {
        app.status(e.to_string());
    }
}

/// Search again when what is asked, the project or the clips looked through changed.
fn refresh(app: &FilmcraftApp, state: &mut State) {
    let (_, done) = media_search::coverage(&app.session);
    let asked = (state.query.trim().to_owned(), state.kind, state.similar, app.session.revision, done);
    if state.asked.as_ref() == Some(&asked) {
        return;
    }
    state.problem = None;
    state.hits = match state.similar {
        Some((item, time)) => media_search::similar(&app.session, item, time, SHOWN).unwrap_or_else(|e| {
            state.problem = Some(e.to_string());
            Vec::new()
        }),
        None => {
            let kinds: Vec<Kind> = state.kind.map_or_else(|| Kind::ALL.to_vec(), |k| vec![k]);
            media_search::find(&app.session, &state.query, &kinds, None, SHOWN)
        }
    };
    state.asked = Some(asked);
}

fn results(app: &mut FilmcraftApp, ui: &mut egui::Ui, state: &mut State) {
    if let Some(problem) = &state.problem {
        Notice::new(Tone::Warn, problem.clone()).layout(NoticeLayout::Inline).show(ui);
        return;
    }
    if state.query.trim().is_empty() && state.similar.is_none() {
        Text::new(tl!("Type what you are looking for, such as beach, laptop, or a sentence somebody says.")).shade(Shade::Muted).show(ui);
        return;
    }
    if state.hits.is_empty() {
        Text::new(tl!("Nothing found")).shade(Shade::Muted).automation_key("search.none").show(ui);
        return;
    }
    Text::new(tlf!("{count} results", count = state.hits.len())).role(TypeRole::Caption).shade(Shade::Muted).automation_key("search.count").show(ui);
    let (mut open, mut similar) = (None, None);
    let height = THUMB.y + 8.0;
    egui::ScrollArea::vertical().id_salt("search.results").auto_shrink([false, false]).show_rows(ui, height, state.hits.len(), |ui, rows| {
        for n in rows {
            let Some(hit) = state.hits.get(n) else { continue };
            Row::new().gap(Gap::Item).fill_width().show(ui, |ui, _| {
                let (rect, picture) = ui.allocate_exact_size(THUMB, Sense::click());
                ui.painter().rect_filled(rect, 2.0, egui::Color32::BLACK);
                // the middle of the stretch: what was looked at
                let middle = Tick(hit.start.0 + (hit.end.0 - hit.start.0) / 2);
                if let Some((texture, size)) = app.thumbnail(ui.ctx(), ItemId(hit.item), middle, 192) {
                    let shown = super::monitor::fit(rect, size.x, size.y);
                    ui.painter().image(texture, shown, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                }
                Stack::new().show(ui, |ui, _| {
                    let link = Button::new(hit.name.clone())
                        .size(ControlSize::Sm)
                        .tooltip(tl!("Open in the Source monitor"))
                        .automation_key(format!("search.hit.{n}"));
                    if link.show(ui).clicked() || picture.clicked() {
                        open = Some(n);
                    }
                    let place = if hit.kind == Kind::Name || hit.kind == Kind::Note { String::new() } else { format!("{} · ", clock(hit.start)) };
                    Text::new(format!("{place}{}: {}", kind_name(hit.kind), hit.matched)).role(TypeRole::Caption).shade(Shade::Muted).show(ui);
                });
                if picture.secondary_clicked() {
                    similar = Some((ItemId(hit.item), middle));
                }
            });
        }
    });
    if let Some(hit) = open.and_then(|n| state.hits.get(n)).cloned() {
        run(app, "source.open", json!({"item": hit.item}));
        run(app, "source.setPlayhead", json!({"time": hit.start.0}));
        app.show_panel(PanelKind::Source);
    }
    if let Some(now) = similar {
        state.similar = Some(now);
        state.query.clear();
    }
}

fn clock(t: Tick) -> String {
    let s = t.seconds().max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}
