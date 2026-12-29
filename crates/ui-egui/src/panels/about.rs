//! Help ▸ About Sutra Motion: the framework's About dialog over the app's name and version, the credit to FilmCraft,
//! the contributor and model credits of FilmCraft baked in at build time (`build.rs`), and the licence texts. The
//! dialog opens its own link (`Cx::open_url`); its automation ids are `AboutDialog`'s.

use std::sync::LazyLock;

use craft::behavior::IconId;
use craft::ui::contract::Bind;
use craft::ui::patterns::form_dialogs::{
    AboutColumn, AboutDialog, AboutImage, AboutInfo, AboutLayout, AboutLicense, AboutLink, Contributor, Credits, ModelCredit,
};

use crate::FilmcraftApp;
use crate::links;

/// A contributor row of the generated table: commit stats and, only when that person chose them
/// in a verified people.toml entry, their names. An empty `first_commit` is a contributor with
/// pull requests but no commits.
struct Row {
    login: &'static str,
    display_name: Option<&'static str>,
    real_name: Option<&'static str>,
    prs: u64,
    commits: u64,
    lines_added: u64,
    lines_deleted: u64,
    binary_added: u64,
    binary_deleted: u64,
    first_commit: &'static str,
    last_commit: &'static str,
}

/// A model row of the generated table: the work credited to one AI model version.
struct ModelRow {
    company: &'static str,
    model: &'static str,
    version: &'static str,
    commits: u64,
    lines_added: u64,
    lines_deleted: u64,
}

// `TOTAL_COMMITS`, `CONTRIBUTORS: &[Row]` and `MODELS: &[ModelRow]`, written by `build.rs`.
include!(concat!(env!("OUT_DIR"), "/credits.rs"));

/// The credits tables, mapped from the generated rows once.
static CREDITS: LazyLock<Credits> = LazyLock::new(|| {
    let contributors: Vec<Contributor> = CONTRIBUTORS
        .iter()
        .map(|row| {
            let mut contributor = Contributor::new(row.login)
                .profile(format!("https://github.com/{}", row.login))
                .counts(row.prs, row.commits)
                .lines(row.lines_added, row.lines_deleted)
                .binary(row.binary_added, row.binary_deleted)
                .active(row.first_commit, row.last_commit);
            if let Some(name) = row.display_name {
                contributor = contributor.display_name(name);
            }
            if let Some(name) = row.real_name {
                contributor = contributor.real_name(name);
            }
            contributor
        })
        .collect();
    let models: Vec<ModelCredit> =
        MODELS.iter().map(|row| ModelCredit::new(row.company, row.model, row.version).work(row.commits, row.lines_added, row.lines_deleted)).collect();
    Credits::new(contributors, models, TOTAL_COMMITS)
});

/// No contributors and no models: what the dialog shows while the control channel holds
/// `aboutCredits: "empty"`.
static NO_CREDITS: LazyLock<Credits> = LazyLock::new(Credits::default);

/// Draws the dialog while it is open; true while it stays open (OK, Enter, Escape and the close
/// box close it).
pub(crate) fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui) -> bool {
    let info = info();
    let credits = if app.holds.credits_empty { &*NO_CREDITS } else { credits() };
    let mut open = true;
    let out = AboutDialog::new(&info, credits)
        .licenses(&LICENSES[..])
        // a narrow column from the start edge
        .layout(AboutLayout::Column)
        .column(AboutColumn::Start)
        // the dialog opens a link itself (`Cx::open_url`'s route), as production's About did
        .open_links(true)
        .opened(Bind::bound(&mut open))
        .show(ui);
    open && out.closed.is_none()
}

/// The credit FilmCraft's licence and brand terms ask for: shown as written in every interface language.
pub(crate) const BASED_ON: &str = "Based on FilmCraft by the ArtCraft Team and contributors, MIT OR Apache-2.0.";

/// The app's mark: ink on a light interface, cream on a dark one.
fn mark() -> AboutImage {
    AboutImage::svg("Sutra Motion", include_bytes!("../../../../assets/app-icon/sutra-motion-mark.svg"))
        .dark(include_bytes!("../../../../assets/app-icon/sutra-motion-mark-dark.svg"))
}

/// The name, version, credit and link the dialog shows, then the line of the bundled fonts.
pub(crate) fn info() -> AboutInfo {
    let blurb = format!("{}\n{BASED_ON}", tl!("An early build of a video editor for the Mac."));
    AboutInfo::new(crate::os_window::name(), blurb, crate::os_window::display_version())
        .mark(mark())
        .links([AboutLink::new(tl!("FilmCraft source code on GitHub").to_owned(), links::FILMCRAFT_SOURCE).icon(IconId::new("code"))])
        .built_with(tl!("MIT OR Apache-2.0. Fonts: Inter, Noto Serif and JetBrains Mono (SIL OFL 1.1).").to_owned())
}

/// The licence texts of the Licenses tab: the app's own two, with the original copyright lines, and the notices of the
/// third-party material it is built with.
static LICENSES: LazyLock<[AboutLicense; 3]> = LazyLock::new(|| {
    [
        AboutLicense::new("Sutra Motion and FilmCraft: MIT", include_str!("../../../../LICENSE-MIT")),
        AboutLicense::new("Sutra Motion and FilmCraft: Apache-2.0", include_str!("../../../../LICENSE-APACHE")),
        AboutLicense::new("Third-party material", include_str!("../../../../NOTICE")),
    ]
});

/// The contributor and model credits baked in at build time.
pub(crate) fn credits() -> &'static Credits {
    &CREDITS
}
