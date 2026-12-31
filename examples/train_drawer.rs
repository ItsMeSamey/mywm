//! Deterministic software-only Super+A workload for PGO and toolkit comparisons.
use mywm::{
    launcher::{self, App},
    ui,
};
use std::{hint::black_box, path::PathBuf};

fn main() {
    let out = std::env::args_os().nth(1).map(PathBuf::from);
    let font = ui::font().expect("install a supported UI font");
    let apps: Vec<_> = (0..256)
        .map(|n| App {
            name: format!(
                "{} {}",
                ["Terminal", "Files", "Écran", "Settings", "Editor"][n % 5],
                n % 10
            ),
            file: PathBuf::new(),
            icon: String::new(),
        })
        .collect();
    let labels = [
        "Brightness",
        "Contrast",
        "Volume",
        "Wi-Fi",
        "Bluetooth",
        "Settings",
        "Clipboard history",
        "Notification history",
        "Clock & timers",
        "Lock session",
        "Log off",
        "Media playback",
    ];
    let radios = [(true, "Test network".into()), (false, "Off".into())];
    let history = vec![
        (
            "Notification".to_owned(),
            "Long message with Unicode é\nsecond line".to_owned()
        );
        10
    ];
    for scale in [1, 2] {
        for pass in 0..if out.is_some() { 1 } else { 12 } {
            let query = ["", "e", "ter", "É"][pass % 4];
            let matched: Vec<_> = launcher::matching(&apps, query).collect();
            let render = |i, pix: tiny_skia::Pixmap| {
                if let Some(dir) = &out {
                    pix.save_png(dir.join(format!("{scale}-{i}.png"))).unwrap();
                }
                black_box(pix);
            };
            render(0, ui::app_search(query, matched.len(), false, &font, scale));
            for (i, app) in matched.iter().take(20).enumerate() {
                render(
                    i + 1,
                    ui::app_cell(&app.name, None, i == pass, &font, scale),
                );
            }
            render(
                21,
                ui::quick_panel(
                    &labels,
                    "75% Discharging",
                    &radios,
                    false,
                    (0, 0),
                    [Some(65), Some(50), Some(85)],
                    Some(false),
                    Some(false),
                    None,
                    pass,
                    &font,
                    scale,
                    None,
                ),
            );
            black_box(ui::history_panel(
                400,
                &font,
                scale,
                420,
                true,
                &history,
                &[],
                "",
                pass * 8,
                false,
                0,
                810,
            ));
            for n in 0..32 {
                black_box(ui::slider_patch(n % 3, Some(n as u8), Some(false), &font, scale));
                black_box(launcher::match_count_up_to(&apps, query, n + 1));
            }
        }
    }
}
