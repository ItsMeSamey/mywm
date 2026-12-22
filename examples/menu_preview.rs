fn main() {
    let font = my_wm::ui::font().unwrap();
    let pix = my_wm::ui::menu(
        my_wm::policy::Theme::Dark,
        "",
        &[
            "kitty", "brave", "dolphin", "mpv", "subl", "firefox", "code", "foot", "btop", "htop",
        ],
        1,
        &font,
        1,
    );
    pix.save_png(".tmp/rofi-menu.png").unwrap();
    let rows = [
        "mouse_sensitivity = -0.50",
        "touchpad_sensitivity = -0.50",
        "mouse_scroll_multiplier = 1.00",
        "touchpad_scroll_multiplier = 1.50",
        "natural_scroll = true",
        "drag_lock = true",
        "disable_while_typing = false",
        "repeat_rate = 40",
        "repeat_delay = 190",
        "idle_lock_seconds = 300",
        "cursor_hide_seconds = 5",
        "osd_seconds = 2",
    ]
    .map(String::from);
    for scale in [1, 2] {
        let p = my_wm::ui::settings(&rows, 4, &font, 960 * scale, 620 * scale);
        assert_eq!((p.width(), p.height()), (960 * scale, 620 * scale));
        p.save_png(format!(".tmp/settings-{scale}.png")).unwrap();
    }
}
