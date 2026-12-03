//! The card beside the pointer once dragged files leave the window: the first item's
//! icon and name, and how many more items come along. Windows draws it with GDI in
//! `file_transfer`; Linux renders it here and hands it to the compositor or X server.
use std::path::PathBuf;

/// Colours of the card, as RGB, taken from the app's palette.
#[derive(Clone)]
pub struct DragLook {
    pub background: [u8; 3],
    pub text: [u8; 3],
    pub weak: [u8; 3],
    pub accent: [u8; 3],
    #[cfg_attr(windows, allow(dead_code))]
    pub dark: bool,
    #[cfg_attr(windows, allow(dead_code))]
    pub round: bool,
}

impl DragLook {
    pub fn new(pal: &crate::theme::Palette) -> Self {
        let rgb = |c: egui::Color32| [c.r(), c.g(), c.b()];
        Self {
            background: rgb(pal.raised), text: rgb(pal.text), weak: rgb(pal.text_weak),
            accent: rgb(pal.accent), dark: pal.dark, round: pal.round,
        }
    }
}

/// What the card says: the first item's name, and how many more come with it.
pub fn caption(paths: &[PathBuf]) -> (String, Option<String>) {
    let first = paths.first().map(|p| crate::fsx::display_name(p)).unwrap_or_default();
    let more = match paths.len() {
        0 | 1 => None,
        2 => Some("+ 1 more item".into()),
        n => Some(format!("+ {} more items", n - 1)),
    };
    (first, more)
}

#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use resvg::{tiny_skia, usvg};
    use std::{path::Path, sync::{Arc, OnceLock}};

    /// A rendered card in pixels: premultiplied ARGB, little-endian (B, G, R, A bytes),
    /// as both `wl_shm` ARGB8888 and a 32-bit X visual take it.
    pub struct Card { pub width: u32, pub height: u32, pub bgra: Vec<u8> }

    /// Logical layout, matching the label inside the window and the card on Windows.
    const PAD_X: f32 = 12.0;
    const PAD_Y: f32 = 8.0;
    const GAP: f32 = 10.0;
    const ICON: f32 = 32.0;
    const MAX_TEXT: f32 = 300.0;
    const NAME_SIZE: f32 = 13.0;
    const MORE_SIZE: f32 = 12.0;
    /// Where the card sits relative to the pointer, below and to the right.
    pub const OFFSET: (i32, i32) = (16, 12);

    struct Fonts { db: Arc<usvg::fontdb::Database>, family: String }
    static FONTS: OnceLock<Fonts> = OnceLock::new();

    fn fonts() -> &'static Fonts {
        FONTS.get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            db.load_system_fonts();
            // Left to chance, unnamed text can land on a symbol font.
            let family = ["Noto Sans", "DejaVu Sans", "Liberation Sans", "Cantarell", "Arial"].into_iter()
                .find(|name| db.faces().any(|face| face.families.iter().any(|(family, _)| family == name)))
                .unwrap_or("sans-serif").to_string();
            db.set_sans_serif_family(&family);
            Fonts { db: Arc::new(db), family }
        })
    }

    /// Loads the system fonts off the UI thread as soon as a drag begins, so the
    /// card is ready by the time the pointer reaches the window's edge.
    pub fn warm() {
        static STARTED: std::sync::Once = std::sync::Once::new();
        STARTED.call_once(|| { let _ = std::thread::Builder::new().name("drag-fonts".into()).spawn(|| { fonts(); }); });
    }

    fn escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                // XML 1.0 cannot carry most control characters, even escaped.
                c if (c as u32) < 0x20 => out.push(' '),
                c => out.push(c),
            }
        }
        out
    }

    fn tree(svg: &str) -> Option<usvg::Tree> {
        let f = fonts();
        let options = usvg::Options { fontdb: f.db.clone(), font_family: f.family.clone(), ..Default::default() };
        usvg::Tree::from_str(svg, &options).ok()
    }

    fn text_element(x: f32, baseline: f32, size: f32, weight: u32, fill: [u8; 3], text: &str) -> String {
        let [r, g, b] = fill;
        format!(r#"<text x="{x}" y="{baseline}" font-size="{size}" font-weight="{weight}" fill="rgb({r},{g},{b})" xml:space="preserve">{}</text>"#,
            escape(text))
    }

    /// How far a line of text reaches to the right, in logical pixels.
    fn measure(text: &str, size: f32, weight: u32) -> f32 {
        if text.is_empty() { return 0.0; }
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="4000" height="100">{}</svg>"#,
            text_element(0.0, 50.0, size, weight, [0, 0, 0], text));
        tree(&svg).map_or(0.0, |t| t.root().bounding_box().right().max(0.0))
    }

    /// A long name loses its middle, keeping its end and extension in view.
    pub(super) fn fit(name: &str, size: f32, weight: u32) -> String {
        if measure(name, size, weight) <= MAX_TEXT { return name.to_string(); }
        let chars: Vec<char> = name.chars().collect();
        let tail = chars.len().min(12);
        let shortened = |head: usize| -> String {
            chars[..head].iter().chain(['…'].iter()).chain(chars[chars.len() - tail..].iter()).collect()
        };
        let (mut low, mut high) = (0, chars.len() - tail);
        while low < high {
            let mid = (low + high).div_ceil(2);
            if measure(&shortened(mid), size, weight) <= MAX_TEXT { low = mid } else { high = mid - 1 }
        }
        shortened(low)
    }

    fn hex(c: egui::Color32) -> String { format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b()) }

    /// The same glyphs the panes draw for a folder or a file (see `icons`).
    fn icon(path: &Path, x: f32, y: f32, s: f32, dark: bool) -> String {
        use crate::fsx::Kind;
        let folder = std::fs::metadata(path).is_ok_and(|m| m.is_dir());
        let darker = |c: egui::Color32, t: f32| crate::theme::blend(c, egui::Color32::BLACK, t);
        if folder {
            let base = Kind::Folder.color();
            let (back, front) = (hex(darker(base, 0.18)), hex(base));
            let h = s * 0.82;
            let top = y + (s - h) / 2.0;
            let r = (s * 0.12).clamp(1.0, 6.0);
            format!(concat!(
                r#"<rect x="{x}" y="{top}" width="{tw}" height="{th}" rx="{r}" fill="{back}"/>"#,
                r#"<rect x="{x}" y="{t1}" width="{s}" height="{h1}" rx="{r}" fill="{back}"/>"#,
                r#"<rect x="{x}" y="{t2}" width="{s}" height="{h2}" rx="{r}" fill="{front}"/>"#),
                x = x, top = top, tw = s * 0.45, th = s * 0.25, r = r, back = back, s = s,
                t1 = top + s * 0.12, h1 = h - s * 0.12, t2 = top + s * 0.26, h2 = h - s * 0.26, front = front)
        } else {
            let ext = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
            let kind = Kind::from_ext(&ext);
            let page_color = if dark { egui::Color32::from_rgb(0xE8, 0xE6, 0xEA) } else { egui::Color32::WHITE };
            let (h, w) = (s, s * 0.78);
            let (l, t) = (x + (s - w) / 2.0, y);
            let (r, b) = (l + w, t + h);
            let fold = w * 0.3;
            let outline = if dark { String::new() } else {
                format!(r##"<rect x="{}" y="{}" width="{}" height="{}" fill="none" stroke="#c0c0c0"/>"##, l - 0.5, t - 0.5, w + 1.0, h + 1.0)
            };
            format!(concat!("{outline}",
                r#"<path d="M{l} {t}H{fx}L{r} {fy}V{b}H{l}Z" fill="{page}"/>"#,
                r#"<path d="M{fx} {t}L{r} {fy}H{fx}Z" fill="{shade}"/>"#,
                r#"<rect x="{l}" y="{band}" width="{w}" height="{bh}" fill="{kind}"/>"#),
                outline = outline, l = l, t = t, fx = r - fold, r = r, fy = t + fold, b = b, page = hex(page_color),
                shade = hex(darker(page_color, 0.25)), band = b - h * 0.36, w = w, bh = h * 0.36, kind = hex(kind.color()))
        }
    }

    /// The card at `scale` device pixels per logical pixel. Its logical size is whole,
    /// so a Wayland buffer scale always divides the pixel size.
    pub fn render(paths: &[PathBuf], look: &DragLook, scale: u32) -> Option<Card> {
        let scale = scale.clamp(1, 8);
        let (name, more) = caption(paths);
        let name = fit(&name, NAME_SIZE, 600);
        let more = more.map(|m| fit(&m, MORE_SIZE, 400));
        let name_line = NAME_SIZE * 1.35;
        let more_line = if more.is_some() { MORE_SIZE * 1.35 } else { 0.0 };
        let text_w = measure(&name, NAME_SIZE, 600).max(more.as_deref().map_or(0.0, |m| measure(m, MORE_SIZE, 400))).max(1.0);
        let text_h = name_line + more_line;
        let width = (PAD_X + ICON + GAP + text_w + PAD_X).ceil();
        let height = (ICON.max(text_h) + 2.0 * PAD_Y).ceil();
        let left = PAD_X + ICON + GAP;
        let top = (height - text_h) / 2.0;
        // Baselines sit about a fifth of a line above each line's bottom.
        let mut body = icon(paths.first()?, PAD_X, (height - ICON) / 2.0, ICON, look.dark);
        body += &text_element(left, top + name_line * 0.76, NAME_SIZE, 600, look.text, &name);
        if let Some(more) = &more {
            body += &text_element(left, top + name_line + more_line * 0.76, MORE_SIZE, 400, look.weak, more);
        }
        let radius = if look.round { 6.0 } else { 0.0 };
        let ([br, bg, bb], [ar, ag, ab]) = (look.background, look.accent);
        let svg = format!(concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}">"#,
            // A 1 px accent edge: the accent card, and the ground one pixel inside it.
            r#"<rect width="{w}" height="{h}" rx="{r}" fill="rgb({ar},{ag},{ab})"/>"#,
            r#"<rect x="1" y="1" width="{iw}" height="{ih}" rx="{ri}" fill="rgb({br},{bg},{bb})"/>"#,
            "{body}</svg>"),
            w = width, h = height, iw = width - 2.0, ih = height - 2.0, r = radius, ri = (radius - 1.0f32).max(0.0),
            br = br, bg = bg, bb = bb, ar = ar, ag = ag, ab = ab, body = body);
        let tree = tree(&svg)?;
        let (pw, ph) = (width as u32 * scale, height as u32 * scale);
        let mut pixmap = tiny_skia::Pixmap::new(pw, ph)?;
        let s = scale as f32;
        resvg::render(&tree, tiny_skia::Transform::from_scale(s, s), &mut pixmap.as_mut());
        let mut bgra = pixmap.take();
        for p in bgra.as_chunks_mut::<4>().0 { p.swap(0, 2); }
        Some(Card { width: pw, height: ph, bgra })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn look(round: bool) -> DragLook {
        DragLook { background: [40, 40, 40], text: [240, 240, 240], weak: [160, 160, 160], accent: [80, 140, 255], dark: true, round }
    }

    #[test]
    fn the_caption_names_the_first_item_and_counts_the_rest() {
        let (a, b) = (PathBuf::from("/x/Raport kwartalny.pdf"), PathBuf::from("/x/notes.txt"));
        assert_eq!(caption(std::slice::from_ref(&a)), ("Raport kwartalny.pdf".into(), None));
        assert_eq!(caption(&[a.clone(), b.clone()]).1.as_deref(), Some("+ 1 more item"));
        assert_eq!(caption(&[a.clone(), b.clone(), a]).1.as_deref(), Some("+ 2 more items"));
    }

    #[test]
    fn a_drag_outside_the_window_shows_a_card_naming_the_files() {
        let root = std::env::temp_dir().join(format!("fc_dragcard_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("Raport <kwartalny> & co.pdf");
        std::fs::write(&file, b"x").unwrap();
        for scale in [1, 2] {
            let card = render(&[file.clone(), root.clone()], &look(true), scale).unwrap();
            let (w, h) = (card.width as usize, card.height as usize);
            assert!(w > h && h >= 48 * scale as usize, "unexpected card size {w}x{h}");
            assert_eq!(w % scale as usize + h % scale as usize, 0, "a buffer scale must divide the size");
            let alpha = |x: usize, y: usize| card.bgra[(y * w + x) * 4 + 3];
            // Rounded corners are see-through; the card itself is solid.
            assert_eq!(alpha(0, 0), 0);
            assert_eq!(alpha(w - 1, h - 1), 0);
            for y in h / 4..h * 3 / 4 {
                for x in w / 8..w * 7 / 8 { assert_eq!(alpha(x, y), 255, "pixel {x},{y}"); }
            }
            // Something besides the ground was drawn: the icon and the text.
            let ground = [40, 40, 40, 255];
            let drawn = card.bgra.as_chunks::<4>().0.iter().filter(|p| p[3] == 255 && **p != ground && p[..3] != [255, 140, 80]).count();
            assert!(drawn > w * h / 20, "card looks empty");
        }
        let square = render(std::slice::from_ref(&file), &look(false), 1).unwrap();
        assert_eq!(square.bgra[3], 255, "a theme without rounding keeps square corners");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_long_name_keeps_its_extension_in_view() {
        let long = format!("{}.tar.gz", "very long name ".repeat(20));
        let fitted = linux::fit(&long, 13.0, 600);
        assert!(fitted.contains('…') && fitted.ends_with(".tar.gz"), "{fitted}");
        assert!(fitted.chars().count() < long.chars().count());
    }
}
