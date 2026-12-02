//! The F1 panel's production layout and pixels, independent of Windows/D3D12.
//!
//! Rasterised only when its contents or dimensions change. The compact layout
//! scrolls the rows while keeping the selected row, status and keyboard help
//! inside the viewport. No additional render pass or font dependency is needed.

pub(super) const WIDTH: u32 = 512;
pub(super) const HEIGHT: u32 = 334;
const BODY_TOP: u32 = 62;
const FOOTER: u32 = 62;
pub(super) const ROW_HEIGHT: u32 = 11;
const CELL: u32 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
}

impl Layout {
    pub fn fit(width: u32, height: u32) -> Self {
        let margin = if width >= 96 && height >= 96 { 16 } else { 0 };
        let available_width = width.saturating_sub(margin * 2).max(1);
        let available_height = height.saturating_sub(margin * 2).max(1);
        let scale = (available_width / WIDTH).min(available_height / HEIGHT).max(1);
        Self {
            width: WIDTH.min(available_width / scale),
            height: HEIGHT.min(available_height / scale),
            scale,
        }
    }

    pub fn pixels(self) -> (u32, u32) {
        (self.width * self.scale, self.height * self.scale)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Badge {
    Restart,
    Live,
    Enter,
    None,
}

#[derive(Clone, Debug)]
pub(super) struct Row {
    pub label: String,
    pub value: String,
    pub group: &'static str,
    pub badge: Badge,
    pub changed: bool,
    pub selected: bool,
}

pub(super) struct Screen {
    pub brand: &'static str,
    pub title: &'static str,
    pub subtitle: String,
    pub rows: Vec<Row>,
    pub detail: [String; 3],
    pub note: String,
    pub help: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PixelFormat {
    Rgba8,
    Bgra8,
    Rgb10A2,
    Rgba16Float,
}

impl PixelFormat {
    pub fn bytes(self) -> usize {
        if self == Self::Rgba16Float { 8 } else { 4 }
    }
}

const BACK: u8 = 0;
const PANEL: u8 = 1;
const FOOT: u8 = 2;
const BORDER: u8 = 3;
const RULE: u8 = 4;
const TEXT: u8 = 5;
const MUTED: u8 = 6;
const ROSE: u8 = 7;
const AMBER: u8 = 8;
const CHIP: u8 = 9;
const TEAL: u8 = 10;
const LIVE_CHIP: u8 = 11;
const RESTART_CHIP: u8 = 12;
const SUN: u8 = 13;
const SUN_LOW: u8 = 14;
const SECTION: u8 = 15;
const COLOURS: [[u8; 3]; 16] = [
    [12, 9, 20],
    [25, 20, 38],
    [19, 15, 31],
    [97, 71, 111],
    [51, 37, 66],
    [250, 240, 247],
    [200, 181, 207],
    [255, 157, 195],
    [255, 204, 145],
    [49, 38, 65],
    [124, 232, 215],
    [29, 57, 61],
    [67, 44, 54],
    [224, 128, 155],
    [171, 83, 129],
    [226, 167, 221],
];
const RAMP: u8 = 32;
const HEADER: u8 = COLOURS.len() as u8;
const HORIZON: u8 = HEADER + RAMP;
const SELECTED: u8 = HORIZON + RAMP;
const GRADIENTS: [[[u8; 3]; 2]; 3] = [
    [[33, 29, 62], [89, 39, 75]],
    [[111, 225, 214], [255, 170, 120]],
    [[91, 42, 86], [57, 38, 75]],
];

struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    glyph: fn(u8) -> [u8; 7],
}

impl Canvas {
    fn new(layout: Layout, glyph: fn(u8) -> [u8; 7]) -> Self {
        Self { width: layout.width, height: layout.height, pixels: vec![BACK; (layout.width * layout.height) as usize], glyph }
    }

    fn rectangle(&mut self, x: u32, y: u32, width: u32, height: u32, colour: u8) {
        let right = x.saturating_add(width).min(self.width);
        let bottom = y.saturating_add(height).min(self.height);
        for row in y.min(self.height)..bottom {
            let start = (row * self.width + x.min(self.width)) as usize;
            let end = (row * self.width + right) as usize;
            self.pixels[start..end].fill(colour);
        }
    }

    fn gradient(&mut self, x: u32, y: u32, width: u32, height: u32, ramp: u8) {
        if width == 0 { return; }
        for column in 0..width {
            let shade = column * u32::from(RAMP - 1) / width.saturating_sub(1).max(1);
            self.rectangle(x + column, y, 1, height, ramp + shade as u8);
        }
    }

    fn pill(&mut self, x: u32, y: u32, width: u32, colour: u8) {
        self.rectangle(x + 2, y, width.saturating_sub(4), 9, colour);
        self.rectangle(x, y + 2, width, 5, colour);
        self.rectangle(x + 1, y + 1, width.saturating_sub(2), 7, colour);
    }

    fn text(&mut self, x: u32, y: u32, value: &str, colour: u8, scale: u32, columns: usize) {
        if columns == 0 { return; }
        let text: Vec<u8> = value.bytes().map(|c| c.to_ascii_uppercase()).collect();
        let shortened = text.len() > columns;
        for index in 0..text.len().min(columns) {
            let c = if shortened && columns >= 3 && index >= columns - 3 { b'.' } else { text[index] };
            let rows = (self.glyph)(c);
            for (gy, bits) in rows.iter().enumerate() {
                for gx in 0..5 {
                    if (bits >> (4 - gx)) & 1 != 0 {
                        self.rectangle(x + (index as u32 * CELL + gx) * scale, y + gy as u32 * scale, scale, scale, colour);
                    }
                }
            }
        }
    }
}

/// A visible slice of actual rows, including enough room for section headers.
/// This is shared with tests so short windows cannot silently lose selection.
pub(super) fn visible_rows(rows: &[Row], available: u32) -> (usize, usize, bool) {
    if rows.is_empty() || available < ROW_HEIGHT { return (0, 0, false); }
    let selected = rows.iter().position(|row| row.selected).unwrap_or(0);
    let groups = available >= ROW_HEIGHT * 2;
    let height = |first: usize, end: usize| -> u32 {
        let mut used = 0;
        let mut group = None;
        for row in &rows[first..end] {
            if groups && group != Some(row.group) {
                used += ROW_HEIGHT;
                group = Some(row.group);
            }
            used += ROW_HEIGHT;
        }
        used
    };
    let mut first = 0;
    while first < selected && height(first, selected + 1) > available { first += 1; }
    let mut end = selected + 1;
    while end < rows.len() && height(first, end + 1) <= available { end += 1; }
    while first > 0 && height(first - 1, end) <= available { first -= 1; }
    (first, end, groups)
}

fn row(canvas: &mut Canvas, item: &Row, y: u32) {
    let width = canvas.width;
    let pad = if width >= 360 { 16 } else { 10 };
    let right = width.saturating_sub(pad);
    if item.selected {
        canvas.gradient(pad - 4, y - 2, width.saturating_sub(2 * pad - 8), ROW_HEIGHT, SELECTED);
        canvas.rectangle(pad - 4, y - 2, 2, ROW_HEIGHT, ROSE);
    }
    let (badge, badge_fill, badge_text) = match item.badge {
        Badge::Restart => ("RESTART", RESTART_CHIP, AMBER),
        Badge::Live => ("LIVE", LIVE_CHIP, TEAL),
        Badge::Enter if item.selected => ("ENTER", CHIP, ROSE),
        _ => ("", CHIP, MUTED),
    };
    let badge_width = if badge.is_empty() { 0 } else { 7 * CELL + 12 };
    let badge_x = right.saturating_sub(badge_width);
    if !badge.is_empty() {
        canvas.pill(badge_x, y - 1, badge_width, badge_fill);
        let inset = (badge_width - badge.len() as u32 * CELL) / 2;
        canvas.text(badge_x + inset, y, badge, badge_text, 1, badge.len());
    }
    let value_width = if item.value.is_empty() { 0 } else { (width / 3).min(158) };
    let value_right = badge_x.saturating_sub(8);
    let value_x = value_right.saturating_sub(value_width);
    if value_width != 0 {
        let columns = value_width.saturating_sub(24) as usize / CELL as usize;
        let length = item.value.len().min(columns) as u32;
        let x = value_right.saturating_sub(12 + length * CELL);
        if item.selected {
            canvas.pill(value_x, y - 1, value_width, FOOT);
            canvas.text(value_x + 6, y, "<", ROSE, 1, 1);
            canvas.text(value_right.saturating_sub(8), y, ">", ROSE, 1, 1);
        }
        canvas.text(x, y, &item.value, if item.changed { AMBER } else { TEXT }, 1, columns);
    }
    let label_right = if value_width != 0 { value_x.saturating_sub(8) } else { badge_x.saturating_sub(8) };
    let label_x = pad + 4;
    if item.changed {
        canvas.rectangle(pad - 1, y + 2, 2, 2, AMBER);
    }
    canvas.text(label_x, y, &item.label, TEXT, 1, label_right.saturating_sub(label_x) as usize / CELL as usize);
}

fn sunset(out: &mut Canvas) {
    if out.width < 320 { return; }
    let center = out.width - 65;
    for y in 0..37i32 {
        let offset = y - 18;
        let reach = (18 * 18 - offset * offset).max(0).isqrt() as u32;
        if y <= 19 || y % 4 <= 1 {
            out.rectangle(center - reach, 7 + y as u32, reach * 2 + 1, 1, if y <= 19 { SUN } else { SUN_LOW });
        }
    }
    out.rectangle(center - 31, 44, 62, 1, SUN_LOW);
    out.rectangle(center - 18, 47, 36, 1, SUN_LOW);
}

fn keyboard_help(out: &mut Canvas, y: u32, help: &str) {
    let available = out.width.saturating_sub(32);
    let parts = help.split("   ");
    let needed: u32 = parts.clone().map(|part| part.len() as u32 * CELL + 22).sum();
    if needed > available {
        out.text(16, y, help, MUTED, 1, (available / CELL) as usize);
        return;
    }
    let mut x = 16;
    for part in parts {
        let (key, action) = part.split_once(' ').unwrap_or((part, ""));
        let width = key.len() as u32 * CELL + 10;
        out.pill(x, y - 1, width, CHIP);
        out.text(x + 5, y, key, TEXT, 1, key.len());
        out.text(x + width + 4, y, action, MUTED, 1, action.len());
        x += width + action.len() as u32 * CELL + 12;
    }
}

fn panel(screen: &Screen, layout: Layout, glyph: fn(u8) -> [u8; 7]) -> Canvas {
    let mut out = Canvas::new(layout, glyph);
    let (width, height) = (layout.width, layout.height);
    out.rectangle(1, 1, width.saturating_sub(2), height.saturating_sub(2), BORDER);
    out.rectangle(2, 2, width.saturating_sub(4), height.saturating_sub(4), PANEL);
    out.gradient(2, 2, width.saturating_sub(4), 53.min(height.saturating_sub(4)), HEADER);
    sunset(&mut out);
    out.gradient(2, 54, width.saturating_sub(4), 2, HORIZON);
    let title_scale = if width >= 220 { 2 } else { 1 };
    let header_text = width.saturating_sub(if width >= 320 { 117 } else { 36 });
    out.text(18, 10, screen.brand, ROSE, 1, (header_text / CELL) as usize);
    out.text(18, 21, screen.title, TEXT, title_scale, (header_text / (CELL * title_scale)) as usize);
    out.text(18, 40, &screen.subtitle, MUTED, 1, (header_text / CELL) as usize);

    let body_bottom = height.saturating_sub(FOOTER);
    let available = body_bottom.saturating_sub(BODY_TOP);
    let (first, end, groups) = visible_rows(&screen.rows, available);
    let mut y = BODY_TOP;
    let mut group = None;
    for item in &screen.rows[first..end] {
        if groups && group != Some(item.group) {
            out.text(16, y + 1, item.group, SECTION, 1, width.saturating_sub(32) as usize / CELL as usize);
            let rule = 24 + item.group.len() as u32 * CELL;
            out.rectangle(rule, y + 4, width.saturating_sub(rule + 16), 1, RULE);
            group = Some(item.group);
            y += ROW_HEIGHT;
        }
        row(&mut out, item, y + 1);
        y += ROW_HEIGHT;
    }
    if end - first < screen.rows.len() && available > 0 {
        let track_x = width.saturating_sub(6);
        out.rectangle(track_x, BODY_TOP, 1, available, BORDER);
        let total = screen.rows.len().max(1) as u32;
        let thumb_height = (available * (end - first) as u32 / total).max(4).min(available);
        let thumb_y = BODY_TOP + (available - thumb_height) * first as u32 / (total.saturating_sub((end - first) as u32)).max(1);
        out.rectangle(track_x.saturating_sub(1), thumb_y, 2, thumb_height, ROSE);
    }

    if height >= 130 {
        let foot = height - 59;
        out.rectangle(2, foot - 3, width.saturating_sub(4), 1, BORDER);
        out.rectangle(2, foot - 2, width.saturating_sub(4), 58, FOOT);
        let columns = width.saturating_sub(32) as usize / CELL as usize;
        for (index, detail) in screen.detail.iter().enumerate() {
            out.text(16, foot + 3 + index as u32 * 9, detail, if index == 0 { TEXT } else { MUTED }, 1, columns);
        }
        let attention = screen.note.contains("FAILED") || screen.note.contains("COULD NOT") || screen.note.contains("AGAIN:")
            || screen.note.starts_with("NO ") || screen.note.contains("NOT KNOWN");
        out.text(16, height - 27, &screen.note, if attention { AMBER } else { TEAL }, 1, columns);
        keyboard_help(&mut out, height - 13, screen.help);
    }
    out
}

fn half(value: u8) -> u16 {
    if value == 0 { return 0; }
    // Every nonzero u8/255 value is a normal half: [0.0039, 1]. Round to
    // nearest, ties-to-even; an overflowing mantissa naturally advances exp.
    let bits = (f32::from(value) / 255.0).to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = bits & 0x7f_ffff;
    let base = ((exp as u32) << 10) | (mantissa >> 13);
    let tail = mantissa & 0x1fff;
    (base + u32::from(tail > 0x1000 || (tail == 0x1000 && base & 1 != 0))) as u16
}

pub(super) fn encoded_colour(rgb: [u8; 3], format: PixelFormat) -> [u8; 8] {
    let [r, g, b] = rgb;
    let mut bytes = [0; 8];
    match format {
        PixelFormat::Rgba8 => bytes[..4].copy_from_slice(&[r, g, b, 255]),
        PixelFormat::Bgra8 => bytes[..4].copy_from_slice(&[b, g, r, 255]),
        PixelFormat::Rgb10A2 => {
            let channel = |c: u8| (u32::from(c) * 1023 + 127) / 255;
            let pixel = channel(r) | (channel(g) << 10) | (channel(b) << 20) | (3 << 30);
            bytes[..4].copy_from_slice(&pixel.to_le_bytes());
        }
        PixelFormat::Rgba16Float => {
            for (index, value) in [half(r), half(g), half(b), 0x3c00].iter().enumerate() {
                bytes[index * 2..index * 2 + 2].copy_from_slice(&value.to_le_bytes());
            }
        }
    }
    bytes
}

pub(super) fn render(screen: &Screen, layout: Layout, format: PixelFormat, pitch: usize, glyph: fn(u8) -> [u8; 7]) -> Vec<u8> {
    let base = panel(screen, layout, glyph);
    let (width, height) = layout.pixels();
    let bytes = format.bytes();
    assert!(pitch >= width as usize * bytes);
    let mut output = vec![0; pitch * height as usize];
    let mut palette: Vec<_> = COLOURS.iter().map(|&colour| encoded_colour(colour, format)).collect();
    for [from, to] in GRADIENTS {
        for step in 0..RAMP {
            let steps = u32::from(RAMP - 1);
            let step = u32::from(step);
            let colour = std::array::from_fn(|channel| {
                ((u32::from(from[channel]) * (steps - step) + u32::from(to[channel]) * step + steps / 2) / steps) as u8
            });
            palette.push(encoded_colour(colour, format));
        }
    }
    for y in 0..layout.height {
        let top = y as usize * layout.scale as usize * pitch;
        for x in 0..layout.width {
            let colour = &palette[base.pixels[(y * layout.width + x) as usize] as usize][..bytes];
            for dx in 0..layout.scale {
                let at = top + (x * layout.scale + dx) as usize * bytes;
                output[at..at + bytes].copy_from_slice(colour);
            }
        }
        for dy in 1..layout.scale as usize {
            output.copy_within(top..top + pitch, top + dy * pitch);
        }
    }
    output
}
