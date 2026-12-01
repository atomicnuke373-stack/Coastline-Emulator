//! The F1 panel's production layout and pixels, independent of Windows/D3D12.
//!
//! Rasterised only when its contents or dimensions change. The compact layout
//! scrolls the rows while keeping the selected row, status and keyboard help
//! inside the viewport. No additional render pass or font dependency is needed.

pub(super) const WIDTH: u32 = 512;
pub(super) const HEIGHT: u32 = 320;
const BODY_TOP: u32 = 55;
const FOOTER: u32 = 65;
const ROW_HEIGHT: u32 = 10;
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
const HEADER: u8 = 2;
const BORDER: u8 = 3;
const SELECTED: u8 = 4;
const TEXT: u8 = 5;
const MUTED: u8 = 6;
const ACCENT: u8 = 7;
const AMBER: u8 = 8;
const CHIP: u8 = 9;
const PALETTE: [[u8; 3]; 10] = [
    [7, 13, 23],
    [14, 24, 39],
    [18, 33, 51],
    [39, 58, 77],
    [24, 66, 77],
    [231, 239, 248],
    [151, 170, 190],
    [111, 226, 204],
    [244, 198, 122],
    [28, 43, 62],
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
        canvas.rectangle(pad - 4, y - 1, width.saturating_sub(2 * pad - 8), ROW_HEIGHT, SELECTED);
        canvas.rectangle(pad - 4, y - 1, 2, ROW_HEIGHT, ACCENT);
    }
    let badge = match item.badge { Badge::Restart => "RESTART", Badge::Live => "LIVE", Badge::Enter => "ENTER", Badge::None => "" };
    let badge_width = if badge.is_empty() { 0 } else { badge.len() as u32 * CELL + 8 };
    let badge_x = right.saturating_sub(badge_width);
    if !badge.is_empty() {
        canvas.rectangle(badge_x, y - 1, badge_width, 9, if item.selected { HEADER } else { CHIP });
        canvas.text(badge_x + 4, y, badge, if item.badge == Badge::Live { ACCENT } else { MUTED }, 1, badge.len());
    }
    let value_width = if item.value.is_empty() { 0 } else { (item.value.len() as u32 * CELL + 16).min(width / 3) };
    let value_right = badge_x.saturating_sub(8);
    let value_x = value_right.saturating_sub(value_width);
    if value_width != 0 {
        canvas.rectangle(value_x, y - 1, value_width, 9, CHIP);
        let columns = value_width.saturating_sub(16) as usize / CELL as usize;
        canvas.text(value_x + 8, y, &item.value, if item.changed { AMBER } else if item.selected { ACCENT } else { TEXT }, 1, columns);
        if item.selected && value_width >= 28 {
            canvas.text(value_x + 1, y, "<", ACCENT, 1, 1);
            canvas.text(value_right - 6, y, ">", ACCENT, 1, 1);
        }
    }
    let label_right = if value_width != 0 { value_x.saturating_sub(8) } else { badge_x.saturating_sub(8) };
    let label_x = pad + 4;
    if item.changed {
        canvas.rectangle(pad - 1, y + 2, 2, 2, AMBER);
    }
    canvas.text(label_x, y, &item.label, TEXT, 1, label_right.saturating_sub(label_x) as usize / CELL as usize);
}

fn panel(screen: &Screen, layout: Layout, glyph: fn(u8) -> [u8; 7]) -> Canvas {
    let mut out = Canvas::new(layout, glyph);
    let (width, height) = (layout.width, layout.height);
    out.rectangle(1, 1, width.saturating_sub(2), height.saturating_sub(2), BORDER);
    out.rectangle(2, 2, width.saturating_sub(4), height.saturating_sub(4), PANEL);
    out.rectangle(2, 2, width.saturating_sub(4), 45.min(height.saturating_sub(4)), HEADER);
    out.rectangle(16, 12, 3, 19, ACCENT);
    let title_scale = if width >= 360 { 2 } else { 1 };
    out.text(26, 13, screen.brand, TEXT, title_scale, width.saturating_sub(50) as usize / (CELL * title_scale) as usize);
    if width >= 420 {
        let len = screen.title.len().min(22);
        out.text(width.saturating_sub(16 + len as u32 * CELL), 17, screen.title, ACCENT, 1, len);
    }
    out.text(26, 34, &screen.subtitle, MUTED, 1, width.saturating_sub(48) as usize / CELL as usize);

    let body_bottom = height.saturating_sub(FOOTER);
    let available = body_bottom.saturating_sub(BODY_TOP);
    let (first, end, groups) = visible_rows(&screen.rows, available);
    let mut y = BODY_TOP;
    let mut group = None;
    for item in &screen.rows[first..end] {
        if groups && group != Some(item.group) {
            out.text(16, y + 1, item.group, MUTED, 1, width.saturating_sub(32) as usize / CELL as usize);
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
        out.rectangle(track_x.saturating_sub(1), thumb_y, 2, thumb_height, ACCENT);
    }

    if height >= 130 {
        let foot = height - 59;
        out.rectangle(2, foot - 5, width.saturating_sub(4), 1, BORDER);
        let columns = width.saturating_sub(32) as usize / CELL as usize;
        for (index, detail) in screen.detail.iter().enumerate() {
            out.text(16, foot + index as u32 * 9, detail, if index == 0 { TEXT } else { MUTED }, 1, columns);
        }
        let attention = screen.note.contains("FAILED") || screen.note.contains("COULD NOT") || screen.note.contains("AGAIN:")
            || screen.note.starts_with("NO ") || screen.note.contains("NOT KNOWN");
        out.text(16, height - 27, &screen.note, if attention { AMBER } else { ACCENT }, 1, columns);
        out.text(16, height - 13, screen.help, MUTED, 1, columns);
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
    let palette = PALETTE.map(|colour| encoded_colour(colour, format));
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
