//! Standalone tests and pixel previews of the actual production F1 painter.
//! Build with rustc --edition=2024 --test (no Windows SDK or crate dependencies).
//! Set COASTLINE_MENU_PREVIEW_DIR to write PPM images for visual inspection.

#[path = "paint.rs"]
mod paint;
#[path = "../font/glyphs.rs"]
mod font;

use paint::{Badge, Layout, PixelFormat, Row, Screen};

fn settings(selected: usize) -> Screen {
    let choices = [
        ("RESOLUTION", "1440P", "DISPLAY AND PERFORMANCE", Badge::Restart),
        ("UPSCALING", "AUTOMATIC DLSS", "DISPLAY AND PERFORMANCE", Badge::Restart),
        ("FRAME RATE CAP", "120", "DISPLAY AND PERFORMANCE", Badge::Restart),
        ("MEMORY SAVING", "ON", "DISPLAY AND PERFORMANCE", Badge::Restart),
        ("MOUSE AND KEYBOARD", "ON", "INPUT", Badge::Restart),
        ("SHOW FPS", "ON", "ON-SCREEN INFORMATION", Badge::Live),
        ("STATISTICS PANEL", "OFF", "ON-SCREEN INFORMATION", Badge::Live),
    ];
    let mut rows: Vec<Row> = choices.into_iter().enumerate().map(|(index, (label, value, group, badge))| Row {
        label: label.to_owned(), value: value.to_owned(), group, badge, changed: index == 0, selected: index == selected,
    }).collect();
    for (index, label) in ["SAVE AND RESTART", "SAVE FOR NEXT START", "PREPARE SHADERS", "RESET SETTINGS", "EXPORT SAVE", "IMPORT SAVE", "KEY BINDINGS", "BACK TO GAME"].into_iter().enumerate() {
        rows.push(Row { label: label.to_owned(), value: String::new(), group: "SESSION ACTIONS", badge: Badge::Enter, changed: false, selected: selected == choices.len() + index });
    }
    let detail = match selected {
        5 | 6 => ["THIS SETTING APPLIES IMMEDIATELY TO THE CURRENT SESSION.", "LEFT/RIGHT CHANGES THE VALUE. ENTER ALSO CYCLES IT.", "CHANGES ARE SAVED AUTOMATICALLY."],
        14 => ["CLOSE THIS PANEL AND RETURN TO THE GAME.", "F1 OR ESC ALSO CLOSES THE PANEL.", ""],
        _ => ["THIS SETTING TAKES EFFECT THE NEXT TIME THE GAME STARTS.", "LEFT/RIGHT CHANGES THE VALUE. ENTER ALSO CYCLES IT.", "USE SAVE AND RESTART WHEN YOU ARE READY TO APPLY IT."],
    };
    Screen {
        brand: "COASTLINE", title: "SETTINGS", subtitle: String::new(), rows,
        detail: detail.map(str::to_owned),
        note: "SAVED. RESTART CHOICES APPLY AT THE NEXT START".to_owned(),
        help: "UP/DOWN SELECT   LEFT/RIGHT CHANGE   ENTER SELECT   F1/ESC CLOSE",
    }
}

fn bindings() -> Screen {
    let mut screen = settings(0);
    screen.title = "KEY BINDINGS";
    screen.subtitle = "CHOOSE A CONTROL, THEN PRESS ENTER TO ASSIGN A KEY.".to_owned();
    screen.rows = ["MOVE FORWARD", "MOVE BACK", "MOVE LEFT", "MOVE RIGHT", "RT (SHOOT, ACCELERATE)", "LT (AIM, BRAKE)", "A (CONFIRM)", "B (BACK)", "X", "Y (CAR IN OR OUT)", "LB", "RB", "LEFT STICK CLICK", "RIGHT STICK CLICK", "MENU", "VIEW", "D-PAD UP", "D-PAD DOWN", "D-PAD LEFT", "D-PAD RIGHT", "MOUSE SENSITIVITY"]
        .into_iter().enumerate().map(|(index, label)| Row { label: label.to_owned(), value: if index == 20 { "0.135" } else { "KEY" }.to_owned(), group: if index == 20 { "MOUSE" } else { "CONTROLS" }, badge: Badge::Live, changed: false, selected: index == 20 }).collect();
    screen.rows.push(Row { label: "BACK TO SETTINGS".to_owned(), value: String::new(), group: "ACTIONS", badge: Badge::Enter, changed: false, selected: false });
    screen.detail = ["THE KEY OR MOUSE BUTTON PRESSED REPLACES THE LINE KEYS.", "ESC CANCELS. LEFT/RIGHT CHANGES THE SENSITIVITY.", "SAVED TO BINDINGS.INI AND USED AT ONCE."].map(str::to_owned);
    screen.note = "MOUSE SENSITIVITY: 0.135".to_owned();
    screen.help = "UP/DOWN SELECT   ENTER REBIND   LEFT/RIGHT SENSITIVITY   ESC BACK";
    screen
}

fn import_confirmation() -> Screen {
    let mut screen = settings(0);
    screen.title = "IMPORT SAVE";
    screen.subtitle = "2 AVAILABLE. YOUR CURRENT SAVE IS BACKED UP BEFORE IMPORT.".to_owned();
    screen.rows = ["SAVE 2026-12-01-0610.ZIP", "SAVE 2026-11-30-1830.ZIP", "BACK TO SETTINGS"].into_iter().enumerate().map(|(index, label)| Row {
        label: label.to_owned(), value: String::new(), group: if index < 2 { "AVAILABLE SAVES" } else { "ACTIONS" }, badge: Badge::Enter, changed: false, selected: index == 0,
    }).collect();
    screen.detail = ["THE SAVE ZIPS IN SAVES, IN THE GAME FOLDER, NEWEST FIRST.", "ENTER TWICE: THE GAME RESTARTS WITH THE SAVE PICKED.", "YOUR OLD SAVE IS ZIPPED INTO SAVES FIRST, SO IT IS KEPT."].map(str::to_owned);
    screen.note = "ENTER AGAIN: IMPORT IT AND RESTART THE GAME".to_owned();
    screen.help = "UP/DOWN SELECT   ENTER TWICE IMPORTS   ESC BACK   F1 CLOSE";
    screen
}

#[test]
fn menu_layout_fits_standard_ultrawide_and_compact_windows() {
    for (width, height) in [(1280, 720), (1920, 1080), (2560, 1440), (3440, 1440), (800, 600), (800, 300), (320, 240)] {
        let layout = Layout::fit(width, height);
        let (w, h) = layout.pixels();
        assert!(w <= width && h <= height, "{width}x{height}: {layout:?}");
        assert!(w > 0 && h > 0);
        let image = paint::render(&settings(0), layout, PixelFormat::Rgba8, w as usize * 4, font::glyph);
        assert_eq!(image.len(), w as usize * h as usize * 4);
    }
    assert_eq!(Layout::fit(1280, 720).scale, 2);
    assert_eq!(Layout::fit(1920, 1080).scale, 3);
    assert_eq!(Layout::fit(2560, 1440).scale, 4);
}

#[test]
fn selected_menu_rows_remain_visible_when_sections_scroll() {
    for mut screen in [settings(0), bindings(), import_confirmation()] {
        for selected in 0..screen.rows.len() {
            for (index, row) in screen.rows.iter_mut().enumerate() { row.selected = index == selected; }
            for available in [11, 22, 33, 50, 100, 148, 200] {
                let (first, end, groups) = paint::visible_rows(&screen.rows, available);
                assert!(first <= selected && selected < end, "selected {selected} is not in {first}..{end}");
                let mut used = 0;
                let mut previous = None;
                for row in &screen.rows[first..end] {
                    if groups && previous != Some(row.group) { used += paint::ROW_HEIGHT; previous = Some(row.group); }
                    used += paint::ROW_HEIGHT;
                }
                assert!(used <= available);
            }
        }
    }
}

#[test]
fn menu_pixel_formats_preserve_channels_and_padding() {
    assert_eq!(&paint::encoded_colour([255, 0, 128], PixelFormat::Rgba8)[..4], &[255, 0, 128, 255]);
    assert_eq!(&paint::encoded_colour([255, 0, 128], PixelFormat::Bgra8)[..4], &[128, 0, 255, 255]);
    let packed = paint::encoded_colour([255, 0, 128], PixelFormat::Rgb10A2);
    let packed = u32::from_le_bytes(packed[..4].try_into().unwrap());
    assert_eq!(packed & 1023, 1023);
    assert_eq!((packed >> 10) & 1023, 0);
    assert_eq!((packed >> 20) & 1023, 514);
    assert_eq!(packed >> 30, 3);
    assert_eq!(paint::encoded_colour([255, 0, 128], PixelFormat::Rgba16Float), [0, 0x3c, 0, 0, 4, 0x38, 0, 0x3c]);
    let layout = Layout::fit(800, 300);
    let screen = settings(14);
    let (width, height) = layout.pixels();
    for format in [PixelFormat::Rgba8, PixelFormat::Bgra8, PixelFormat::Rgb10A2, PixelFormat::Rgba16Float] {
        let row_bytes = width as usize * format.bytes();
        let pitch = row_bytes + 29;
        let pixels = paint::render(&screen, layout, format, pitch, font::glyph);
        assert_eq!(pixels.len(), pitch * height as usize);
        for row in pixels.chunks_exact(pitch) {
            assert!(row[row_bytes..].iter().all(|byte| *byte == 0));
        }
    }
}

#[test]
fn menu_production_pixel_previews() {
    let output = std::env::var_os("COASTLINE_MENU_PREVIEW_DIR").map(std::path::PathBuf::from);
    if let Some(directory) = &output { std::fs::create_dir_all(directory).unwrap(); }
    let cases = [
        ("settings-1280x720", 1280, 720, settings(0)),
        ("settings-1920x1080", 1920, 1080, settings(0)),
        ("settings-2560x1440", 2560, 1440, settings(2)),
        ("settings-ultrawide-3440x1440", 3440, 1440, settings(5)),
        ("settings-compact-800x600", 800, 600, settings(0)),
        ("settings-short-800x300", 800, 300, settings(14)),
        ("bindings-1920x1080", 1920, 1080, bindings()),
        ("import-confirm-1920x1080", 1920, 1080, import_confirmation()),
    ];
    for (name, width, height, screen) in cases {
        let layout = Layout::fit(width, height);
        let (panel_width, panel_height) = layout.pixels();
        let panel = paint::render(&screen, layout, PixelFormat::Rgba8, panel_width as usize * 4, font::glyph);
        assert!(panel.chunks_exact(4).any(|p| p[..3] == [255, 157, 195]), "selection accent missing: {name}");
        assert!(panel.chunks_exact(4).any(|p| p[..3] == [111, 225, 214]), "horizon left edge missing: {name}");
        assert!(panel.chunks_exact(4).any(|p| p[..3] == [255, 170, 120]), "horizon right edge missing: {name}");
        if let Some(directory) = &output {
            // A synthetic dusk backdrop with bright sky and dark water.
            // The panel pixels come straight from the production painter.
            let mut rgb = vec![0; width as usize * height as usize * 3];
            let horizon = height * 2 / 3;
            for (y, row) in rgb.chunks_exact_mut(width as usize * 3).enumerate() {
                let y = y as u32;
                let (low, high, position, distance) = if y < horizon {
                    ([23, 29, 60], [194, 104, 144], y, horizon)
                } else {
                    ([49, 54, 103], [11, 16, 36], y - horizon, height - horizon)
                };
                let colour: [u8; 3] = std::array::from_fn(|channel| {
                    ((low[channel] * (distance - position) + high[channel] * position) / distance) as u8
                });
                for pixel in row.chunks_exact_mut(3) { pixel.copy_from_slice(&colour); }
            }
            let left = (width - panel_width) / 2;
            let top = (height - panel_height) / 2;
            for y in 0..panel_height {
                for x in 0..panel_width {
                    let from = (y as usize * panel_width as usize + x as usize) * 4;
                    let to = ((y + top) as usize * width as usize + (x + left) as usize) * 3;
                    rgb[to..to + 3].copy_from_slice(&panel[from..from + 3]);
                }
            }
            let mut ppm = format!("P6\n{width} {height}\n255\n").into_bytes();
            ppm.extend(rgb);
            std::fs::write(directory.join(format!("{name}.ppm")), ppm).unwrap();
        }
    }
}
