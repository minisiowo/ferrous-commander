//! Floating windows: dialogs, preview, search, settings, notifications, drag label, screenshot.

use crate::settings::{TOGGLES, ToggleSection};
use std::sync::atomic::Ordering;

use egui::{Align2, Frame, Key, Margin, Rect, RichText, Sense, Stroke, pos2, vec2};

use crate::app::{Act, App, Dialog, DragPaths, DropTarget, Notice, ToastKind, is_computer};
use crate::chrome::{self, Icon, Panel};
use crate::fsx;
use crate::keymap::Command;
use crate::release_notes;
use crate::theme::{Palette, hex};

fn settings_section(ui: &mut egui::Ui, title: &str, accent: egui::Color32) {
    ui.add_space(10.0);
    ui.separator();
    ui.add_space(6.0);
    ui.label(RichText::new(title).strong().color(accent));
    ui.add_space(4.0);
}

const TRASH_NAME: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// Labels in the first column of the "Appearance & layout" grid; keep in step with it.
const SETTINGS_GRID_LABELS: &[&str] = &[
    "Theme", "Accent color", "Panels", "Font size", "Corners", "Outlines", "Window",
];

struct MergeRowDrag(usize);

/// The position column fits the widest number, so names line up in long lists.
struct MergeRowNumber {
    position: usize,
    width: f32,
    color: egui::Color32,
}

fn paint_merge_row(ui: &egui::Ui, painter: &egui::Painter, rect: Rect, number: MergeRowNumber, path: &std::path::Path, color: egui::Color32, cap: &egui::Galley) {
    let name_left = rect.left() + 24.0 + number.width + 6.0;
    let name = egui::WidgetText::from(fsx::display_name(path)).into_galley(
        ui, Some(egui::TextWrapMode::Truncate), (rect.right() - 8.0 - name_left).max(0.0), egui::TextStyle::Body,
    );
    let position = egui::WidgetText::from(format!("{}.", number.position)).into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body);
    let scale = painter.pixels_per_point();
    let text_top = ((rect.center().y - cap.size().y / 2.0) * scale).round() / scale;
    // Use the cap height as a fixed reference so descenders and accents never move the grip or baseline.
    let grip_center = text_top + cap.mesh_bounds.center().y;
    let dot_spacing = cap.mesh_bounds.height() / 3.0;
    for dx in [-2.0, 2.0] {
        for dy in [-dot_spacing, 0.0, dot_spacing] {
            painter.circle_filled(pos2(rect.left() + 12.0 + dx, grip_center + dy), 1.1, color);
        }
    }
    painter.galley(pos2(name_left - 6.0 - position.size().x, text_top), position, number.color);
    painter.galley(pos2(name_left, text_top), name, color);
}

fn merge_order(ui: &mut egui::Ui, sources: &mut Vec<std::path::PathBuf>, pal: Palette) {
    use egui::{CursorIcon, DragAndDrop, LayerId, Order, PointerButton, StrokeKind, TextStyle};

    ui.label("Drag files to set the merge order");
    let drop = egui::ScrollArea::vertical()
        .id_salt("pdf_merge_order")
        .max_height(180.0)
        .scroll_source(egui::scroll_area::ScrollSource {
            drag: egui::scroll_area::DragScroll::Never,
            ..Default::default()
        })
        .show(ui, |ui| {
            let mut rows = Vec::with_capacity(sources.len());
            let width = ui.available_width();
            let row_height = ui.text_style_height(&TextStyle::Body) + 12.0;
            let cap = egui::WidgetText::from("H").into_galley(ui, None, f32::INFINITY, TextStyle::Body);
            let number_width = egui::WidgetText::from(format!("{}.", sources.len()))
                .into_galley(ui, None, f32::INFINITY, TextStyle::Body).size().x;
            let number = |index: usize| MergeRowNumber { position: index + 1, width: number_width, color: pal.text_weak };
            let mut dragged_row = DragAndDrop::payload::<MergeRowDrag>(ui.ctx()).map(|drag| drag.0);
            for (index, path) in sources.iter().enumerate() {
                let (rect, response) = ui.allocate_exact_size(vec2(width, row_height), Sense::click_and_drag());
                rows.push(rect);
                if response.drag_started_by(PointerButton::Primary) {
                    DragAndDrop::set_payload(ui.ctx(), MergeRowDrag(index));
                    dragged_row = Some(index);
                }
                let dragging = dragged_row == Some(index);
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let painter = ui.painter();
                if dragging {
                    painter.rect(rect, pal.corner_small(), pal.accent.gamma_multiply(0.16),
                        Stroke::new(1.0, pal.accent.gamma_multiply(0.55)), StrokeKind::Inside);
                } else if response.hovered() {
                    painter.rect_filled(rect, pal.corner_small(), pal.hover);
                }
                if dragged_row.is_none() {
                    response.on_hover_cursor(CursorIcon::Grab).on_hover_text(path.display().to_string());
                }
                paint_merge_row(ui, painter, rect, number(index), path, if dragging { pal.text_weak } else { pal.text }, &cap);
            }

            let from = dragged_row?;
            let pointer = ui.ctx().pointer_interact_pos()?;
            let (released, dt) = ui.input(|input| (input.pointer.button_released(PointerButton::Primary), input.stable_dt));
            if !released {
                let screen = ui.ctx().content_rect().shrink(6.0);
                let size = vec2(width, row_height + 4.0).min(screen.size());
                let gap = row_height / 2.0 + 8.0;
                let y = if pointer.y + gap + size.y <= screen.bottom() {
                    pointer.y + gap
                } else {
                    pointer.y - gap - size.y
                };
                let top_left = pos2(pointer.x + 14.0, y).clamp(screen.min, screen.max - size);
                let card = Rect::from_min_size(top_left, size);
                let layer = LayerId::new(Order::Tooltip, ui.scope_id().with("pdf_merge_drag_preview"));
                let painter = ui.ctx().layer_painter(layer);
                let corner = egui::CornerRadius::same(6);
                painter.rect_filled(card.translate(vec2(0.0, 3.0)), corner, egui::Color32::from_black_alpha(100));
                painter.rect(card, corner, pal.raised, Stroke::new(1.5, pal.accent), StrokeKind::Inside);
                paint_merge_row(ui, &painter, card, number(from), &sources[from], pal.text, &cap);
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
            let bounds = rows.first()?.union(*rows.last()?);
            let visible = bounds.intersect(ui.clip_rect());
            if !visible.contains(pointer) {
                return None;
            }
            let slot = rows.partition_point(|row| row.center().y < pointer.y);
            let changes_order = slot != from && slot != from + 1;
            if changes_order {
                let y = rows.get(slot).map_or(bounds.bottom(), |row| row.top() - 1.0)
                    .clamp(visible.top(), visible.bottom());
                let x = visible.x_range().shrink(4.0);
                ui.painter().hline(x, y, Stroke::new(3.0, pal.accent));
                ui.painter().circle_filled(pos2(x.min, y), 3.0, pal.accent);
                ui.painter().circle_filled(pos2(x.max, y), 3.0, pal.accent);
            }
            if released {
                return changes_order.then_some((from, slot));
            }

            // Holding a row near the edge scrolls to files beyond the viewport.
            let edge = 18.0;
            let dy = if pointer.y < visible.top() + edge && bounds.top() < visible.top() {
                1.0
            } else if pointer.y > visible.bottom() - edge && bounds.bottom() > visible.bottom() {
                -1.0
            } else {
                0.0
            };
            if dy != 0.0 {
                ui.scroll_with_delta_animation(vec2(0.0, dy * dt.min(0.05) * 360.0), egui::style::ScrollAnimation::none());
                ui.ctx().request_repaint();
            }
            None
        }).inner;
    if let Some((from, slot)) = drop {
        let file = sources.remove(from);
        sources.insert(if slot > from { slot - 1 } else { slot }, file);
        DragAndDrop::clear_payload(ui.ctx());
    }
}

#[cfg(test)]
#[test]
fn merge_order_moves_rows_only_when_dropped_in_the_list() {
    use egui::{Event, Modifiers, PointerButton, RawInput};
    use std::path::PathBuf;

    let ctx = egui::Context::default();
    let pal = Palette::get(crate::theme::ThemeName::Dark, hex("#379bff"));
    let mut sources = ["a.pdf", "b.pdf", "c.pdf", "d.pdf"].map(PathBuf::from).to_vec();
    let cap_center = std::cell::Cell::new(0.0);
    let frame = |sources: &mut Vec<PathBuf>, events| {
        let mut output = ctx.run_ui(RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 300.0))),
            events,
            ..Default::default()
        }, |ui| {
            let cap = egui::WidgetText::from("H").into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body);
            cap_center.set(cap.mesh_bounds.center().y);
            merge_order(ui, sources, pal);
        });
        output.textures_delta.clear();
        output
    };
    let output = frame(&mut sources, vec![]);
    use egui::epaint::Shape;
    let row = |name: &str| output.shapes.iter().find_map(|shape| match &shape.shape {
        Shape::Text(text) if text.galley.job.text == name => Some(text.pos + vec2(text.galley.size().x / 2.0, cap_center.get())),
        _ => None,
    }).unwrap();
    let pointer = |pos, pressed| Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE };
    let drag = |sources: &mut Vec<PathBuf>, start, end| {
        frame(sources, vec![Event::PointerMoved(start)]);
        frame(sources, vec![pointer(start, true)]);
        let held = frame(sources, vec![Event::PointerMoved(end)]);
        frame(sources, vec![pointer(end, false)]);
        held
    };
    let expect = |sources: &[PathBuf], names: [&str; 4]| assert_eq!(sources, names.map(PathBuf::from));
    let first = row("a.pdf");
    let last = row("d.pdf");
    for (number, name) in [("1.", first), ("4.", last)] {
        let position = row(number);
        assert!(position.x < name.x && (position.y - name.y).abs() < 0.01, "{number} must sit left of its file name");
    }
    let grip_dots: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
        Shape::Circle(dot) if dot.center.x < first.x && (dot.center.y - first.y).abs() <= 5.0 => Some(dot.center.y),
        _ => None,
    }).collect();
    assert_eq!(grip_dots.len(), 6);
    assert!((grip_dots.iter().sum::<f32>() / 6.0 - first.y).abs() < 0.01);
    let held = drag(&mut sources, first, last + vec2(0.0, 5.0));
    assert_eq!(held.shapes.iter().filter(|shape| matches!(&shape.shape,
        Shape::Text(text) if text.galley.job.text == "a.pdf")).count(), 2);
    assert!(held.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::LineSegment { stroke, .. } if stroke.color == pal.accent && stroke.width == 3.0)));
    expect(&sources, ["b.pdf", "c.pdf", "d.pdf", "a.pdf"]);
    drag(&mut sources, last, first - vec2(0.0, 5.0));
    expect(&sources, ["a.pdf", "b.pdf", "c.pdf", "d.pdf"]);
    drag(&mut sources, row("b.pdf"), pos2(30.0, 275.0));
    expect(&sources, ["a.pdf", "b.pdf", "c.pdf", "d.pdf"]);
}

impl App {
    pub fn dialogs(&mut self, ctx: &egui::Context) {
        #[cfg(not(windows))]
        self.app_chooser_ui(ctx);
        self.localsend_chooser_ui(ctx);
        #[cfg(target_os = "linux")]
        if let Some(mut properties) = self.properties.take() {
            let (keep, changed) = properties.show(ctx, self.pal);
            if changed { self.acts.push(Act::Refresh); }
            if keep { self.properties = Some(properties); }
        }
        let Some(mut d) = self.dialog.take() else { return };
        let mut keep = true;
        let (title, hint, label) = match &d {
            Dialog::AddLocation { .. } => ("Add location", "Folder path or network share", "Add"),
            Dialog::NewFolder { .. } => ("Create new folder", "Enter folder name", "Create"),
            Dialog::NewFile { .. } => ("New file", "File name", "Create"),
            Dialog::RenameFavorite { .. } => ("Rename shortcut", "Folder name", "Rename"),
            Dialog::RenameGroup { .. } => ("Rename group", "Group name", "Rename"),
            Dialog::NewGroup { .. } => ("New group", "New Group name", "Create"),
            Dialog::NewLayout { .. } => ("Save current layout", "Layout name", "Save"),
            Dialog::RenameLayout { .. } => ("Rename layout", "Layout name", "Rename"),
            Dialog::Password { .. } => ("Password needed", "Password", "Extract"),
            Dialog::Compress { .. } => ("Create archive", "Archive name", "Compress"),
            Dialog::EditMedia { edit, .. } => (edit.title(), "Output file name", "Save copy"),
        };
        let pal = self.pal;
        let creates = matches!(d, Dialog::NewFolder { .. } | Dialog::NewFile { .. });
        let media_ext = match &d {
            Dialog::EditMedia { sources, .. } => sources[0].extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default(),
            _ => String::new(),
        };
        let icon = match &d {
            Dialog::NewFile { .. } => Icon::Entry(fsx::Kind::Other, ""),
            Dialog::Password { .. } => Icon::Glyph("🔒", None),
            Dialog::Compress { .. } => Icon::Entry(fsx::Kind::Archive, ""),
            Dialog::EditMedia { .. } => Icon::Entry(fsx::Kind::from_ext(&media_ext), &media_ext),
            _ => Icon::Folder(fsx::Kind::Folder.color()),
        };
        let closed = Panel::new(title, pal, icon)
            .fixed_width(360.0)
            .window(|w| w.anchor(Align2::CENTER_CENTER, vec2(0.0, -60.0)))
            .show(ctx, |ui| {
                let (resp, name, valid) = chrome::body(ui, |ui| {
                if let Dialog::Password { archive, wrong, .. } = &d {
                    ui.label(RichText::new(fsx::display_name(archive)).color(pal.text).strong());
                    if *wrong { ui.label(RichText::new("Wrong password. Try again.").color(hex("#ef7063"))); }
                }
                if let Dialog::EditMedia { edit, sources, .. } = &d
                    && !matches!(edit, crate::media_edit::Edit::MergePdf) {
                    ui.label(RichText::new(fsx::display_name(&sources[0])).color(pal.text).strong())
                        .on_hover_text(sources[0].display().to_string());
                }
                let secret = matches!(d, Dialog::Password { .. });
                let is_location = matches!(d, Dialog::AddLocation { .. });
                let (name, focus) = match &mut d {
                    Dialog::AddLocation { name, focus, .. }
                    | Dialog::RenameFavorite { name, focus, .. }
                    | Dialog::NewFolder { name, focus, .. }
                    | Dialog::NewFile { name, focus, .. }
                    | Dialog::RenameGroup { name, focus, .. }
                    | Dialog::NewGroup { name, focus }
                    | Dialog::NewLayout { name, focus }
                    | Dialog::RenameLayout { name, focus, .. }
                    | Dialog::Compress { name, focus, .. }
                    | Dialog::EditMedia { name, focus, .. }
                    | Dialog::Password { name, focus, .. } => (name, focus),
                };
                let resp = if is_location {
                    let (id, font) = (ui.make_persistent_id("location_path"), egui::TextStyle::Body.resolve(ui.style()));
                    self.path_field(ui, id, name, font, |edit| edit.hint_text(hint).desired_width(f32::INFINITY)).0.response.response
                } else {
                    ui.add(egui::TextEdit::singleline(name).hint_text(hint).password(secret).desired_width(f32::INFINITY))
                };
                if *focus {
                    resp.request_focus();
                    *focus = false;
                }
                let name = name.clone();
                if let Dialog::AddLocation { group, .. } = &mut d {
                    egui::ComboBox::from_label("Group").selected_text(self.st.favorites.get(*group).map(|g| g.name.as_str()).unwrap_or("Choose group")).show_ui(ui, |ui| {
                        for (i, g) in self.st.favorites.iter().enumerate() { ui.selectable_value(group, i, &g.name); }
                    });
                    ui.label(RichText::new(if cfg!(windows) { r"Use a full path, e.g. C:\Work or \\server\share." } else { "Use a full path, e.g. /home/user/Work or /mnt/share." }).color(pal.text_weak).size(11.0));
                    ui.label(RichText::new("Saved as a shortcut; offline locations can be added too.").color(pal.text_weak).size(11.0));
                }
                if let Dialog::Compress { sources, kind, .. } = &mut d {
                    egui::ComboBox::from_label("Format").selected_text(kind.suffix()).show_ui(ui, |ui| {
                        for option in crate::compress::Kind::ALL { ui.selectable_value(kind, option, option.suffix()); }
                    });
                    ui.label(RichText::new(format!("{} item(s), saved in this folder. Existing files are never replaced.", sources.len())).color(pal.text_weak).size(11.0));
                }
                let mut pages_ok = true;
                if let Dialog::EditMedia { edit, sources, pages, keep, .. } = &mut d {
                    use crate::media_edit::Edit;
                    if edit.takes_pages() {
                        ui.label("Pages (leave blank for all)");
                        ui.add(egui::TextEdit::singleline(pages).hint_text("1, 3-5").desired_width(f32::INFINITY));
                        if let Err(e) = crate::media_edit::page_ranges(pages) {
                            pages_ok = false;
                            ui.label(RichText::new(e).color(hex("#ef7063")));
                        }
                    }
                    if matches!(edit, Edit::MergePdf) {
                        merge_order(ui, sources, pal);
                    }
                    ui.label(RichText::new("Saves a new file beside the original.").color(pal.text_weak).size(11.0));
                    if matches!(edit, Edit::MergePdf | Edit::ExtractPdf) {
                        ui.checkbox(keep, "Keep bookmarks and form fields").on_hover_text(
                            "Bookmarks leading to pages that are left out are dropped. When merged forms use the same field names, the later ones get a number, so they keep their own values.");
                    }
                }
                if matches!(d, Dialog::NewLayout { .. }) {
                    let panels = self.panes.len();
                    let t = format!("Keeps {} with their tabs and layout. Open it again from the sidebar or Alt+P.", if panels == 1 { "1 panel".to_string() } else { format!("all {panels} panels") });
                    ui.label(RichText::new(t).color(pal.text_weak).size(11.0));
                }
                if matches!(d, Dialog::RenameFavorite { .. }) {
                    ui.label(RichText::new("Changes the name in the sidebar only; the folder is not renamed. Leave empty to use the folder's name.").color(pal.text_weak).size(11.0));
                }
                let valid = matches!(d, Dialog::RenameFavorite { .. }) || (secret && !name.is_empty()) || !name.trim().is_empty() && (!matches!(d, Dialog::AddLocation { .. }) || std::path::Path::new(name.trim()).is_absolute());
                let mut name_problem = None;
                let valid = valid && match &d {
                    Dialog::Compress { kind, .. } => fsx::valid_name(&crate::compress::file_name(&name, *kind)),
                    Dialog::EditMedia { edit, folder, sources, .. } => {
                        let file = crate::media_edit::output_name(&name, edit.output_suffix(&sources[0]));
                        if !fsx::valid_name(&file) {
                            name_problem = Some("This name can't be used here.");
                        } else if std::fs::symlink_metadata(folder.join(&file)).is_ok() {
                            name_problem = Some("A file with this name already exists.");
                        }
                        name_problem.is_none() && pages_ok
                    }
                    _ => true,
                };
                if !name.trim().is_empty() && !valid {
                    match &d {
                        // A page problem is already shown under the pages field.
                        Dialog::EditMedia { .. } => if let Some(message) = name_problem {
                            ui.label(RichText::new(message).color(hex("#ef7063")));
                        },
                        Dialog::Compress { .. } => { ui.label("This name can't be used here."); }
                        _ => { ui.label("Enter a full folder path or network share."); }
                    }
                }
                if let Dialog::NewFolder { pane, .. } = &d {
                    let n = self.panes[*pane].selected.len();
                    if n > 0 {
                        let t = format!("Shift + Enter: create and move {n} selected item(s) into it");
                        ui.label(RichText::new(t).color(pal.text_weak).size(11.0));
                    }
                }
                (resp, name, valid)
                });

                let (enter, ctrl, shift, esc) = ui.input(|inp| {
                    (inp.key_pressed(Key::Enter), inp.modifiers.command, inp.modifiers.shift, inp.key_pressed(Key::Escape))
                });
                let mut go: Option<bool> = None;
                chrome::footer(ui, pal, |ui| {
                    if ui.add_enabled(valid, egui::Button::new(label)).on_hover_text("Enter").clicked() {
                        go = Some(false);
                    }
                    if creates && ui.button("...and open").on_hover_text("Ctrl + Enter").clicked() {
                        go = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
                if valid && enter && resp.lost_focus() {
                    go = Some(ctrl);
                }
                if esc {
                    keep = false;
                }
                let Some(open_after) = go else { return };
                keep = false;
                match &d {
                    Dialog::AddLocation { group, .. } => {
                        self.acts.push(Act::AddFavorite(*group, std::path::PathBuf::from(name.trim())));
                    }
                    Dialog::NewFolder { pane, .. } => {
                        let pane = *pane;
                        let sel = if shift && enter { self.selection(pane) } else { Vec::new() };
                        self.create_item(pane, &name, true, open_after && sel.is_empty());
                        if !sel.is_empty() {
                            let dest = self.panes[pane].path().join(&name);
                            if dest.is_dir() {
                                self.start_job(crate::ops::OpKind::Move, sel, Some(dest), ui.ctx());
                            }
                        }
                    }
                    Dialog::NewFile { pane, .. } => self.create_item(*pane, &name, false, open_after),
                    Dialog::RenameFavorite { group, path, .. } => {
                        if let Some(g) = self.st.favorites.get_mut(*group).filter(|g| g.paths.contains(path)) {
                            g.set_label(path, &name);
                        }
                        self.mark_dirty();
                    }
                    Dialog::RenameGroup { group, .. } => {
                        if let Some(g) = self.st.favorites.get_mut(*group)
                            && !name.trim().is_empty() {
                                g.name = name.trim().to_string();
                            }
                        self.mark_dirty();
                    }
                    Dialog::NewGroup { .. } => {
                        if !name.trim().is_empty() {
                            self.group_add_new(name.trim().to_string());
                        }
                    }
                    Dialog::NewLayout { .. } => self.acts.push(Act::SaveLayout(name.clone())),
                    Dialog::RenameLayout { layout, .. } => self.acts.push(Act::RenameLayout(*layout, name.clone())),
                    Dialog::Compress { pane, sources, kind, .. } => {
                        self.compress(*pane, sources.clone(), crate::compress::file_name(&name, *kind), *kind, ui.ctx());
                    }
                    Dialog::EditMedia { edit, folder, sources, pages, keep, .. } => {
                        let name = crate::media_edit::output_name(&name, edit.output_suffix(&sources[0]));
                        self.jobs.push(crate::ops::start_media_edit(*edit, sources.clone(), folder.clone(), name, pages.clone(), *keep, ui.ctx().clone()));
                    }
                    Dialog::Password { archive, dest, .. } => {
                        self.extract_with_password(archive.clone(), dest.clone(), name.clone(), ui.ctx());
                    }
                }
            });
        if keep && !closed {
            self.dialog = Some(d);
        }
    }

    /// Shows one notice at a time. Escape always takes the choice that changes nothing,
    /// and Enter does nothing, so a stray key press can never confirm a deletion.
    pub fn notices_ui(&mut self, ctx: &egui::Context) {
        let Some(notice) = self.notices.first() else { return };
        let pal = self.pal;
        let title = match notice {
            Notice::ConfirmDestroy { .. } => "Delete permanently?".to_string(),
            Notice::ConfirmTrash { .. } => format!("Move to the {}?", TRASH_NAME),
            Notice::ConfirmClose => "File operations are still running".to_string(),
            Notice::ConfirmRun { .. } => "Run this program?".to_string(),
            Notice::Problems { title, .. } => title.clone(),
            Notice::ReleaseNotes { .. } => "What's new".to_string(),
        };
        let mut dismiss = false;
        let mut escape = false;
        let mut confirm = false;
        let icon = match notice {
            Notice::ConfirmDestroy { .. } | Notice::ConfirmRun { .. } => Icon::Glyph("⚠", Some(hex("#ef7063"))),
            Notice::ConfirmClose | Notice::Problems { .. } | Notice::ConfirmTrash { .. } => Icon::Glyph("⚠", None),
            Notice::ReleaseNotes { .. } => Icon::Glyph("★", Some(pal.accent)),
        };
        dismiss |= Panel::new(&title, pal, icon)
            .fixed_width(440.0)
            .window(|w| w.id(egui::Id::unique("notice")).anchor(Align2::CENTER_CENTER, vec2(0.0, -60.0)).order(egui::Order::Foreground))
            .show(ctx, |ui| {
                escape = ui.input(|inp| inp.key_pressed(Key::Escape));
                let list = |ui: &mut egui::Ui, lines: &[String]| {
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for line in lines { ui.add(egui::Label::new(RichText::new(line).color(pal.text)).selectable(true)); }
                    });
                };
                match notice {
                    Notice::ConfirmDestroy { items } => {
                        chrome::body(ui, |ui| {
                        let mut reasons: Vec<&str> = items.iter().map(|(_, reason)| reason.as_str()).filter(|reason| !reason.is_empty()).collect();
                        reasons.dedup();
                        let intro = if reasons.is_empty() {
                            format!("{} item(s) will be deleted without going to the {TRASH_NAME}.", items.len())
                        } else {
                            format!("{} item(s) cannot go to the {TRASH_NAME}: {}.", items.len(), reasons.join("; "))
                        };
                        ui.label(RichText::new(intro).color(pal.text));
                        ui.label(RichText::new("Nothing has been deleted yet. If you continue, these items cannot be recovered.").color(hex("#ef7063")).strong());
                        ui.add_space(6.0);
                        let names: Vec<String> = items.iter().map(|(path, _)| fsx::display_name(path)).collect();
                        list(ui, &names);
                        });
                        chrome::footer(ui, pal, |ui| {
                            dismiss |= ui.button("Keep the files").clicked();
                            confirm = ui.button(RichText::new("Delete permanently").color(hex("#ef7063"))).clicked();
                        });
                    }
                    Notice::ConfirmTrash { items } => {
                        chrome::body(ui, |ui| {
                            ui.label(RichText::new(format!("{} item(s) will be moved to the {TRASH_NAME}, where they can be restored.", items.len())).color(pal.text));
                            ui.add_space(6.0);
                            let names: Vec<String> = items.iter().map(|path| fsx::display_name(path)).collect();
                            list(ui, &names);
                        });
                        chrome::footer(ui, pal, |ui| {
                            dismiss |= ui.button("Keep the files").clicked();
                            confirm = ui.button(RichText::new(format!("Move to the {TRASH_NAME}")).color(hex("#ef7063"))).clicked();
                        });
                    }
                    Notice::ConfirmClose => {
                        chrome::body(ui, |ui| ui.label(RichText::new("Closing now would leave them unfinished. Cancelling stops safely: unfinished copies are discarded and source files stay in place.").color(pal.text)));
                        chrome::footer(ui, pal, |ui| {
                            dismiss |= ui.button("Keep working").clicked();
                            confirm = ui.button("Cancel operations and close").clicked();
                        });
                    }
                    Notice::ConfirmRun { path, place, link } => {
                        chrome::body(ui, |ui| {
                        // The whole name, unshortened: the ending is what matters here.
                        ui.add(egui::Label::new(RichText::new(fsx::display_name(path)).color(pal.text).strong()).selectable(true));
                        if let Some(target) = link {
                            ui.add(egui::Label::new(RichText::new(format!("Link to {target}")).color(pal.text)).selectable(true));
                        }
                        ui.label(RichText::new(format!("This file is on {place} and can do anything you can do on this computer. Run it only if you trust where it came from.")).color(pal.text));
                        });
                        chrome::footer(ui, pal, |ui| {
                            dismiss |= ui.button("Keep closed").clicked();
                            confirm = ui.button(RichText::new("Run").color(hex("#ef7063"))).clicked();
                        });
                    }
                    Notice::Problems { lines, .. } => {
                        chrome::body(ui, |ui| list(ui, lines));
                        chrome::footer(ui, pal, |ui| dismiss |= ui.button("Close").clicked());
                    }
                    Notice::ReleaseNotes { .. } => {
                        chrome::body(ui, |ui| {
                            ui.label(RichText::new(format!("Ferrous Commander {} · {}", release_notes::VERSION, release_notes::CHANNEL)).strong().color(pal.text));
                            ui.add_space(6.0);
                            egui::ScrollArea::vertical().id_salt("release_notes").max_height(220.0).show(ui, |ui| {
                                for line in release_notes::NOTES.lines() {
                                    let change = line.strip_prefix("- ").unwrap_or(line);
                                    ui.label(RichText::new(format!("• {change}")).color(pal.text));
                                }
                            });
                        });
                        chrome::footer(ui, pal, |ui| {
                            dismiss |= ui.button("Got it").clicked();
                            ui.hyperlink_to("View release on GitHub", release_notes::URL);
                        });
                    }
                }
            });
        dismiss |= escape;
        if !confirm && !dismiss { return; }
        let notice = self.notices.remove(0);
        if let Notice::ReleaseNotes { marker } = &notice
            && let Err(error) = release_notes::mark_seen(marker)
        {
            self.toast(ToastKind::Error, format!("Could not save release notes dismissal: {error}"));
        }
        if !confirm { return; }
        match notice {
            Notice::ConfirmDestroy { items } => {
                self.start_job(crate::ops::OpKind::Destroy, items.into_iter().map(|(path, _)| path).collect(), None, ctx);
            }
            Notice::ConfirmTrash { items } => self.start_job(crate::ops::OpKind::Trash, items, None, ctx),
            Notice::ConfirmClose => {
                for job in &self.jobs { job.cancel.store(true, Ordering::Relaxed); }
                self.closing = true;
            }
            Notice::ConfirmRun { path, .. } => self.launch(&path),
            Notice::Problems { .. } | Notice::ReleaseNotes { .. } => {}
        }
    }

    #[cfg(not(windows))]
    fn app_chooser_ui(&mut self, ctx: &egui::Context) {
        let Some(mut chooser) = self.app_chooser.take() else { return };
        chooser.poll();
        let mut selected = None;
        let mut cancel = false;
        let pal = self.pal;
        let file = fsx::display_name(&chooser.path);
        let ext = chooser.path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let closed = Panel::new("Open with", pal, Icon::Entry(fsx::Kind::from_ext(&ext), &ext))
            .info(&file)
            .fixed_width(420.0)
            .window(|w| w.id(egui::Id::unique("linux_app_chooser")).anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0)))
            .show(ctx, |ui| {
                chrome::body(ui, |ui| {
                let response = ui.add(egui::TextEdit::singleline(&mut chooser.query).hint_text("Find an installed application").desired_width(f32::INFINITY));
                if chooser.focus { response.request_focus(); chooser.focus = false; }
                ui.separator();
                if chooser.loading { ui.spinner(); }
                let query = chooser.query.to_lowercase();
                egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(280.0).show(ui, |ui| {
                    let mut count = 0;
                    for app in &chooser.apps {
                        if !app.name.to_lowercase().contains(&query) { continue; }
                        count += 1;
                        ui.push_id(&app.exec, |ui| {
                            if ui.selectable_label(false, &app.name).clicked() { selected = Some(app.clone()); }
                        });
                    }
                    if !chooser.loading && count == 0 { ui.label("No applications found."); }
                });
                ui.separator();
                ui.label(RichText::new("Applies to this file; your default application stays the same.").small());
                });
                chrome::footer(ui, pal, |ui| cancel = ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)));
            });
        if let Some(app) = selected {
            self.acts.push(Act::OpenWith(chooser.path, Some(app)));
        } else if !closed && !cancel {
            if chooser.loading { ctx.request_repaint_after(std::time::Duration::from_millis(100)); }
            self.app_chooser = Some(chooser);
        }
    }

    fn localsend_chooser_ui(&mut self, ctx: &egui::Context) {
        let Some(mut chooser) = self.localsend_chooser.take() else { return };
        chooser.poll(ctx, &self.wake);
        let pal = self.pal;
        let summary = chooser.item_summary();
        let ext = (chooser.paths.len() == 1)
            .then(|| chooser.paths[0].extension().map(|e| e.to_string_lossy().into_owned()))
            .flatten()
            .unwrap_or_default();
        let icon = if chooser.paths.len() == 1 {
            if chooser.paths[0].is_dir() {
                Icon::Folder(fsx::Kind::Folder.color())
            } else {
                Icon::Entry(fsx::Kind::from_ext(&ext), &ext)
            }
        } else {
            Icon::Glyph("⬆", Some(pal.accent))
        };
        let keys_enabled = !self.localsend_modal_blocked();
        let mut send_to: Option<crate::localsend::Device> = None;
        let mut refresh = false;
        let mut cancel = false;
        let closed = Panel::new("Send with LocalSend", pal, icon)
            .info(&summary)
            .fixed_width(440.0)
            .window(|w| w.id(egui::Id::unique("localsend_device_chooser")).anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0)))
            .show(ctx, |ui| {
                let (down, up, enter, esc) = if keys_enabled {
                    ui.input(|i| {
                        (
                            i.key_pressed(Key::ArrowDown),
                            i.key_pressed(Key::ArrowUp),
                            i.key_pressed(Key::Enter),
                            i.key_pressed(Key::Escape),
                        )
                    })
                } else {
                    (false, false, false, false)
                };
                if down { chooser.move_selection(1); }
                if up { chooser.move_selection(-1); }
                if esc { cancel = true; }
                let scanning = chooser.is_scanning();
                chrome::body(ui, |ui| {
                    let intro = if chooser.paths.len() == 1 {
                        format!("Sending {}", fsx::display_name(&chooser.paths[0]))
                    } else {
                        format!("Sending {} items", chooser.paths.len())
                    };
                    let intro_resp = ui.label(RichText::new(intro).color(pal.text).strong());
                    if chooser.paths.len() > 1 {
                        let names = chooser
                            .paths
                            .iter()
                            .map(|p| fsx::display_name(p))
                            .collect::<Vec<_>>()
                            .join("\n");
                        intro_resp.on_hover_text(names);
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Nearby devices").color(pal.text_weak).small());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if scanning {
                                ui.label(RichText::new("Searching…").color(pal.text_weak).small());
                                ui.add(egui::Spinner::new().size(12.0));
                            } else if !chooser.devices.is_empty() {
                                let found = if chooser.devices.len() == 1 {
                                    "1 found".into()
                                } else {
                                    format!("{} found", chooser.devices.len())
                                };
                                ui.label(RichText::new(found).color(pal.text_weak).small());
                            }
                        });
                    });
                    if let Some(err) = &chooser.error {
                        ui.add_space(4.0);
                        ui.label(RichText::new(err).color(hex("#ef7063")).small());
                    }
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("localsend_devices")
                        .auto_shrink([false, true])
                        .min_scrolled_height(120.0)
                        .max_height(260.0)
                        .show(ui, |ui| {
                            if chooser.devices.is_empty() {
                                ui.add_space(28.0);
                                ui.vertical_centered(|ui| {
                                    if scanning {
                                        ui.label(RichText::new("Searching for nearby LocalSend devices…").color(pal.text_weak));
                                    } else {
                                        ui.label(RichText::new("No nearby LocalSend devices found.").color(pal.text));
                                        ui.add_space(4.0);
                                        ui.label(
                                            RichText::new("Make sure LocalSend is open on the other device, then click Refresh.")
                                                .color(pal.text_weak)
                                                .small(),
                                        );
                                    }
                                });
                                ui.add_space(28.0);
                            } else {
                                let scroll_to_selected = chooser.scroll_to_selected;
                                let mut scrolled = false;
                                for device in &chooser.devices {
                                    let is_selected = chooser.selected.as_deref() == Some(device.fingerprint.as_str());
                                    let desired = vec2(ui.available_width(), 44.0);
                                    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
                                    if is_selected && scroll_to_selected {
                                        ui.scroll_to_rect_animation(rect, None, egui::style::ScrollAnimation::none());
                                        scrolled = true;
                                    }
                                    if resp.clicked() {
                                        chooser.selected = Some(device.fingerprint.clone());
                                    }
                                    if resp.double_clicked() && !cancel {
                                        chooser.selected = Some(device.fingerprint.clone());
                                        send_to = Some(device.clone());
                                    }
                                    let fill = if is_selected {
                                        pal.accent.linear_multiply(0.18)
                                    } else if resp.hovered() {
                                        pal.hover
                                    } else {
                                        egui::Color32::TRANSPARENT
                                    };
                                    let stroke = if is_selected {
                                        Stroke::new(1.0, pal.accent)
                                    } else {
                                        Stroke::NONE
                                    };
                                    ui.painter().rect(rect, pal.corner(), fill, stroke, egui::StrokeKind::Inside);
                                    let text_left = rect.min.x + 10.0;
                                    let alias_text = crate::app::device_display_name(device);
                                    let kind_label = crate::app::device_kind_label(&device.kind);
                                    let detail_text = crate::app::device_detail_line(device);
                                    let alias_font = egui::FontId::proportional(13.0);
                                    let meta_font = egui::FontId::proportional(11.0);
                                    let total_room = (rect.width() - 20.0).max(40.0);
                                    let kind_width = if let Some(kind) = kind_label {
                                        let galley = ui.painter().layout_no_wrap(kind, meta_font.clone(), pal.text_weak);
                                        let width = galley.size().x;
                                        let y = rect.min.y + 15.0 - galley.size().y * 0.5;
                                        ui.painter().galley(pos2(rect.max.x - 10.0 - width, y), galley, pal.text_weak);
                                        width + 10.0
                                    } else {
                                        0.0
                                    };
                                    let alias_room = (total_room - kind_width).max(40.0);
                                    let alias_shown = crate::ui::fit_text(ui.painter(), alias_text, &alias_font, alias_room);
                                    ui.painter().text(
                                        pos2(text_left, rect.min.y + 15.0),
                                        Align2::LEFT_CENTER,
                                        alias_shown,
                                        alias_font,
                                        pal.text,
                                    );
                                    if !detail_text.is_empty() {
                                        let detail_shown = crate::ui::fit_text(ui.painter(), &detail_text, &meta_font, total_room);
                                        ui.painter().text(
                                            pos2(text_left, rect.min.y + 31.0),
                                            Align2::LEFT_CENTER,
                                            detail_shown,
                                            meta_font,
                                            pal.text_weak,
                                        );
                                    }
                                    ui.add_space(2.0);
                                }
                                if scrolled {
                                    chooser.scroll_to_selected = false;
                                }
                            }
                        });
                });
                let can_send = chooser.selected_device().is_some();
                let mut cancel_focused = false;
                let mut refresh_focused = false;
                chrome::footer(ui, pal, |ui| {
                    let send_resp = ui.add_enabled(can_send, egui::Button::new("Send")).on_hover_text("Enter");
                    if send_resp.clicked() {
                        send_to = chooser.selected_device().cloned();
                    }
                    let cancel_resp = ui.button("Cancel").on_hover_text("Esc");
                    cancel_focused = cancel_resp.has_focus();
                    if cancel_resp.clicked() {
                        cancel = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let refresh_resp = ui
                            .add_enabled(!scanning, egui::Button::new("⟳ Refresh"))
                            .on_hover_text("Scan for nearby LocalSend devices");
                        refresh_focused = refresh_resp.has_focus();
                        if refresh_resp.clicked() {
                            refresh = true;
                        }
                        #[cfg(test)]
                        {
                            chooser.footer_ids = Some((cancel_resp.id, refresh_resp.id));
                        }
                    });
                });
                if enter
                    && !cancel
                    && !refresh
                    && !cancel_focused
                    && !refresh_focused
                    && can_send
                    && send_to.is_none()
                {
                    send_to = chooser.selected_device().cloned();
                }
            });
        if let Some(device) = send_to.filter(|_| !cancel && !closed && !refresh) {
            self.send_with_localsend_device(chooser.paths, device);
        } else if !closed && !cancel {
            if refresh && !chooser.is_scanning() {
                chooser.start_refresh(&self.wake);
            }
            if chooser.task.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
            }
            self.localsend_chooser = Some(chooser);
        }
    }

    /// Opens in the active panel; the settings window closes so the new tab can be seen.
    pub fn show_configuration_folder(&mut self, saved: std::io::Result<std::path::PathBuf>) {
        match saved {
            Ok(dir) => {
                self.acts.push(Act::OpenNewTab(self.active, dir, true));
                self.settings_open = false;
            }
            Err(e) => self.toast(ToastKind::Error, format!("Cannot open configuration folder: {e}")),
        }
    }

    /// The checkboxes of one section, from the list the quick palette shares.
    fn toggles(&mut self, ui: &mut egui::Ui, section: ToggleSection) {
        let weak = self.pal.text_weak;
        for toggle in TOGGLES.iter().filter(|t| t.section == section && t.here() && !t.label.is_empty()) {
            ui.checkbox((toggle.field)(&mut self.st), toggle.label);
            if !toggle.hint.is_empty() {
                ui.label(RichText::new(toggle.hint).color(weak).size(11.0));
            }
        }
    }

    pub fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let before = serde_json::to_string(&self.st).unwrap_or_default();
        let listing_before = self.st.listing_options();
        let pal = self.pal;
        let weak = pal.text_weak;
        let accent = pal.accent;
        let mut install_result: Option<Result<String, String>> = None;
        let mut close_after_uninstall = false;
        let version_info = format!("Version {}", release_notes::VERSION_LABEL);
        let closed = Panel::new("Settings", pal, Icon::Glyph("⚙", None))
            .info(&version_info)
            .window(|w| w.id(egui::Id::unique("settings_panel_v2")))
            .fit_screen(ctx, vec2(660.0, 620.0), vec2(420.0, 260.0))
            .show(ctx, |ui| {
            chrome::scrolled_body(ui, true, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.label(RichText::new("Appearance & layout").strong().color(accent));
            ui.add_space(4.0);
            // The label column is as wide as its widest label at the largest font size, so the
            // controls beside it stay put while the font size changes. Otherwise the font size
            // slider moves under the pointer as it is dragged, which changes the font size again.
            let widest_font = egui::FontId::proportional(crate::defaults::MAX_FONT_SIZE);
            let label_column = SETTINGS_GRID_LABELS.iter()
                .map(|label| ui.painter().layout_no_wrap((*label).to_owned(), widest_font.clone(), weak).size().x)
                .fold(0.0, f32::max)
                .ceil();
            egui::Grid::new("settings_grid").num_columns(2).spacing(vec2(16.0, 8.0)).min_col_width(label_column).show(ui, |ui| {
                ui.label("Theme");
                ui.vertical(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (t, label) in self.theme_choices() {
                            ui.selectable_value(&mut self.st.theme, t, label);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("+ New theme").on_hover_text("Start a theme of your own from a copy of this one").clicked() {
                            self.new_theme();
                        }
                        if self.st.theme.custom().is_some() && ui.button("Edit").clicked() {
                            self.edit_theme();
                        }
                        if self.themes_dir.is_some() && ui.button("Open themes folder").clicked() {
                            self.show_themes_folder();
                        }
                    });
                });
                ui.end_row();
                ui.label("Accent color");
                ui.horizontal(|ui| {
                    if self.st.theme.has_own_accent() {
                        ui.weak(format!("Follows the {} theme", self.theme_label(&self.st.theme)));
                        return;
                    }
                    let mut c = hex(&self.st.accent);
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        self.st.accent = format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b());
                    }
                    for preset in ["#0078D7", "#0F92FE", "#88C866", "#C78EDD", "#EDA95D", "#EF7063"] {
                        let (r, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
                        ui.painter().circle_filled(r.center(), 7.0, hex(preset));
                        if resp.clicked() {
                            self.st.accent = preset.into();
                        }
                    }
                });
                ui.end_row();
                ui.label("Panels");
                ui.horizontal(|ui| {
                    ui.label(format!("{} open", self.panes.len()));
                    if ui.button("+ New panel").on_hover_text(self.key_hint(Command::NewPanel).unwrap_or_default()).clicked() {
                        self.acts.push(Act::OpenPanel(self.active, None));
                    }
                    if self.panes.len() > 1 && ui.button("Close active").on_hover_text(self.key_hint(Command::ClosePanel).unwrap_or_default()).clicked() {
                        self.acts.push(Act::ClosePanel(self.active));
                    }
                });
                ui.end_row();
                ui.label("Font size");
                ui.add(egui::Slider::new(&mut self.st.font_size, crate::defaults::MIN_FONT_SIZE..=crate::defaults::MAX_FONT_SIZE).step_by(0.5));
                ui.end_row();
                ui.label("Corners");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.st.rounded, false, "Square");
                    ui.selectable_value(&mut self.st.rounded, true, "Rounded");
                });
                ui.end_row();
                ui.label("Outlines");
                ui.checkbox(&mut self.st.outlines, "A thin line around panels and sidebar cards");
                ui.end_row();
                #[cfg(windows)]
                {
                    ui.label("Window");
                    ui.add_enabled(!self.effect_unavailable, egui::Checkbox::new(&mut self.st.window_effect, "Mica: let the desktop show through the whole window"))
                        .on_disabled_hover_text("Needs Windows 11 22H2 or newer and the OpenGL renderer");
                    ui.end_row();
                }
            });
            settings_section(ui, "Files & folders", accent);
            let label = self.tip("Show hidden files and folders", Command::ToggleHidden);
            ui.checkbox(&mut self.st.show_hidden, label);
            self.toggles(ui, ToggleSection::Files);
            settings_section(ui, "Workspace", accent);
            self.toggles(ui, ToggleSection::Workspace);
            settings_section(ui, "Keyboard", accent);
            self.toggles(ui, ToggleSection::Keyboard);
            let palette = [("Quick palette", Command::Palette), ("its commands and settings", Command::PaletteCommands)]
                .map(|(text, command)| self.tip(text, command)).join(", ");
            ui.label(RichText::new(format!("{palette}: go anywhere and run anything from the keyboard.")).color(weak).size(11.0));
            if ui.button("Customize shortcuts…").clicked() {
                let layer = if self.st.vim_keys { crate::keymap::Layer::Neovim } else { crate::keymap::Layer::Standard };
                self.shortcuts = Some(crate::ui_keys::ShortcutsWindow::new(layer));
            }
            settings_section(ui, "Sidebar groups", accent);
            self.toggles(ui, ToggleSection::Sidebar);
            ui.label(RichText::new("Drag group headings to reorder. Use + to add a local or network path.").color(weak).size(11.0));
                    ui.menu_button("Restore groups…", |ui| {
                        if ui.button("History").clicked() {
                            self.st.show_history = true;
                            self.mark_dirty();
                            ui.close();
                        }
                        if ui.button("Default folders").clicked() {
                            for group in crate::settings::Settings::default().favorites {
                                if !self.st.favorites.iter().any(|g| g.name == group.name) {
                                    self.st.favorites.push(group);
                                }
                            }
                            self.mark_dirty();
                            ui.close();
                        }
                        for k in 0..self.st.removed_groups.len() {
                            if ui.button(self.st.removed_groups[k].name.clone()).clicked() {
                                let group = self.st.removed_groups.remove(k);
                                self.st.favorites.push(group);
                                self.mark_dirty();
                                ui.close();
                                break;
                            }
                        }
                    });

            settings_section(ui, "Configuration file", accent);
            if let Some(dir) = crate::settings::config_directory() {
                ui.label(RichText::new(dir.join("settings.lua").display().to_string()).color(weak).size(11.0));
            }
            ui.label(RichText::new("Text format: Lua table. Close the app before editing; changes load on next start.").color(weak).size(11.0));
            if ui.button("Open configuration folder").clicked() {
                self.save();
                let saved = self.st.save_result();
                self.show_configuration_folder(saved);
            }
            settings_section(ui, "Application", accent);
            ui.horizontal(|ui| {
                if crate::install::installed_by_package_manager() {
                    ui.label(RichText::new("✔ Installed by the system package manager").color(weak));
                } else if crate::install::is_installed() {
                    ui.label(RichText::new("✔ Installed for this user").color(weak));
                    if ui.button("Uninstall").clicked() {
                        let result = crate::install::uninstall();
                        close_after_uninstall = result.is_ok() && crate::install::must_exit_after_uninstall();
                        install_result = Some(result.map_err(|e| format!("Uninstall failed: {e}")));
                    }
                } else if ui.button("Install for this user (app menu, no admin needed)").clicked() {
                    install_result = Some(crate::install::install().map_err(|e| format!("Install failed: {e}")));
                }
            });
            // Only when the user asks: installing never makes this the default.
            #[cfg(target_os = "linux")]
            ui.horizontal(|ui| {
                if crate::file_manager::is_default() {
                    ui.label(RichText::new("✔ Default file manager").color(weak));
                    if ui.button("Stop using as default").on_hover_text("Folders and \"Show in folder\" go back to the file manager used before").clicked() {
                        install_result = Some(crate::file_manager::set_default(false));
                    }
                } else {
                    let installed = crate::install::is_installed() || crate::install::installed_by_package_manager();
                    if ui.add_enabled(installed, egui::Button::new("Set as default file manager"))
                        .on_hover_text("Folders open here, and so does \"Show in folder\" in browsers and other programs, in a new tab of this window")
                        .on_disabled_hover_text("Install Ferrous Commander first, so the desktop can start it")
                        .clicked() {
                        install_result = Some(crate::file_manager::set_default(true));
                    }
                }
            });
            });
            chrome::footer(ui, pal, |ui| {
                if ui.button("Restore to default").clicked() {
                    let favorites = std::mem::take(&mut self.st.favorites);
                    let tags = std::mem::take(&mut self.st.tags);
                    self.st = crate::settings::Settings { favorites, tags, ..Default::default() };
                    self.keymap_changed();
                    // Reset also removes per-folder sort overrides. The common
                    // settings handler reloads when the global sorting changed.
                    if listing_before.sorting == self.st.sorting { self.reload_all(); }
                }
                ui.label(RichText::new("Settings are saved automatically").color(weak).size(11.0));
            });
        });
        match install_result {
            Some(Ok(m)) => self.toast(ToastKind::Success, m),
            Some(Err(e)) => self.toast(ToastKind::Error, e),
            None => {}
        }
        if close_after_uninstall {
            self.save();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if serde_json::to_string(&self.st).unwrap_or_default() != before {
            self.settings_changed(listing_before);
        }
        if closed {
            self.settings_open = false;
        }
    }

    pub fn overlays(&mut self, ctx: &egui::Context) {
        let pal = self.pal;
        if self.toasts.is_empty() && self.jobs.is_empty() && self.localsend_transfers.is_empty() {
            return;
        }
        let area = egui::Area::new(egui::Id::unique("toasts"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -34.0))
            .order(egui::Order::Foreground)
            .interactable(true);
        area.show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            let frame = || Frame::NONE.fill(pal.raised).corner_radius(pal.corner_large()).stroke(Stroke::new(1.0, pal.border));
            for job in &self.jobs {
                let pr = job.progress.lock().unwrap();
                frame().inner_margin(Margin::same(10)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} {}/{}", job.kind.verb(), pr.done_items, pr.total_items)).color(pal.text));
                        ui.label(RichText::new(&pr.current).color(pal.text_weak).size(11.0));
                        if ui.small_button("Cancel").clicked() {
                            job.cancel.store(true, Ordering::Relaxed);
                        }
                    });
                    let f = if pr.total_items > 0 { pr.done_items as f32 / pr.total_items as f32 } else { 0.0 };
                    ui.add(egui::ProgressBar::new(f).desired_height(4.0).fill(pal.accent));
                });
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            let mebibytes = self.st.mebibytes;
            for transfer in &mut self.localsend_transfers {
                ui.push_id(("localsend_transfer", transfer.uid), |ui| {
                    frame().inner_margin(Margin::same(10)).show(ui, |ui| {
                        let can_cancel = transfer.can_cancel();
                        let cancelling = transfer.is_cancelling();
                        let detail = transfer.status_detail(mebibytes);
                        let summary = transfer.item_summary();
                        let frac = transfer.progress_fraction();
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let btn_label = if cancelling { "Cancelling…" } else { "Cancel" };
                                if ui
                                    .add_enabled(can_cancel, egui::Button::new(btn_label).small())
                                    .clicked()
                                {
                                    transfer.request_cancel(&self.wake);
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("LocalSend → {}", transfer.target))
                                                .color(pal.text)
                                                .strong(),
                                        )
                                        .truncate(),
                                    );
                                });
                            });
                        });
                        ui.horizontal(|ui| {
                            if frac.is_none() {
                                ui.add(egui::Spinner::new().size(11.0));
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{summary} · {detail}"))
                                        .color(pal.text_weak)
                                        .size(11.0),
                                )
                                .truncate(),
                            );
                        });
                        ui.add(
                            egui::ProgressBar::new(frac.unwrap_or(0.0))
                                .desired_height(4.0)
                                .fill(pal.accent),
                        );
                    });
                });
            }
            for t in &self.toasts {
                let bar = match t.kind {
                    ToastKind::Info => pal.accent,
                    ToastKind::Success => hex("#88c866"),
                    ToastKind::Error => hex("#ef7063"),
                };
                let m = Margin { left: 16, right: 12, top: 8, bottom: 8 };
                let resp = frame().inner_margin(m).show(ui, |ui| {
                    ui.label(RichText::new(&t.text).color(pal.text));
                });
                let r = resp.response.rect;
                let br = Rect::from_min_size(r.min + vec2(5.0, 7.0), vec2(3.0, r.height() - 14.0));
                ui.painter().rect_filled(br, pal.corner_small(), bar);
            }
        });
    }

    pub fn handle_drop(&mut self, ctx: &egui::Context) {
        let Some(payload) = egui::DragAndDrop::payload::<DragPaths>(ctx) else { return };
        #[cfg(windows)]
        if ctx.input(|inp| inp.pointer.hover_pos().is_none_or(|p| !inp.content_rect().contains(p)))
            && crate::file_transfer::left_button_down()
        {
            // Keep pane/favorite drops local; hand the selection to the Shell
            // once the user leaves our window while holding the mouse button.
            egui::DragAndDrop::clear_payload(ctx);
            let look = crate::drag_card::DragLook::new(&self.pal);
            match crate::file_transfer::drag(&payload.0, &look) {
                Ok(true) => self.acts.push(Act::Refresh),
                Ok(false) => {}, // Escape or an unsupported destination.
                Err(e) => self.toast(ToastKind::Error, e),
            }
            ctx.stop_dragging();
            ctx.input_mut(|inp| inp.pointer = Default::default());
            ctx.request_repaint();
            return;
        }
        let (pos, released, ctrl) = ctx.input(|inp| (inp.pointer.hover_pos(), inp.pointer.any_released(), inp.modifiers.command));
        let Some(pos) = pos else { return };
        let target = self.drop_zones.iter().rev().find(|(r, _)| r.contains(pos)).map(|(_, t)| t.clone());
        let pal = self.pal;
        // drag label (resources CursorMove, CursorCopy, CursorMoveExtra)
        let n = payload.0.len();
        let label = match &target {
            Some(DropTarget::Folder(_)) => {
                format!("{} · {n} {}", if ctrl { "COPY" } else { "MOVE" }, if n == 1 { "item" } else { "items" })
            }
            Some(DropTarget::Favorites { group, .. }) => {
                format!("Add to {}", self.st.favorites.get(*group).map_or("group", |g| g.name.as_str()))
            }
            None => format!("{n} item(s)"),
        };
        // Give the tooltip its own width: an Area otherwise inherits the tiny
        // amount of space beside the pointer and wraps even short words.
        let screen = ctx.input(|inp| inp.content_rect());
        let width = 300.0_f32.min(screen.width() - 24.0).max(1.0);
        let height = 100.0_f32.min(screen.height());
        let x = if pos.x + 16.0 + width > screen.right() { pos.x - width - 16.0 } else { pos.x + 16.0 };
        let y = if pos.y + 12.0 + height > screen.bottom() { pos.y - height - 12.0 } else { pos.y + 12.0 };
        let tip_pos = pos2(x.max(screen.left()), y.max(screen.top()));
        let area = egui::Area::new(egui::Id::unique("dragtip")).fixed_pos(tip_pos).order(egui::Order::Tooltip).interactable(false);
        area.show(ctx, |ui| {
            ui.set_width(width);
            let f = Frame::NONE.fill(pal.raised).corner_radius(pal.corner()).inner_margin(Margin::symmetric(12, 8));
            f.stroke(Stroke::new(1.0, pal.accent)).show(ui, |ui| {
                ui.set_width(width - 26.0);
                ui.add(egui::Label::new(RichText::new(&label).color(pal.text).size(13.0).strong()).truncate());
                if let Some(DropTarget::Folder(p)) = &target {
                    let to = if is_computer(p) { "This PC".into() } else { fsx::display_name(p) };
                    ui.add(egui::Label::new(RichText::new(format!("To: {to}")).color(pal.text).size(12.0)).truncate());
                    ui.add_space(4.0);
                    let hint = if ctrl { "Release Ctrl to move" } else { "Hold Ctrl to copy" };
                    ui.add(egui::Label::new(RichText::new(hint).color(pal.text_weak).size(12.0)).truncate());
                }
            });
        });
        if released {
            egui::DragAndDrop::clear_payload(ctx);
            match target {
                Some(DropTarget::Folder(p)) if !is_computer(&p) => {
                    self.acts.push(Act::Drop { target: p, paths: payload.0.clone(), copy: ctrl });
                }
                Some(DropTarget::Favorites { group, at }) => {
                    self.acts.push(Act::PlaceFavorites { group, at, paths: payload.0.clone() });
                }
                _ => {}
            }
        }
    }

    /// A shortcut dragged out of every favorites group shows a bin by the pointer,
    /// and is removed from its group when let go there.
    pub fn fav_drag_out(&mut self, ctx: &egui::Context) {
        let Some(drag) = egui::DragAndDrop::payload::<crate::app::FavDrag>(ctx) else { return };
        let (pos, released) = ctx.input(|inp| (inp.pointer.hover_pos(), inp.pointer.any_released()));
        let Some(pos) = pos else { return };
        if self.fav_cards.iter().any(|r| r.contains(pos)) { return; }
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("fav_drag_out"));
        ctx.layer_painter(layer).text(pos + vec2(14.0, 10.0), egui::Align2::LEFT_TOP, "🗑", egui::FontId::proportional(18.0), self.pal.text_important);
        if released {
            egui::DragAndDrop::clear_payload(ctx);
            self.acts.push(Act::RemoveFavorite(drag.group, drag.index));
        }
    }

    /// `--screenshot <file.png>`: draw ~120 frames, save the window picture, exit.
    pub fn screenshot(&mut self, ctx: &egui::Context) {
        let frame = self.frame;
        let Some(shot) = &mut self.shot else { return };
        ctx.request_repaint();
        if shot.done.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if frame >= 120 && !shot.requested {
            shot.requested = true;
            let file = shot.file.clone();
            let done = shot.done.clone();
            let c2 = ctx.clone();
            ctx.request_screenshot(move |img| {
                let [w, h] = img.size;
                let mut bytes = Vec::with_capacity(w * h * 4);
                for p in &img.pixels {
                    bytes.extend_from_slice(&p.to_srgba_unmultiplied());
                }
                if let Some(dir) = file.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Err(e) = image::save_buffer(&file, &bytes, w as u32, h as u32, image::ColorType::Rgba8) {
                    eprintln!("screenshot failed: {e}");
                }
                done.store(true, Ordering::Relaxed);
                c2.request_repaint();
            });
        }
        if frame > 900 {
            eprintln!("screenshot timed out");
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}
