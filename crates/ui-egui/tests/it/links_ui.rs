//! Headless UI test of the Help menu, the About dialog and the places that held FilmCraft's community links.
//!
//! Set `FILMCRAFT_UI_SNAPSHOT_DIR=<dir>` to also render the window offscreen with wgpu and write
//! `links-*.png` there; without it no GPU is needed.

use crate::support::{Drive, Launch, builder, demo_session, driver, save_snapshot, with_snapshots};
use filmcraft_ui_egui::links;
use serde_json::json;

driver!(Driver);

impl Driver {
    fn demo() -> Self {
        Self::open(demo_session(), with_snapshots(builder()))
    }
    fn snapshot(&mut self, name: &str) {
        save_snapshot(self, 2, &format!("links-{name}.png"));
    }
}

/// Help and the window offer none of FilmCraft's community, website or issue links, and Home has no link footer.
#[test]
fn no_community_links_are_offered() {
    let mut d = Driver::demo();
    let menu = d.ok("ui.menu.list", json!({}));
    let rows = menu.as_array().expect("the menu rows");
    for id in ["help.discord", "help.website", "help.appPage", "help.github", "help.reportIssue"] {
        assert!(!rows.iter().any(|row| row["id"] == id), "{id} is gone");
    }
    let old = rows.iter().find(|row| row.to_string().contains("ArtCraft") || row["label"].as_str().is_some_and(|label| label.contains("FilmCraft")));
    assert!(old.is_none(), "a menu row names the old app: {old:?}");
    assert!(d.ids("header.discord").is_empty());
    d.snapshot("header");
    d.ok("engine.execute", json!({"command": "mode.home", "params": {}}));
    d.frames(3);
    assert!(d.ids("home.link.").is_empty());
    d.snapshot("home");
}

/// About names the app, credits FilmCraft in the words its licence and brand terms ask for, links to its source, and
/// carries the licence texts with the original copyright lines.
#[test]
fn about_credits_filmcraft_and_carries_the_licences() {
    use egui_kittest::kittest::Queryable as _;
    let mut d = Driver::demo();
    d.ok("engine.execute", json!({"command": "app.about", "params": {}}));
    d.frames(3);
    let credit = "Based on FilmCraft by the ArtCraft Team and contributors, MIT OR Apache-2.0";
    assert!(d.harness.query_all_by_label_contains("Sutra Motion").next().is_some(), "About names the app");
    assert!(d.harness.query_all_by(|node| [node.label(), node.value()].iter().flatten().any(|text| text.contains(credit))).next().is_some(), "{credit}");
    d.harness.query_by_label("FilmCraft source code on GitHub").expect("the credited source").click();
    crate::support::step(&mut d.harness, |_| {});
    let output = craft::ui::runtime::frame::take_output(&d.harness.ctx);
    let opened =
        |url: &str| output.opened.iter().any(|request| matches!(request, craft::ui::runtime::open::OpenRequest::Url { url: target, .. } if target == url));
    assert!(opened(links::FILMCRAFT_SOURCE), "the link opens the repository");
    d.snapshot("about");
    d.harness.query_by_label("Licenses").expect("the Licenses tab").click();
    d.frames(3);
    let original = "Copyright (c) 2026 ArtCraft Team and the FilmCraft contributors";
    assert!(
        d.harness.query_all_by(|node| [node.label(), node.value()].iter().flatten().any(|text| text.contains(original))).next().is_some(),
        "the original copyright line is shown"
    );
    d.snapshot("about-licenses");
    d.ok("ui.key", json!({"key": "Escape"}));
    d.frames(3);
    assert!(d.harness.state().dialog.is_none(), "Escape closes About");
}

#[test]
fn system_info_copies_a_report_for_bug_filing() {
    use egui_kittest::kittest::Queryable as _;
    let mut d = Driver::demo();
    let menu = d.ok("ui.menu.list", json!({}));
    assert!(menu.as_array().unwrap().iter().any(|row| row["id"] == "help.systemInfo"));
    let response = d.ok("engine.execute", json!({"command": "help.systemInfo", "params": {}}));
    assert_eq!(response["dialog"], "systemInfo");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while d.ids("systemInfo.copy").is_empty() {
        assert!(std::time::Instant::now() < deadline, "the system report never became ready");
        std::thread::yield_now();
        d.frames(1);
    }
    let copy = d.harness.query_by_label("Copy").expect("the Copy button is visible");
    copy.click();
    d.frames(3);
    let copied = craft::ui::runtime::commands::ClipboardHandle::of(&d.harness.ctx).read_text().unwrap().unwrap();
    // The report opens with the build it describes, and states the architecture it was built for.
    assert!(copied.lines().next().is_some_and(|header| header.contains(filmcraft_ui_egui::os_window::display_version())), "{copied}");
    assert!(copied.contains(std::env::consts::ARCH));
    // One fact per line, and the report says what it is: never a bare value.
    assert!(copied.lines().count() >= 4 && copied.lines().skip(1).all(|line| line.contains(": ")), "{copied}");
    // The command's report and the dialog's copy are one report, and says each fact once.
    assert_eq!(copied, response["report"].as_str().expect("the command answers with the report"));
    // On desktop the worker's snapshot is in it: the system's own name for itself, which the build's constants lack.
    if let Some(system) = craft::platform::diagnostics::collect(Default::default()) {
        let named = copied.lines().filter(|line| line.split_once(": ").is_some_and(|(_, value)| value == system.os)).count();
        assert_eq!(named, 1, "the system's name is one line of the report: {copied}");
    }
    let labels: Vec<&str> = copied.lines().skip(1).filter_map(|line| line.split_once(": ").map(|(label, _)| label)).collect();
    let unique: std::collections::BTreeSet<&str> = labels.iter().copied().collect();
    assert_eq!(labels.len(), unique.len(), "no fact is listed twice: {copied}");
}
