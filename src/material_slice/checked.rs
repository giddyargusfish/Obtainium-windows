//! Inert data-driven detail proof. The sample release assets are metadata
//! strings only. No network, source activation, profile, or package action.
use super::{Bounds, Palette, Scene};
use obtainium_windows::{
    Repo, Tracked,
    compat::{Architecture, Device},
    foreground_release::ForegroundRelease,
    material_view::{AppCard, Primary, inspect},
    release_binding::{Reply, SourceScope},
    source_policy::checked_github_fixture,
};
use serde_json::json;
use std::time::SystemTime;

pub(super) fn app(path: &str, name: &str, recorded: &str) -> Tracked {
    serde_json::from_value(json!({
        "repo": Repo::parse(path).unwrap(), "labels": {"name":name}, "recorded_tag":recorded
    }))
    .unwrap()
}

/// An authored, checked reply for one source. `file` prefixes the two package names.
pub(super) fn reply(
    item: &Tracked,
    path: &str,
    file: &str,
    tag: &str,
    licensed: bool,
) -> Reply<ForegroundRelease> {
    let assets = ["x64", "arm64"].map(|arch| {
        let name = format!("{file}-{arch}-setup.exe");
        json!({
            "name":name, "size":1048576, "state":"uploaded", "digest":format!("sha256:{}", "1".repeat(64)),
            "browser_download_url":format!("https://github.com/{path}/releases/download/{tag}/{name}")
        })
    });
    let release = json!({
        "tag_name":tag, "draft":false, "prerelease":false,
        "published_at":"2026-12-21T08:00:00Z", "body":"Offline sample release. Nothing will be downloaded.",
        "assets":assets
    });
    let license = json!({"path":"LICENSE", "html_url":format!("https://github.com/{path}/blob/refs/tags/{tag}/LICENSE"),
        "license":{"spdx_id":if licensed { "MIT" } else { "NOASSERTION" }}});
    let checked = checked_github_fixture(
        &item.repo,
        &serde_json::to_vec(&release).unwrap(),
        &serde_json::to_vec(&license).unwrap(),
    )
    .unwrap();
    Reply::new(
        SourceScope::new(item),
        Ok(ForegroundRelease::ordinary(checked)),
    )
}

pub(super) fn device() -> Device {
    Device {
        host: Some(Architecture::X64),
        process: Some(Architecture::X64),
        ..Default::default()
    }
}

pub(super) fn sample(licensed: bool) -> AppCard {
    let path = "fixture/demo-notes";
    let item = app(path, "Demo Notes", "v9.8.6");
    let reply = reply(&item, path, "DemoNotes", "v9.8.7", licensed);
    inspect(&item, Some(&reply), &device(), None, SystemTime::now())
}

pub(super) fn action_style(p: Palette, card: &AppCard) -> (&'static str, u32, u32) {
    match card.primary {
        Primary::Candidate => ("Review package", p.primary, p.on_primary),
        Primary::ReviewOnly => ("Review choices", p.fab, p.on_fab),
        Primary::Off => ("Package actions off", p.card, p.quiet),
    }
}

pub(super) fn action(s: &mut Scene, p: Palette, x: f32, card: &AppCard) {
    let (label, paint, ink) = action_style(p, card);
    s.fill(paint, Bounds(x, 291.0, x + 203.0, 332.0), 21.0);
    s.centered(label, ink, Bounds(x + 8.0, 291.0, x + 195.0, 332.0), 14.0);
}

pub(super) fn packages(s: &mut Scene, p: Palette, x: f32, end: f32, height: f32, card: &AppCard) {
    let start = x + 16.0;
    let last = end - 16.0;
    if card.packages.is_empty() || last - start < 315.0 || height < 627.0 {
        return;
    }
    s.label(
        "Installer packages",
        p.ink,
        Bounds(start, 430.0, last, 463.0),
        22.0,
    );
    let one = start + (last - start) * 0.32;
    let two = start + (last - start) * 0.79;
    let top = 467.0;
    let row_bottom = |row: usize| top + 38.0 + 51.0 * row as f32;
    for yy in std::iter::once(top).chain((0..=card.packages.len()).map(row_bottom)) {
        s.line(p.outline, Bounds(start, yy, last, yy), 1.0);
    }
    for xx in [start, one, two, last] {
        s.line(
            p.outline,
            Bounds(xx, top, xx, row_bottom(card.packages.len())),
            1.0,
        );
    }
    let labels = [
        ("Assessment", start, one),
        ("Filename", one, two),
        ("Architecture", two, last),
    ];
    for (heading, a, b) in labels {
        s.label(
            heading,
            p.ink,
            Bounds(a + 14.0, top, b - 5.0, top + 38.0),
            13.0,
        );
    }
    for (i, row) in card.packages.iter().enumerate() {
        let a = row_bottom(i);
        for (label, left, right) in [
            (row.assessment, start, one),
            (row.filename.as_str(), one, two),
            (row.architecture, two, last),
        ] {
            s.label(
                label,
                p.ink,
                Bounds(left + 14.0, a, right - 5.0, a + 51.0),
                13.0,
            );
        }
    }
    if card.more_packages > 0 {
        let bottom = row_bottom(card.packages.len());
        s.label(
            &format!("{} more", card.more_packages),
            p.quiet,
            Bounds(start, bottom + 6.0, last, bottom + 33.0),
            13.0,
        );
    }
}

#[test]
fn checked_card_draw_commands_keep_held_rows_absent() {
    use super::{Brightness, Layout, MaterialPalette};
    let show = |licensed| {
        Layout::new(1251.0, 675.0)
            .scene_with_card(
                Brightness::Light.palette(),
                true,
                false,
                Some(&sample(licensed)),
            )
            .held
            .iter()
            .map(|text| String::from_utf16(text).unwrap())
            .collect::<Vec<_>>()
    };
    let ready = show(true);
    let held = show(false);
    for both in [&ready, &held] {
        assert!(both.iter().any(|label| label == "Demo Notes"));
        assert!(both.iter().any(|label| label == "Recorded version: v9.8.6"));
        assert!(!both.iter().any(|label| label == "Download package"));
        assert!(!both.iter().any(|label| label.contains("https://")));
    }
    assert!(ready.iter().any(|label| label == "Review package"));
    assert!(
        ready
            .iter()
            .any(|label| label == "DemoNotes-arm64-setup.exe")
    );
    assert!(held.iter().any(|label| label == "Package actions off"));
    assert!(
        !held
            .iter()
            .any(|label| label.ends_with(".exe") || label == "Installer packages")
    );
}
