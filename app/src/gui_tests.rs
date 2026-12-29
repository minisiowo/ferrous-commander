//! Drives the real UI headlessly with simulated mouse and keyboard input.

/// Timings and leak checks on large folders in C:\FerrousTest\perf:
/// `cargo test --release campaign_perf -- --ignored --nocapture --test-threads=1`
#[cfg(windows)]
mod campaign_perf {
    use super::*;
    use crate::win::measure::{handles, private_bytes};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    fn folder(n: usize) -> PathBuf {
        let dir = PathBuf::from(format!(r"C:\FerrousTest\perf\f{n}"));
        let done = PathBuf::from(format!(r"C:\FerrousTest\perf\f{n}.done"));
        if !done.exists() {
            std::fs::create_dir_all(&dir).unwrap();
            for k in 0..n { std::fs::write(dir.join(format!("document {k}.txt")), [7u8; 64]).unwrap(); }
            std::fs::write(done, b"x").unwrap();
        }
        dir
    }

    fn median(mut values: Vec<f64>) -> f64 { values.sort_by(f64::total_cmp); values[values.len() / 2] }
    fn worst(mut values: Vec<f64>, percent: usize) -> f64 { values.sort_by(f64::total_cmp); values[(values.len() - 1) * percent / 100] }

    fn open(ctx: &egui::Context, app: &mut App, to: &Path, count: usize) {
        app.navigate(0, to.to_path_buf(), None);
        let deadline = Instant::now() + Duration::from_secs(120);
        while app.panes[0].view.len() != count || app.panes[0].path() != to {
            assert!(Instant::now() < deadline, "{to:?} never finished loading: {} of {count}", app.panes[0].view.len());
            frame(ctx, app, vec![], Modifiers::NONE);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    #[ignore = "Campaign: measures folders of up to 500 000 files"]
    fn campaign_perf_listing_frames_and_search() {
        for n in [1000usize, 10_000, 100_000, 500_000] {
            let dir = folder(n);
            let times = (0..5).map(|_| { let t = Instant::now(); assert_eq!(crate::fsx::read_dir(&dir).unwrap().len(), n); t.elapsed().as_secs_f64() * 1000.0 }).collect();
            let listing = median(times);
            let before = private_bytes();
            let ctx = egui::Context::default();
            let mut app = App::new(Some(dir.join("unused.png")));
            let started = Instant::now();
            open(&ctx, &mut app, &dir, n);
            let opened = started.elapsed();
            let memory = private_bytes().saturating_sub(before) >> 20;
            let mut frames = Vec::new();
            for k in 0..300 {
                app.panes[0].scroll_to = Some(k * (n - 1) / 299);
                let t = Instant::now();
                frame(&ctx, &mut app, vec![], Modifiers::NONE);
                frames.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            let started = Instant::now();
            app.panes[0].filter = "999".into();
            frame(&ctx, &mut app, vec![], Modifiers::NONE);
            let filtered = started.elapsed();
            app.panes[0].filter.clear();
            let started = Instant::now();
            let search = crate::ops::search(dir.clone(), "document 99".into(), false, ctx.clone());
            while !search.done.load(std::sync::atomic::Ordering::Relaxed) { std::thread::sleep(Duration::from_millis(1)); }
            let found = search.results.lock().unwrap().len();
            eprintln!("[perf {n}] read_dir {listing:.1} ms, open in app {opened:?}, +{memory} MB, frame median {:.2} ms p99 {:.2} ms, filter {filtered:?}, search {:?} ({found} found)", median(frames.clone()), worst(frames, 99), started.elapsed());
        }
    }

    /// `cargo test --release campaign_perf_selection -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore = "Campaign: measures folders of up to 500 000 files"]
    fn campaign_perf_selection_and_sorting() {
        for n in [100_000usize, 500_000] {
            let dir = folder(n);
            let entries = crate::fsx::read_dir(&dir).unwrap();
            let sorting = crate::fsx::Sorting::default();
            let sorts = (0..5).map(|_| { let mut copy = entries.clone(); let t = Instant::now(); crate::fsx::sort_entries(&mut copy, sorting); t.elapsed().as_secs_f64() * 1000.0 }).collect();
            let ctx = egui::Context::default();
            let mut app = App::new(Some(dir.join("unused.png")));
            open(&ctx, &mut app, &dir, n);
            let timed = |app: &mut App| -> (f64, f64) {
                let mut frames = Vec::new();
                for k in 0..120 {
                    app.panes[0].scroll_to = Some(k * (n - 1) / 119);
                    let t = Instant::now();
                    frame(&ctx, app, vec![], Modifiers::NONE);
                    frames.push(t.elapsed().as_secs_f64() * 1000.0);
                }
                (median(frames.clone()), worst(frames, 99))
            };
            let plain = timed(&mut app);
            app.panes[0].selected = entries.iter().map(|e| e.path.clone()).collect();
            let selected = timed(&mut app);
            app.panes[0].selected.clear();
            eprintln!("[perf {n}] sort {:.1} ms; frame median/p99: plain {:.2}/{:.2}, all selected {:.2}/{:.2}", median(sorts), plain.0, plain.1, selected.0, selected.1);
        }
    }

    #[test]
    #[ignore = "Campaign: repeats navigation, tabs and jobs to look for leaks"]
    fn campaign_perf_no_growth_over_many_cycles() {
        let cycles: usize = std::env::var("FERROUS_CAMPAIGN_CYCLES").ok().and_then(|n| n.parse().ok()).unwrap_or(1500);
        let (small, large) = (folder(1000), folder(10_000));
        let work = PathBuf::from(format!(r"C:\FerrousTest\work\ferrous-campaign-leak-{}", std::process::id()));
        std::fs::create_dir_all(&work).unwrap();
        let file = work.join("payload.bin");
        std::fs::write(&file, vec![1u8; 1 << 20]).unwrap();
        let out = work.join("out");
        std::fs::create_dir(&out).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(Some(work.join("unused.png")));
        let mut samples = Vec::new();
        for cycle in 0..cycles {
            open(&ctx, &mut app, &small, 1000);
            app.panes[0].filter = "12".into();
            frame(&ctx, &mut app, vec![], Modifiers::NONE);
            app.panes[0].filter.clear();
            frame(&ctx, &mut app, vec![], Modifiers::NONE);
            open(&ctx, &mut app, &large, 10_000);
            app.panes[0].scroll_to = Some(cycle * 37 % 10_000);
            frame(&ctx, &mut app, vec![], Modifiers::NONE);
            app.new_tab(0, Some(small.clone()), true);
            frame(&ctx, &mut app, vec![], Modifiers::NONE);
            let last = app.panes[0].tabs.len() - 1;
            app.close_tab(0, last);
            frame(&ctx, &mut app, vec![], Modifiers::NONE);
            let run = |kind, sources: Vec<PathBuf>, dest: Option<PathBuf>| {
                let job = crate::ops::start(kind, sources, dest, ctx.clone());
                while !job.progress.lock().unwrap().finished { std::thread::sleep(Duration::from_millis(1)); }
                assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
            };
            run(crate::ops::OpKind::Copy, vec![file.clone()], Some(out.clone()));
            run(crate::ops::OpKind::Destroy, vec![out.join("payload.bin")], None);
            if cycle % 25 == 0 { samples.push((private_bytes(), handles())); }
        }
        let quarter = samples.len() / 4;
        let mean = |part: &[(usize, u32)]| (part.iter().map(|s| s.0).sum::<usize>() / part.len(), part.iter().map(|s| s.1 as usize).sum::<usize>() / part.len());
        let (early, late) = (mean(&samples[quarter..quarter * 2]), mean(&samples[quarter * 3..]));
        eprintln!("[leak] {cycles} cycles: private {} -> {} MB, handles {} -> {}", early.0 >> 20, late.0 >> 20, early.1, late.1);
        let _ = std::fs::remove_dir_all(&work);
        assert!(late.0 < early.0 + (16 << 20), "memory keeps growing");
        assert!(late.1 < early.1 + 50, "handles keep growing");
    }
}

#[test]
fn the_configuration_folder_opens_in_a_new_tab_of_the_app() {
    let root = std::env::temp_dir().join(format!("fc_config_folder_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    let tabs = app.panes[app.active].tabs.len();
    app.settings_open = true;
    app.show_configuration_folder(Ok(root.clone()));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(!app.settings_open);
    assert_eq!(app.panes[app.active].tabs.len(), tabs + 1);
    assert_eq!(app.panes[app.active].path(), root.as_path());
    std::fs::remove_dir_all(root).unwrap();
}

/// Where a text was painted in the last frame, found by its exact words.
fn painted_text(ctx: &egui::Context, app: &mut App, name: &str) -> Option<Rect> {
    let mut output = ctx.run_ui(RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
        ..Default::default()
    }, |ui| app.draw(ui));
    // New text, such as a device that has just been listed, adds glyphs to the font atlas.
    output.textures_delta.clear();
    output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::epaint::Shape::Text(text) if text.galley.job.text == name => Some(Rect::from_min_size(text.pos, text.galley.size())),
        _ => None,
    })
}

#[test]
fn the_font_size_slider_stays_still_while_it_is_dragged() {
    let root = std::env::temp_dir().join(format!("fc_font_slider_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.settings_open = true;
    let mut controls_x = Vec::new();
    for size in [crate::defaults::MIN_FONT_SIZE, crate::defaults::MAX_FONT_SIZE] {
        app.st.font_size = size;
        for _ in 0..4 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
        controls_x.push(painted_text(&ctx, &mut app, "Square").expect("the corners choice is painted").min.x);
    }
    assert_eq!(controls_x[0], controls_x[1], "the settings controls must not move sideways with the font size");

    // Hold the pointer still on the slider: the font size must settle, not keep changing.
    app.st.font_size = crate::defaults::ITEM_FONT_SIZE;
    for _ in 0..4 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let row = painted_text(&ctx, &mut app, "Font size").expect("the font size row is painted");
    let on_slider = pos2(controls_x[0] + 60.0, row.center().y);
    frame(&ctx, &mut app, vec![Event::PointerMoved(on_slider)], Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::PointerButton {
        pos: on_slider, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE,
    }], Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::PointerMoved(on_slider + vec2(1.0, 0.0))], Modifiers::NONE);
    let mut sizes = Vec::new();
    for _ in 0..8 {
        frame(&ctx, &mut app, vec![Event::PointerMoved(on_slider + vec2(1.0, 0.0))], Modifiers::NONE);
        sizes.push(app.st.font_size);
    }
    frame(&ctx, &mut app, vec![Event::PointerButton {
        pos: on_slider, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE,
    }], Modifiers::NONE);
    assert_ne!(sizes[0], crate::defaults::ITEM_FONT_SIZE, "the drag must reach the slider");
    assert!(sizes.windows(2).all(|w| w[0] == w[1]), "the font size kept changing under a still pointer: {sizes:?}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn tree_marquee_matches_painted_rows_after_scrolling() {
    let root = std::env::temp_dir().join(format!("fc_tree_marquee_{}", std::process::id()));
    let nested = root.join("branch/nested");
    std::fs::create_dir_all(&nested).unwrap();
    for n in 0..100 {
        std::fs::write(nested.join(format!("file{n:03}.txt")), b"x").unwrap();
        std::fs::write(root.join(format!("root{n:03}.txt")), b"x").unwrap();
    }
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.panes[0].tab().path = root.clone();
    app.st.tree_files = true;
    app.st.show_extensions = true;
    app.panes[0].expanded.insert(root.join("branch"));
    app.panes[0].expanded.insert(nested.clone());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.panes[0].view.len() != 202 {
        assert!(std::time::Instant::now() < deadline, "tree load timed out");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Target painted labels, without repeating the list's row arithmetic.
    for (filter, additive, backwards) in [("", false, false), ("file", false, true), ("", true, true)] {
        app.panes[0].filter = filter.into();
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        let row = app.panes[0].view.iter().position(|&k|
            app.panes[0].tree_entries[k].path == nested.join("file060.txt")).unwrap();
        app.panes[0].scroll_to = Some(row);
        for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
        let mut output = ctx.run_ui(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
            ..Default::default()
        }, |ui| app.draw(ui));
        output.textures_delta.clear();
        let pane = app.pane_rects.iter().find(|(i, _)| *i == 0).unwrap().1;
        let label_center = |name: &str| output.shapes.iter().find_map(|shape| {
            if let egui::epaint::Shape::Text(text) = &shape.shape {
                let rect = Rect::from_min_size(text.pos, text.galley.size());
                if text.galley.job.text == name && pane.contains(rect.center())
                    && shape.clip_rect.contains(rect.center()) {
                    return Some(rect.center().y);
                }
            }
            None
        }).unwrap_or_else(|| panic!("missing visible label {name}"));
        let a = pos2(pane.min.x + 100.0, label_center("file050.txt"));
        let b = pos2(pane.min.x + 180.0, label_center("file052.txt"));
        let (start, end) = if backwards { (b, a) } else { (a, b) };
        app.panes[0].selected.clear();
        let kept = root.join("root099.txt");
        if additive { app.panes[0].selected.insert(kept.clone()); }
        let mods = if additive { Modifiers::CTRL } else { Modifiers::NONE };
        frame(&ctx, &mut app, vec![Event::PointerMoved(start)], mods);
        frame(&ctx, &mut app, vec![Event::PointerButton {
            pos: start, button: PointerButton::Primary, pressed: true, modifiers: mods,
        }], mods);
        frame(&ctx, &mut app, vec![Event::PointerMoved(end)], mods);
        frame(&ctx, &mut app, vec![Event::PointerButton {
            pos: end, button: PointerButton::Primary, pressed: false, modifiers: mods,
        }], mods);
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        let mut expected = std::collections::HashSet::from([
            nested.join("file050.txt"), nested.join("file051.txt"), nested.join("file052.txt"),
        ]);
        if additive { expected.insert(kept); }
        assert_eq!(app.panes[0].selected, expected,
            "marquee must follow painted nested rows (filter={filter}, additive={additive})");
    }
    std::fs::remove_dir_all(root).unwrap();
}

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};

use crate::app::App;
use crate::ui::{HEADER_H, TAB_H};

#[test]
fn drag_tip_stays_readable_at_window_edges() {
    use crate::app::{DragPaths, DropTarget};
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused-drag.png")));
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(550.0, 420.0));
    for pos in [pos2(5.0, 5.0), pos2(540.0, 410.0), pos2(280.0, 200.0)] {
        for mods in [Modifiers::NONE, Modifiers::COMMAND] {
            app.drop_zones = vec![(screen, DropTarget::Folder(std::path::PathBuf::from(
                "Desktop with a very long destination folder name that must be truncated")))];
            egui::DragAndDrop::set_payload(&ctx, DragPaths(vec![std::path::PathBuf::from("source.txt")]));
            for pass in 0..3 {
                let mut output = ctx.run_ui(RawInput {
                    screen_rect: Some(screen),
                    events: vec![Event::ModifiersChanged(mods), Event::PointerMoved(pos)],
                    ..Default::default()
                }, |ui| app.handle_drop(ui.ctx()));
                output.textures_delta.clear();
                if pass < 2 { continue; } // Areas first perform an invisible sizing pass.
                let texts: Vec<_> = output.shapes.iter().filter_map(|shape| {
                    if let egui::epaint::Shape::Text(t) = &shape.shape { Some(t) } else { None }
                }).collect();
                assert_eq!(texts.len(), 3, "operation, destination and modifier hint must be visible");
                for t in texts {
                    assert_eq!(t.galley.rows.len(), 1, "drag text must not wrap: {}", t.galley.job.text);
                    let rect = Rect::from_min_size(t.pos, t.galley.size());
                    assert!(screen.contains_rect(rect), "drag text must stay inside the window: {rect:?}");
                }
            }
        }
    }
}

fn frame(ctx: &egui::Context, app: &mut App, mut events: Vec<Event>, mods: Modifiers) {
    events.insert(0, Event::ModifiersChanged(mods));
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| app.draw(ui));
    out.textures_delta.clear();
}

fn click(ctx: &egui::Context, app: &mut App, pos: Pos2, mods: Modifiers) {
    frame(ctx, app, vec![Event::PointerMoved(pos)], mods);
    frame(
        ctx,
        app,
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: mods,
        }],
        mods,
    );
    frame(
        ctx,
        app,
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: mods,
        }],
        mods,
    );
    frame(ctx, app, vec![], Modifiers::NONE);
}

fn key(ctx: &egui::Context, app: &mut App, k: Key, mods: Modifiers) {
    let ev = |pressed| Event::Key {
        key: k,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: mods,
    };
    frame(ctx, app, vec![ev(true)], mods);
    frame(ctx, app, vec![ev(false)], mods);
    frame(ctx, app, vec![], Modifiers::NONE);
}

#[test]
fn short_stacked_panels_keep_summary_clear() {
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused_summary.png")));
    app.st.show_hidden = false;
    for ratio in [0.12, 0.20, 0.88] {
        app.tiles = crate::tiles::Tile::Split {
            vertical: true, ratio,
            a: Box::new(crate::tiles::Tile::Leaf(0)),
            b: Box::new(crate::tiles::Tile::Leaf(1)),
        };
        let mut output = ctx.run_ui(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
            ..Default::default()
        }, |ui| app.draw(ui));
        output.textures_delta.clear();
        for (_, pane) in &app.pane_rects {
            let status = Rect::from_min_max(
                pos2(pane.min.x + 1.0, pane.max.y - 1.0 - crate::ui::STATUS_H),
                pane.max - vec2(1.0, 1.0),
            );
            let mut summaries = 0;
            for shape in &output.shapes {
                if let egui::epaint::Shape::Text(text) = &shape.shape {
                    let visible = Rect::from_min_size(text.pos, text.galley.size())
                        .intersect(shape.clip_rect).intersect(status);
                    if visible.is_positive() {
                        assert!(text.galley.job.text.contains("items"),
                            "control overlaps summary at ratio {ratio}: {}", text.galley.job.text);
                        summaries += 1;
                    }
                }
            }
            assert_eq!(summaries, 1, "each panel retains its own visible summary");
        }
    }
}

#[test]
fn click_select_rename_and_panels() {
    let dir = std::env::temp_dir().join(format!("fc_gui_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for n in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(n), b"x").unwrap();
    }
    crate::app::set_start_dir(dir.clone());
    let ctx = egui::Context::default();
    let mut app = App::new(Some(dir.join("unused.png")));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.panes[0].view.len() != 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "background folder load timed out"
        );
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let r = app.pane_rects.iter().find(|(k, _)| *k == 0).unwrap().1;
    let rh = app.row_h();
    let top = r.min.y + 1.0 + TAB_H + HEADER_H + 22.0;
    let row = |k: usize| pos2(r.min.x + 80.0, top + rh * k as f32 + rh / 2.0);

    click(&ctx, &mut app, row(0), Modifiers::NONE);
    assert!(
        app.panes[0].selected.contains(&dir.join("a.txt")),
        "click selects: {:?}",
        app.panes[0].selected
    );
    click(&ctx, &mut app, row(2), Modifiers::CTRL);
    assert_eq!(app.panes[0].selected.len(), 2, "ctrl+click adds");
    click(&ctx, &mut app, row(1), Modifiers::SHIFT);
    assert_eq!(
        app.panes[0].selected.len(),
        2,
        "shift+click selects a range from the anchor"
    );
    // Clicking empty space leaves no outlined row, and nothing for Delete to act on.
    click(&ctx, &mut app, row(0), Modifiers::NONE);
    assert_eq!(app.panes[0].cursor, Some(0));
    click(&ctx, &mut app, row(8), Modifiers::NONE);
    assert!(app.panes[0].selected.is_empty());
    assert_eq!(app.panes[0].cursor, None, "no outline after clicking empty space");
    assert!(app.selection(0).is_empty(), "commands have no hidden target");
    key(&ctx, &mut app, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(app.panes[0].cursor, Some(0), "the keyboard brings the outline back");
    // A marquee from empty space replaces the outlined row as well.
    drag_mouse(&ctx, &mut app, row(8), row(1));
    assert_eq!(app.panes[0].cursor, None, "no outline left after a marquee");
    assert!(!app.panes[0].selected.is_empty());
    click(&ctx, &mut app, row(0), Modifiers::NONE);
    click(&ctx, &mut app, row(2), Modifiers::SHIFT);
    assert_eq!(app.panes[0].selected.len(), 3);

    key(&ctx, &mut app, Key::F2, Modifiers::NONE);
    assert!(app.panes[0].rename.is_some(), "F2 starts renaming");

    let before = app.panes.len();
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    app.panes[0].rename = None;
    key(
        &ctx,
        &mut app,
        Key::Enter,
        Modifiers {
            ctrl: true,
            shift: true,
            command: true,
            ..Default::default()
        },
    );
    assert_eq!(
        app.panes.len(),
        before + 1,
        "Ctrl+Shift+Enter opens a panel"
    );
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert_eq!(app.pane_rects.len(), before + 1);
    key(
        &ctx,
        &mut app,
        Key::Q,
        Modifiers {
            ctrl: true,
            shift: true,
            command: true,
            ..Default::default()
        },
    );
    assert_eq!(app.panes.len(), before, "Ctrl+Shift+Q closes it");

    // Drag from empty list space across all three file rows.
    let start = pos2(r.min.x + 180.0, top + rh * 5.0);
    let end = pos2(r.min.x + 45.0, top + 1.0);
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(start)],
        Modifiers::NONE,
    );
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerButton {
            pos: start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(end)],
        Modifiers::NONE,
    );
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerButton {
            pos: end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert_eq!(
        app.panes[0].selected.len(),
        3,
        "rubber band selects every intersected file"
    );

    // Opening from the left must split the last panel on the right.
    let left = app.pane_rects.iter().find(|(k, _)| *k == 0).unwrap().1;
    app.open_panel(0, None);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert_eq!(
        app.pane_rects.iter().find(|(k, _)| *k == 0).unwrap().1,
        left
    );
    app.close_panel(app.panes.len() - 1);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);

    // Move the left panel to the bottom of the right one by dragging its only tab.
    let tab = app.panes[0].tabs.pop().unwrap();
    app.panes[0].tabs = vec![tab];
    app.panes[0].active = 0;
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let right = app.pane_rects.iter().find(|(k, _)| *k == 1).unwrap().1;
    let start = pos2(left.min.x + 60.0, left.min.y + TAB_H / 2.0);
    let end = pos2(right.center().x, right.max.y - 30.0);
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(start)],
        Modifiers::NONE,
    );
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerButton {
            pos: start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(end)],
        Modifiers::NONE,
    );
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(end)],
        Modifiers::NONE,
    );
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerButton {
            pos: end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let moved = app.pane_rects.iter().find(|(k, _)| *k == 0).unwrap().1;
    let other = app.pane_rects.iter().find(|(k, _)| *k == 1).unwrap().1;
    assert!(
        moved.min.y > other.min.y,
        "dragging the only tab moves its panel below target"
    );
    app.tiles = crate::tiles::Tile::Split {
        vertical: false,
        ratio: 0.5,
        a: Box::new(crate::tiles::Tile::Leaf(0)),
        b: Box::new(crate::tiles::Tile::Leaf(1)),
    };
    frame(&ctx, &mut app, vec![], Modifiers::NONE);

    // drag the divider between the first two panels to resize them
    let a = app.pane_rects.iter().find(|(k, _)| *k == 0).unwrap().1;
    let start = pos2(a.max.x + 2.0, a.center().y);
    let end = pos2(start.x - 200.0, start.y);
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(start)],
        Modifiers::NONE,
    );
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerButton {
            pos: start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    for k in 1..=10 {
        frame(
            &ctx,
            &mut app,
            vec![Event::PointerMoved(pos2(
                start.x - 20.0 * k as f32,
                start.y,
            ))],
            Modifiers::NONE,
        );
    }
    frame(
        &ctx,
        &mut app,
        vec![Event::PointerButton {
            pos: end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let a2 = app.pane_rects.iter().find(|(k, _)| *k == 0).unwrap().1;
    assert!(
        (a.width() - a2.width() - 200.0).abs() < 8.0,
        "divider drag resizes: {} -> {}",
        a.width(),
        a2.width()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_drag_and_offline_location() {
    use crate::settings::{FavGroup, SidebarSection};
    use crate::app::{Dialog, DropTarget};
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused-sidebar.png")));
    app.st.favorites = vec![
        FavGroup::new("First", vec![]),
        FavGroup::new("Second", vec![]),
    ];
    // Keep the dragged groups above live drive/cloud discovery, whose completion
    // can otherwise move the headings between pointer-down and pointer-up.
    app.st.sidebar_order = vec![SidebarSection::Favorite(0), SidebarSection::Favorite(1),
        SidebarSection::Drives, SidebarSection::Cloud, SidebarSection::History];
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let group_rect = |app: &App, index| app.drop_zones.iter().find_map(|(r, t)| {
        matches!(t, DropTarget::Favorites { group, .. } if *group == index).then_some(*r)
    }).unwrap();
    let first = group_rect(&app, 0);
    let second = group_rect(&app, 1);
    let source = first.min + vec2(20.0, 15.0);
    let target = pos2(second.min.x + 30.0, second.max.y - 8.0);
    frame(&ctx, &mut app, vec![Event::PointerMoved(source)], Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::PointerButton { pos: source, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }], Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::PointerMoved(source + vec2(0.0, 12.0))], Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::PointerMoved(target)], Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::PointerButton { pos: target, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }], Modifiers::NONE);
    let order = &app.st.sidebar_order;
    assert!(order.iter().position(|s| *s == SidebarSection::Favorite(1)) < order.iter().position(|s| *s == SidebarSection::Favorite(0)), "mouse drag reorders groups: {order:?}");
    let offline = if cfg!(windows) { r"\\offline-server\share\folder" } else { "/offline-server/share/folder" };
    app.dialog = Some(Dialog::AddLocation { group: 0, name: offline.into(), focus: true });
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(app.st.favorites[0].paths.contains(&std::path::PathBuf::from(offline)), "offline share is saved without probing it");
    app.st.show_cloud = false;
    let saved = serde_json::to_string(&app.st).unwrap();
    let restored: crate::settings::Settings = serde_json::from_str(&saved).unwrap();
    assert_eq!(restored.sidebar_order, app.st.sidebar_order);
    assert!(!restored.show_cloud);
    assert_eq!(restored.favorites[0].paths, app.st.favorites[0].paths);
}

fn drag_mouse(ctx: &egui::Context, app: &mut App, source: Pos2, target: Pos2) {
    frame(ctx, app, vec![Event::PointerMoved(source)], Modifiers::NONE);
    frame(ctx, app, vec![Event::PointerButton { pos: source, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }], Modifiers::NONE);
    frame(ctx, app, vec![Event::PointerMoved(source + vec2(0.0, 6.0))], Modifiers::NONE);
    frame(ctx, app, vec![Event::PointerMoved(target)], Modifiers::NONE);
    frame(ctx, app, vec![Event::PointerMoved(target)], Modifiers::NONE);
    frame(ctx, app, vec![Event::PointerButton { pos: target, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }], Modifiers::NONE);
    frame(ctx, app, vec![], Modifiers::NONE);
}

#[test]
fn sidebar_shortcuts_rename_and_drag() {
    use crate::app::{Dialog, DragPaths, DropTarget};
    use crate::settings::{FavGroup, SidebarSection};
    use std::path::PathBuf;
    let (a, b, c) = (PathBuf::from("/fc-a"), PathBuf::from("/fc-b"), PathBuf::from("/fc-c"));
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused-shortcuts.png")));
    app.st.favorites = vec![
        FavGroup::new("First", vec![a.clone(), b.clone(), c.clone()]),
        FavGroup::new("Second", vec![]),
    ];
    app.st.sidebar_order = vec![SidebarSection::Favorite(0), SidebarSection::Favorite(1),
        SidebarSection::Drives, SidebarSection::Cloud, SidebarSection::History];
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let group_rect = |app: &App, index| app.drop_zones.iter().find_map(|(r, t)| {
        matches!(t, DropTarget::Favorites { group, .. } if *group == index).then_some(*r)
    }).unwrap();
    // Three rows are bottom-aligned inside the card's 6 px margin, 1 px apart.
    let row_h = app.row_h() + 2.0;
    let row = |card: Rect, k: f32| pos2(card.min.x + 40.0, card.max.y - 6.0 - (2.5 - k) * row_h);

    app.dialog = Some(Dialog::RenameFavorite { group: 0, path: a.clone(), name: "Projekty".into(), focus: true });
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert_eq!(app.st.favorites[0].label(&a), "Projekty");

    let first = group_rect(&app, 0);
    drag_mouse(&ctx, &mut app, row(first, 0.0), row(first, 2.0) + vec2(0.0, 7.0));
    assert_eq!(app.st.favorites[0].paths, [b.clone(), c.clone(), a.clone()], "mouse drag reorders shortcuts");

    let first = group_rect(&app, 0);
    let second = group_rect(&app, 1);
    drag_mouse(&ctx, &mut app, row(first, 2.0), second.center());
    assert_eq!(app.st.favorites[0].paths, [b.clone(), c.clone()]);
    assert_eq!(app.st.favorites[1].paths, [a.clone()], "shortcuts move between groups");
    assert_eq!(app.st.favorites[1].label(&a), "Projekty", "custom name moves too");
    assert!(app.st.favorites[0].labels.is_empty());

    // Files dropped from a panel on a group card must reach the group, not be
    // swallowed by the card's own drag-and-drop handling.
    let second = group_rect(&app, 1);
    let dropped = PathBuf::from(if cfg!(windows) { r"C:\fc-dropped" } else { "/fc-dropped" });
    frame(&ctx, &mut app, vec![Event::PointerMoved(second.center())], Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::PointerButton { pos: second.center(), button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }], Modifiers::NONE);
    egui::DragAndDrop::set_payload(&ctx, DragPaths(vec![dropped.clone()]));
    frame(&ctx, &mut app, vec![Event::PointerMoved(second.center() + vec2(1.0, 1.0))], Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::PointerButton { pos: second.center(), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }], Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(app.st.favorites[1].paths.contains(&dropped), "file drop on a group adds the shortcut");
}

#[test]
fn dragged_files_pick_a_place_in_a_group() {
    use crate::app::{DragPaths, DropTarget};
    use crate::settings::{FavGroup, SidebarSection};
    use std::path::PathBuf;
    let dir = std::env::temp_dir().join(format!("fc-sidebar-drop-{}", std::process::id()));
    let (folder, last) = (dir.join("folder"), dir.join("last"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&last).unwrap();
    let dropped = dir.join("dropped.txt");
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused-place.png")));
    app.st.favorites = vec![FavGroup::new("Beloved", vec![folder.clone(), last.clone()])];
    app.st.sidebar_order = vec![SidebarSection::Favorite(0), SidebarSection::Drives,
        SidebarSection::Cloud, SidebarSection::History];
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let card = app.drop_zones.iter().find_map(|(r, t)| matches!(t, DropTarget::Favorites { .. }).then_some(*r)).unwrap();
    // Two rows sit at the bottom of the card, inside its 6 px margin.
    let h = app.row_h() + 1.0;
    let top_row = card.max.y - 6.0 - 2.0 * h - 1.0;
    let x = card.min.x + 40.0;
    egui::DragAndDrop::set_payload(&ctx, DragPaths(vec![dropped.clone()]));
    let mut target_at = |y: f32| {
        frame(&ctx, &mut app, vec![Event::PointerMoved(pos2(x, y))], Modifiers::NONE);
        app.drop_zones.iter().find_map(|(r, t)| r.contains(pos2(x, y)).then(|| t.clone())).unwrap()
    };
    assert!(matches!(target_at(top_row + 1.0), DropTarget::Favorites { at: 0, .. }), "top edge is above the row");
    assert!(matches!(target_at(top_row + h - 1.0), DropTarget::Favorites { at: 1, .. }), "bottom edge is below the row");
    assert!(matches!(target_at(top_row + h / 2.0), DropTarget::Folder(p) if p == folder), "middle is the folder");
    egui::DragAndDrop::clear_payload(&ctx);

    assert!(app.st.place_favorites(0, 1, vec![dropped.clone()]));
    assert_eq!(app.st.favorites[0].paths, [folder.clone(), dropped.clone(), last.clone()]);
    assert!(app.st.place_favorites(0, 0, vec![last.clone()]), "a shortcut already in the group moves");
    assert_eq!(app.st.favorites[0].paths, [last.clone(), folder.clone(), dropped.clone()]);
    assert!(!app.st.place_favorites(0, 1, vec![last.clone()]), "a shortcut already there stays");
    assert!(!app.st.place_favorites(0, 0, vec![PathBuf::from("relative")]));
    let _ = std::fs::remove_dir_all(&dir);
}

fn drag_tab(ctx: &egui::Context, app: &mut App, start: Pos2, end: Pos2) {
    frame(ctx, app, vec![Event::PointerMoved(start)], Modifiers::NONE);
    frame(ctx, app, vec![Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }], Modifiers::NONE);
    for _ in 0..2 {
        frame(ctx, app, vec![Event::PointerMoved(end)], Modifiers::NONE);
    }
    frame(ctx, app, vec![Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }], Modifiers::NONE);
    frame(ctx, app, vec![], Modifiers::NONE);
}

#[test]
fn tabs_split_merge_reorder_and_cancel() {
    use crate::app::Tab;
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused-tab-test.png")));
    let home = std::env::temp_dir();
    let mut first = Tab::new(home.clone());
    first.back.push(home.join("previous"));
    app.panes[0].tabs = vec![first, Tab::new(home.join("second"))];
    app.panes[0].active = 0;
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let rect = |app: &App, id| app.pane_rects.iter().find(|(k, _)| *k == id).unwrap().1;
    let a = rect(&app, 0);
    let b = rect(&app, 1);
    drag_tab(&ctx, &mut app, pos2(a.min.x + 50.0, a.min.y + 16.0), pos2(b.center().x, b.max.y - 20.0));
    assert_eq!(app.panes.len(), 3, "one tab splits into a new panel");
    assert_eq!(app.panes[0].tabs.len(), 1);
    assert_eq!(app.panes[2].tabs[0].back, vec![home.join("previous")]);
    assert!(rect(&app, 2).min.y > rect(&app, 1).min.y);
    let c = rect(&app, 2);
    let a = rect(&app, 0);
    drag_tab(&ctx, &mut app, pos2(c.min.x + 50.0, c.min.y + 16.0), a.center());
    assert_eq!(app.panes.len(), 2, "empty source panel closes on merge");
    assert_eq!(app.panes[0].tabs.len(), 2);
    assert_eq!(app.panes[0].tabs[1].back, vec![home.join("previous")]);
    let a = rect(&app, 0);
    let second = tab_rect(&app, 0, 1);
    drag_tab(&ctx, &mut app, second.center() - vec2(10.0, 0.0), pos2(a.min.x + 5.0, a.min.y + 16.0));
    assert_eq!(app.panes[0].tabs[0].back, vec![home.join("previous")], "tab strip reorders actual tabs");
    drag_tab(&ctx, &mut app, pos2(a.min.x + 50.0, a.min.y + 16.0), pos2(10.0, 10.0));
    assert_eq!(app.panes.len(), 2, "drop outside workspace cancels");
    assert_eq!(app.panes[0].tabs.len(), 2);
    // Remove the lower-index source when merging its final tab into another panel.
    app.dock_tab(0, 0, 1, 0, None);
    app.dock_tab(0, 0, 1, 0, None);
    assert_eq!(app.panes.len(), 1);
    assert_eq!(app.active, 0);
    let mut leaves = Vec::new();
    app.tiles.leaves(&mut leaves);
    assert_eq!(leaves, vec![0]);
}

#[test]
fn tab_shows_move_cursor_only_while_dragged() {
    use egui::CursorIcon::{Default as Arrow, Grabbing};
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused-tab-cursor.png")));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let pane = app.pane_rects.iter().find(|(k, _)| *k == 0).unwrap().1;
    let tab = pos2(pane.min.x + 50.0, pane.min.y + 16.0);
    let mut step = |events: Vec<Event>| {
        let mut out = ctx.run_ui(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
            events,
            ..Default::default()
        }, |ui| app.draw(ui));
        out.textures_delta.clear();
        out.platform_output.cursor_icon
    };
    let button = |pos, pressed| Event::PointerButton {
        pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
    };
    assert_eq!(step(vec![Event::PointerMoved(tab)]), Arrow, "hovering a tab is not a drag");
    assert_eq!(step(vec![Event::PointerMoved(tab)]), Arrow, "hover stays plain on later frames");
    assert_eq!(step(vec![button(tab, true)]), Arrow, "pressing without moving is not a drag");
    step(vec![Event::PointerMoved(tab + vec2(0.0, 40.0))]);
    assert_eq!(step(vec![Event::PointerMoved(tab + vec2(0.0, 40.0))]), Grabbing, "over a panel");
    let outside = pos2(10.0, 10.0);
    step(vec![Event::PointerMoved(outside)]);
    assert_eq!(step(vec![Event::PointerMoved(outside)]), Grabbing, "away from any drop target");
    step(vec![button(outside, false)]);
    step(vec![Event::PointerMoved(tab)]);
    assert_eq!(step(vec![Event::PointerMoved(tab)]), Arrow, "the move cursor ends with the drag");
}

#[test]
fn panel_handle_moves_a_panel_with_all_its_tabs() {
    use crate::app::Tab;
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused-panel-move.png")));
    let home = std::env::temp_dir().join(format!("fc_panel_move_{}", std::process::id()));
    for name in ["first", "second", "third"] {
        std::fs::create_dir_all(home.join(name)).unwrap();
    }
    let mut first = Tab::new(home.join("first"));
    first.back.push(home.join("previous"));
    app.panes[0].tabs = vec![first, Tab::new(home.join("second"))];
    app.panes[0].active = 1;
    app.panes[0].closed.push(home.join("closed"));
    app.panes[1].tabs = vec![Tab::new(home.join("third"))];
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let rect = |app: &App, id| app.pane_rects.iter().find(|(k, _)| *k == id).unwrap().1;
    let handle = |r: Rect| pos2(r.max.x - 16.0, r.min.y + 16.0);

    // Hovering is plain; only the drag shows the move cursor.
    let step = |app: &mut App, events: Vec<Event>| {
        let mut out = ctx.run_ui(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
            events,
            ..Default::default()
        }, |ui| app.draw(ui));
        out.textures_delta.clear();
        out.platform_output.cursor_icon
    };
    let (a, b) = (rect(&app, 0), rect(&app, 1));
    let h = handle(a);
    let button = |pos, pressed| Event::PointerButton {
        pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
    };
    step(&mut app, vec![Event::PointerMoved(h)]);
    assert_eq!(step(&mut app, vec![Event::PointerMoved(h)]), egui::CursorIcon::Default);
    step(&mut app, vec![button(h, true)]);
    let inside = pos2(a.center().x, a.max.y - 20.0);
    step(&mut app, vec![Event::PointerMoved(inside)]);
    assert_eq!(step(&mut app, vec![Event::PointerMoved(inside)]), egui::CursorIcon::Grabbing);
    step(&mut app, vec![button(inside, false)]);
    step(&mut app, vec![]);
    assert_eq!(app.panes.len(), 2, "dropping a panel on itself does nothing");
    assert_eq!(app.panes[0].tabs.len(), 2);

    // An edge moves the panel and keeps it whole.
    drag_tab(&ctx, &mut app, handle(a), pos2(b.max.x - 10.0, b.center().y));
    assert_eq!(app.panes.len(), 2);
    assert_eq!(app.panes[0].tabs.len(), 2);
    assert!(rect(&app, 0).min.x > rect(&app, 1).min.x, "the panel now sits right of the other");

    // The middle merges every tab, keeping order, history and the tab in use.
    let (source, target) = (handle(rect(&app, 0)), rect(&app, 1).center());
    drag_tab(&ctx, &mut app, source, target);
    assert_eq!(app.panes.len(), 1);
    let names: Vec<_> = app.panes[0].tabs.iter().map(|t| t.path.file_name().unwrap().to_owned()).collect();
    assert_eq!(names, ["third", "first", "second"]);
    assert_eq!(app.panes[0].active, 2, "the moved panel's active tab stays active");
    assert_eq!(app.panes[0].tabs[1].back, vec![home.join("previous")]);
    assert_eq!(app.panes[0].closed, vec![home.join("closed")]);
    assert_eq!(app.active, 0);

    // A lone panel has no handle: that corner holds the new-panel button.
    let corner = handle(rect(&app, 0));
    drag_tab(&ctx, &mut app, corner, pos2(10.0, 400.0));
    assert_eq!(app.panes.len(), 1);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn tab_close_buttons_remove_tabs_and_their_last_panel() {
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused_close_tabs.png")));
    let home = app.panes[0].path().to_path_buf();
    for pane in &mut app.panes {
        pane.tabs.truncate(1);
        pane.active = 0;
    }
    app.new_tab(0, Some(home.clone()), false);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let pane = app.pane_rects.iter().find(|(k, _)| *k == 0).unwrap().1;
    // Close the inactive tab directly, without first selecting it.
    let close = |app: &App, slot| pos2(tab_rect(app, 0, slot).max.x - 12.0, tab_rect(app, 0, slot).center().y);
    let x = close(&app, 1);
    assert!((x.y - (pane.min.y + 1.0 + (TAB_H + 4.0) / 2.0)).abs() < 0.01);
    click(&ctx, &mut app, x, Modifiers::NONE);
    assert_eq!(app.panes[0].tabs.len(), 1);
    assert_eq!(app.panes.len(), 2);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let first = close(&app, 0);
    click(&ctx, &mut app, first, Modifiers::NONE);
    assert_eq!(app.panes.len(), 1, "closing the last tab removes its panel");
    assert_eq!(app.active, 0);
    assert_eq!(app.panes[0].tabs.len(), 1);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let strip = app.pane_rects[0].0;
    let only = app.tab_rects.iter().find(|(shown, ..)| *shown == strip).unwrap().3;
    let pos = pos2(only.max.x - 12.0, only.center().y);
    frame(&ctx, &mut app, vec![Event::PointerMoved(pos), Event::PointerButton {
        pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE,
    }], Modifiers::NONE);
    let mut output = ctx.run_ui(RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
        events: vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }],
        ..Default::default()
    }, |ui| app.draw(ui));
    output.textures_delta.clear();
    assert!(output.viewport_output.values().any(|v| v.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close))),
        "closing the final tab closes the application window");
}

#[cfg(not(windows))]
#[test]
fn linux_root_navigation_and_app_chooser_cancel() {
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused_linux.png")));
    app.panes[0].tab().path = "/".into();
    app.go_up(0);
    assert!(crate::app::is_computer(app.panes[0].path()));
    assert!(crate::app::is_computer(&app.path_chain(std::path::Path::new("/tmp"))[0]));
    app.acts.push(crate::app::Act::OpenWith(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"), None));
    app.end_frame(&ctx);
    assert!(app.app_chooser.is_some());
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(app.app_chooser.is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn linux_properties_keyboard_and_cancel() {
    let ctx = egui::Context::default();
    let root = std::env::temp_dir().join(format!("fc_props_ui_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("sample.txt"); std::fs::write(&path, "test").unwrap();
    let mut app = App::new(Some(root.join("unused.png")));
    app.acts.push(crate::app::Act::Properties(path));
    app.end_frame(&ctx);
    assert!(app.properties.is_some());
    for _ in 0..5 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(app.properties.is_none());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn filtered_tree_folder_arrow_shows_nonmatching_contents() {
    let root = std::env::temp_dir().join(format!("fc_filtered_tree_{}", std::process::id()));
    let folder = root.join("Needle");
    let nested = folder.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(root.join("Needle-other")).unwrap();
    std::fs::create_dir_all(root.join("unrelated")).unwrap();
    std::fs::write(nested.join("sample.txt"), "hello").unwrap();
    std::fs::write(folder.join("contents.txt"), "hello").unwrap();
    // A shipped hidden-file rule applies on both Windows and Linux; a dot
    // prefix alone is intentionally visible on Windows.
    std::fs::write(folder.join("hidden.tmp"), "hidden").unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.panes[0].tab().path = root.clone();
    app.st.tree_files = true;
    app.st.show_hidden = false;
    app.panes[0].filter = "NEEDLE".into();
    let wait = |app: &mut App, count: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            frame(&ctx, app, vec![], Modifiers::NONE);
            if app.panes[0].view.len() == count { break; }
            assert!(std::time::Instant::now() < deadline, "filtered tree load timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let arrow = |app: &App, path: &std::path::Path, indent: f32| {
        let row = app.panes[0].view.iter().position(|&k|
            app.panes[0].tree_entries[k].path == path).unwrap();
        let r = app.pane_rects.iter().find(|(i, _)| *i == 0).unwrap().1;
        pos2(r.min.x + 16.0 + indent,
            r.min.y + 1.0 + TAB_H + HEADER_H + 22.0 + app.row_h() * (row as f32 + 0.5))
    };
    wait(&mut app, 2);
    let pos = arrow(&app, &folder, 0.0);
    click(&ctx, &mut app, pos, Modifiers::NONE);
    wait(&mut app, 4);
    assert!(app.panes[0].expanded.contains(&folder));
    assert_eq!(app.panes[0].filter, "NEEDLE");
    let pos = arrow(&app, &nested, 18.0);
    click(&ctx, &mut app, pos, Modifiers::NONE);
    wait(&mut app, 5);
    assert!(app.panes[0].view.iter().any(|&k|
        app.panes[0].tree_entries[k].path == nested.join("sample.txt")));
    // Changing the query must remove contents inherited from the old match.
    app.panes[0].filter = "other".into();
    wait(&mut app, 1);
    assert_eq!(app.entry_at(0, 0).unwrap().path, root.join("Needle-other"));
    app.panes[0].filter = "needle".into();
    wait(&mut app, 5);
    let pos = arrow(&app, &folder, 0.0);
    click(&ctx, &mut app, pos, Modifiers::NONE);
    wait(&mut app, 2);
    assert!(!app.panes[0].expanded.contains(&folder));
    app.st.tree_files = false;
    app.panes[0].view_key = None;
    wait(&mut app, 2);
    app.panes[0].filter.clear();
    wait(&mut app, 3);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn tree_folders_only_expand_by_arrow_and_double_click_open() {
    let root = std::env::temp_dir().join(format!("fc_tree_ui_{}", std::process::id()));
    let folder = root.join("branch");
    let nested = folder.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let file = nested.join("sample.txt");
    std::fs::write(&file, "hello").unwrap();
    std::fs::write(folder.join("hidden.tmp"), "hidden").unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.panes[0].tab().path = root.clone();
    app.st.tree_files = true;
    app.st.show_hidden = false;
    let wait = |app: &mut App, count: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            frame(&ctx, app, vec![], Modifiers::NONE);
            if app.panes[0].view.len() == count { break; }
            assert!(std::time::Instant::now() < deadline, "tree folder load timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    wait(&mut app, 1);
    let r = app.pane_rects.iter().find(|(i, _)| *i == 0).unwrap().1;
    let top = r.min.y + 1.0 + TAB_H + HEADER_H + 22.0;
    let row = |k: usize| pos2(r.min.x + 100.0, top + app.row_h() * (k as f32 + 0.5));
    let first = row(0);
    let second = row(1);
    let first_arrow = pos2(r.min.x + 16.0, first.y);
    let second_arrow = pos2(r.min.x + 34.0, second.y);
    click(&ctx, &mut app, first, Modifiers::NONE);
    assert_eq!(app.panes[0].path(), root);
    assert!(app.panes[0].expanded.is_empty());
    assert_eq!(app.selection(0), vec![folder.clone()]);
    click(&ctx, &mut app, first_arrow, Modifiers::NONE);
    wait(&mut app, 2);
    assert_eq!(app.panes[0].path(), root);
    assert_eq!(app.entry_at(0, 1).unwrap().path, nested);
    click(&ctx, &mut app, second, Modifiers::NONE);
    assert!(!app.panes[0].expanded.contains(&nested));
    assert_eq!(app.selection(0), vec![nested.clone()]);
    click(&ctx, &mut app, second_arrow, Modifiers::NONE);
    wait(&mut app, 3);
    assert_eq!(app.entry_at(0, 2).unwrap().path, file);
    app.set_cursor(0, 2, Modifiers::NONE);
    assert_eq!(app.selection(0), vec![file.clone()]);
    assert_eq!(app.counts(0), (3, 1, 5));
    app.acts.push(crate::app::Act::SelectAll(0));
    app.end_frame(&ctx);
    assert_eq!(app.selection(0).len(), 3);
    app.set_cursor(0, 1, Modifiers::NONE);
    key(&ctx, &mut app, Key::ArrowLeft, Modifiers::NONE);
    wait(&mut app, 2);
    assert!(!app.panes[0].expanded.contains(&nested));
    key(&ctx, &mut app, Key::ArrowRight, Modifiers::NONE);
    wait(&mut app, 3);
    // Let the earlier click expire before a deliberate double click.
    for _ in 0..45 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    click(&ctx, &mut app, first_arrow, Modifiers::NONE);
    wait(&mut app, 1);
    assert!(!app.selection(0).contains(&file));
    assert_eq!(app.panes[0].path(), root);
    for _ in 0..45 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    click(&ctx, &mut app, first, Modifiers::NONE);
    assert_eq!(app.panes[0].path(), root);
    assert!(!app.panes[0].expanded.contains(&folder));
    click(&ctx, &mut app, first, Modifiers::NONE);
    assert_eq!(app.panes[0].path(), folder);
    assert!(app.panes[0].expanded.is_empty());
    // The actual toolbar toggle must safely change a populated view both ways.
    let toggle = pos2(75.0, 732.0);
    click(&ctx, &mut app, toggle, Modifiers::NONE);
    assert!(!app.st.tree_files);
    click(&ctx, &mut app, toggle, Modifiers::NONE);
    assert!(app.st.tree_files);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn folder_colors_sync_between_file_menu_and_sidebar() {
    use crate::settings::FavGroup;
    use crate::theme::{TAGS, hex};
    let root = std::env::temp_dir().join(format!("fc_colors_{}", std::process::id()));
    let folder = root.join("Colored folder");
    std::fs::create_dir_all(&folder).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.panes[0].tab().path = root.clone();
    app.st.favorites = vec![FavGroup::new("Colors", vec![folder.clone()])];
    app.st.sidebar_order.clear();
    app.st.show_history = false;
    app.st.show_cloud = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.panes[0].view.is_empty() {
        assert!(std::time::Instant::now() < deadline);
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    fn snapshot(ctx: &egui::Context, app: &mut App) -> egui::FullOutput {
        frame(ctx, app, vec![], Modifiers::NONE);
        let mut out = ctx.run_ui(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
            ..Default::default()
        }, |ui| app.draw(ui));
        out.textures_delta.clear();
        out
    }
    fn label(out: &egui::FullOutput, name: &str, left: bool, split: f32) -> Pos2 {
        out.shapes.iter().find_map(|s| {
            if let egui::epaint::Shape::Text(t) = &s.shape {
                let r = Rect::from_min_size(t.pos, t.galley.size());
                if t.galley.job.text == name && (r.center().x < split) == left {
                    return Some(r.center());
                }
            }
            None
        }).unwrap_or_else(|| panic!("missing label {name}"))
    }
    for (sidebar, choice, expected) in [(false, "Red", Some(0)), (true, "Blue", Some(4)), (true, "Clear color", None)] {
        let out = snapshot(&ctx, &mut app);
        let split = app.pane_rects.iter().find(|(i, _)| *i == 0).unwrap().1.left();
        let pos = label(&out, "Colored folder", sidebar, split);
        frame(&ctx, &mut app, vec![Event::PointerMoved(pos)], Modifiers::NONE);
        for pressed in [true, false] {
            frame(&ctx, &mut app, vec![Event::PointerButton {
                pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE,
            }], Modifiers::NONE);
        }
        let out = snapshot(&ctx, &mut app);
        let pos = label(&out, "Folder color", false, 0.0);
        click(&ctx, &mut app, pos, Modifiers::NONE);
        let out = snapshot(&ctx, &mut app);
        let pos = label(&out, choice, false, 0.0);
        click(&ctx, &mut app, pos, Modifiers::NONE);
        let out = snapshot(&ctx, &mut app);
        assert_eq!(app.tag_color(&folder), expected.map(|n| hex(TAGS[n].1)), "sidebar={sidebar}, selected={:?}, tags={:?}", app.selection(0), app.st.tags);
        // Check actual folder fronts painted on both sides of the divider.
        let color = app.folder_color(&folder);
        for left in [true, false] {
            assert!(out.shapes.iter().any(|s| matches!(&s.shape,
                egui::epaint::Shape::Rect(r) if r.fill == color && (r.rect.center().x < split) == left)),
                "folder icon color must agree in sidebar and files");
        }
        let saved = crate::lua_config::encode(&serde_json::to_value(&app.st).unwrap());
        let restored: crate::settings::Settings = serde_json::from_value(crate::lua_config::decode(&saved).unwrap()).unwrap();
        assert_eq!(restored.tags, app.st.tags);
    }
    std::fs::remove_dir_all(root).unwrap();
}

fn key_event(key: Key, repeat: bool, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat, modifiers }
}

/// A pane on a private folder holding `keep.txt`, with the cursor on it.
fn safety_app(name: &str) -> (std::path::PathBuf, std::path::PathBuf, egui::Context, App) {
    let root = std::env::temp_dir().join(format!("fc_safety_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("keep.txt");
    std::fs::write(&file, b"keep").unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.panes[0].tab().path = root.clone();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.panes[0].view.len() != 1 {
        assert!(std::time::Instant::now() < deadline, "folder load timed out");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app.active = 0;
    app.panes[0].cursor = Some(0);
    (root, file, ctx, app)
}

#[test]
fn clicking_outside_the_rename_field_saves_the_new_name() {
    let (root, file, ctx, mut app) = safety_app("rename_click");
    let pane = app.pane_rects.iter().find(|(i, _)| *i == 0).unwrap().1;
    let first_row = pane.top() + 1.0 + TAB_H + HEADER_H + 22.0;
    let empty_space = pos2(pane.left() + 80.0, first_row + 8.5 * app.row_h());

    key(&ctx, &mut app, Key::F2, Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::Text("renamed".into())], Modifiers::NONE);
    click(&ctx, &mut app, empty_space, Modifiers::NONE);

    assert!(app.panes[0].rename.is_none());
    assert!(!file.exists());
    assert_eq!(std::fs::read(root.join("renamed.txt")).unwrap(), b"keep");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn held_keys_do_not_repeat_file_operations() {
    use crate::app::Notice;
    let (root, file, ctx, mut app) = safety_app("repeat");
    assert_eq!(app.selection(0), [file.clone()]);
    let release = |k, m| Event::Key { key: k, physical_key: None, pressed: false, repeat: false, modifiers: m };
    // egui derives `repeat` itself, from a second press with no release in between. An
    // open notice swallows the first press, which would really delete the file.
    app.notices.push(Notice::Problems { title: "Busy".into(), lines: Vec::new() });
    frame(&ctx, &mut app, vec![key_event(Key::Delete, false, Modifiers::NONE)], Modifiers::NONE);
    frame(&ctx, &mut app, vec![key_event(Key::D, false, Modifiers::COMMAND)], Modifiers::COMMAND);
    app.notices.clear();
    frame(&ctx, &mut app, vec![key_event(Key::Delete, false, Modifiers::NONE)], Modifiers::NONE);
    frame(&ctx, &mut app, vec![key_event(Key::D, false, Modifiers::COMMAND)], Modifiers::COMMAND);
    assert!(app.jobs.is_empty(), "autorepeat started an operation");
    assert_eq!(std::fs::read(&file).unwrap(), b"keep");
    // Control: a real press of the same shortcut does reach the operation.
    frame(&ctx, &mut app, vec![release(Key::D, Modifiers::COMMAND)], Modifiers::COMMAND);
    frame(&ctx, &mut app, vec![key_event(Key::D, false, Modifiers::COMMAND)], Modifiers::COMMAND);
    assert_eq!(app.jobs.len(), 1, "keyboard must be live in this test");
    // On Linux the job ends once the whole filesystem is synced, which takes a while when
    // other tests write to the same slow disk.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !app.jobs.is_empty() {
        let step = app.jobs[0].progress.lock().unwrap().current.clone();
        assert!(std::time::Instant::now() < deadline, "duplicate timed out at: {step}");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn shift_delete_asks_first_and_then_deletes_for_good() {
    use crate::app::Notice;
    let (root, file, ctx, mut app) = safety_app("forever");
    let press = |ctx: &egui::Context, app: &mut App| {
        frame(ctx, app, vec![key_event(Key::Delete, false, Modifiers::SHIFT)], Modifiers::SHIFT);
        frame(ctx, app, vec![Event::Key { key: Key::Delete, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::SHIFT }], Modifiers::SHIFT);
    };
    press(&ctx, &mut app);
    assert!(matches!(&app.notices[0], Notice::ConfirmDestroy { items } if items.len() == 1 && items[0].0 == file && items[0].1.is_empty()));
    assert!(app.jobs.is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), b"keep", "nothing happens before the answer");
    click_text(&ctx, &mut app, "Keep the files");
    assert!(app.notices.is_empty() && app.jobs.is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), b"keep");

    press(&ctx, &mut app);
    click_text(&ctx, &mut app, "Delete permanently");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !app.jobs.is_empty() {
        assert!(std::time::Instant::now() < deadline, "delete timed out");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.notices.is_empty(), "deleted without problems");
    assert!(std::fs::symlink_metadata(&file).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn plain_delete_goes_to_the_trash_without_asking() {
    use crate::app::Notice;
    use crate::ops::OpKind;
    let (root, file, ctx, mut app) = safety_app("plain");
    // Gone from disk but still listed: the real job runs and nothing lands in the real trash.
    std::fs::remove_file(&file).unwrap();
    frame(&ctx, &mut app, vec![key_event(Key::Delete, false, Modifiers::NONE)], Modifiers::NONE);
    assert!(app.jobs.first().is_none_or(|job| job.kind == OpKind::Trash));
    assert!(!app.notices.iter().any(|n| matches!(n, Notice::ConfirmDestroy { .. })));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !app.jobs.is_empty() {
        assert!(std::time::Instant::now() < deadline, "delete timed out");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn compressing_asks_for_a_name_and_selects_the_new_archive() {
    use crate::app::{Act, Dialog};
    let (root, file, ctx, mut app) = safety_app("compress");
    app.acts.push(Act::Compress(0, vec![file.clone()]));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(matches!(app.dialog, Some(Dialog::Compress { .. })));
    assert!(app.jobs.is_empty(), "nothing starts before the answer");
    click_text(&ctx, &mut app, "Compress");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !app.jobs.is_empty() {
        assert!(std::time::Instant::now() < deadline, "compress timed out");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.notices.is_empty(), "packed without problems");
    let archive = file.with_extension("zip");
    assert!(archive.is_file());
    assert!(app.panes[0].selected.contains(&archive));
    assert_eq!(std::fs::read(&file).unwrap(), b"keep", "the original stays");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn keys_cannot_confirm_a_permanent_deletion() {
    use crate::app::Notice;
    let (root, file, ctx, mut app) = safety_app("confirm");
    app.notices.push(Notice::ConfirmDestroy { items: vec![(file.clone(), "network locations have no Recycle Bin".into())] });
    for k in [Key::Enter, Key::Space, Key::Delete, Key::D] {
        frame(&ctx, &mut app, vec![key_event(k, false, Modifiers::NONE)], Modifiers::NONE);
        assert_eq!(app.notices.len(), 1, "{k:?} answered the question");
        assert!(app.jobs.is_empty(), "{k:?} started an operation");
    }
    frame(&ctx, &mut app, vec![key_event(Key::Escape, false, Modifiers::NONE)], Modifiers::NONE);
    assert!(app.notices.is_empty() && app.jobs.is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), b"keep");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn dismissing_release_notes_records_the_version() {
    let (root, _, ctx, mut app) = safety_app("release_notes");
    let marker = root.join("seen-releases").join(crate::release_notes::VERSION);
    app.notices.push(crate::app::Notice::ReleaseNotes { marker: marker.clone() });

    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert_eq!(app.notices.len(), 1);
    assert!(!marker.exists());
    let version = format!("Ferrous Commander {} · {}", crate::release_notes::VERSION, crate::release_notes::CHANNEL);
    assert!(painted_text(&ctx, &mut app, &version).is_some());
    if let Some(line) = crate::release_notes::NOTES.lines().next() {
        let change = line.strip_prefix("- ").unwrap_or(line);
        assert!(painted_text(&ctx, &mut app, &format!("• {change}")).is_some());
    }

    click_text(&ctx, &mut app, "Got it");
    assert!(app.notices.is_empty());
    assert!(marker.is_file());
    std::fs::remove_file(marker).unwrap();
    std::fs::remove_dir(root.join("seen-releases")).unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn window_stays_open_until_operations_stop() {
    use crate::app::Notice;
    use crate::ops::{Job, OpKind, Progress};
    use egui::{ViewportCommand, ViewportEvent, ViewportId};
    use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
    let (root, _, ctx, mut app) = safety_app("close");
    let commands = |ctx: &egui::Context, app: &mut App, close: bool| {
        let mut input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))), ..Default::default() };
        if close { input.viewports.get_mut(&ViewportId::ROOT).unwrap().events.push(ViewportEvent::Close); }
        let mut out = ctx.run_ui(input, |ui| app.draw(ui));
        out.textures_delta.clear();
        out.viewport_output[&ViewportId::ROOT].commands.clone()
    };
    assert!(!commands(&ctx, &mut app, true).contains(&ViewportCommand::CancelClose), "nothing running, close freely");
    let progress = Arc::new(Mutex::new(Progress { total_items: 1, ..Default::default() }));
    let cancel = Arc::new(AtomicBool::new(false));
    app.jobs.push(Job { kind: OpKind::Move, dest: None, progress: progress.clone(), cancel: cancel.clone() });
    assert!(commands(&ctx, &mut app, true).contains(&ViewportCommand::CancelClose));
    assert!(matches!(app.notices[0], Notice::ConfirmClose));
    assert!(commands(&ctx, &mut app, true).contains(&ViewportCommand::CancelClose));
    assert_eq!(app.notices.len(), 1, "one question, however often the user clicks X");
    // What "Cancel operations and close" does, up to the worker reporting back.
    app.notices.clear();
    app.closing = true;
    cancel.store(true, Ordering::Relaxed);
    assert!(!commands(&ctx, &mut app, false).contains(&ViewportCommand::Close), "worker is still running");
    progress.lock().unwrap().finished = true;
    progress.lock().unwrap().errors.push("Cancelled".into());
    assert!(commands(&ctx, &mut app, false).contains(&ViewportCommand::Close), "closes once the worker has stopped");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn failures_stay_on_screen_until_acknowledged() {
    use crate::app::Notice;
    use crate::ops::{Job, OpKind, Progress};
    use std::sync::{Arc, Mutex, atomic::AtomicBool};
    let (root, _, ctx, mut app) = safety_app("problems");
    let progress = Progress { finished: true, total_items: 1, errors: vec!["data.bin: Disk full".into()], ..Default::default() };
    app.jobs.push(Job { kind: OpKind::Copy, dest: None, progress: Arc::new(Mutex::new(progress)), cancel: Arc::new(AtomicBool::new(false)) });
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(matches!(&app.notices[0], Notice::Problems { lines, .. } if lines[0].contains("Disk full")));
    std::fs::remove_dir_all(root).unwrap();
}

/// FERROUS_FS_TARGETS="/run/media/$USER/STICK" cargo test real_drive_asks -- --ignored
#[test]
#[ignore = "Writes to the mounted filesystems named in FERROUS_FS_TARGETS"]
#[cfg(target_os = "linux")]
fn real_drive_asks_before_running_and_starts_nothing_when_refused() {
    use crate::app::Notice;
    let targets = std::env::var("FERROUS_FS_TARGETS").expect("FERROUS_FS_TARGETS");
    let (root, _, ctx, mut app) = safety_app("usb_run");
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap();
    for local in [root.join("start.sh"), home.join("start.sh"), "/usr/bin/sh".into()] {
        assert_eq!(crate::drives::foreign_place(&local), None, "{local:?}: local programs stay one key press away");
    }
    for target in targets.split(':') {
        let dir = std::path::Path::new(target).join(format!("fc_run_test_{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let marker = root.join("it ran");
        for name in ["start.sh", "START.BAT", "Install.desktop"] {
            let file = dir.join(name);
            std::fs::write(&file, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
            app.open(0, file.clone());
            app.open(0, file.clone());
            assert_eq!(app.notices.len(), 1, "one question, however often it is opened");
            assert!(matches!(&app.notices[0], Notice::ConfirmRun { path, place, .. } if *path == file && place.contains("removable")));
            click_text(&ctx, &mut app, "Keep closed");
            assert!(app.notices.is_empty());
        }
        // A harmless name proves nothing: the system follows links and reads contents.
        let program = dir.join("photo.jpg");
        std::fs::copy("/usr/bin/true", &program).unwrap();
        app.open(0, program);
        assert!(matches!(&app.notices[0], Notice::ConfirmRun { link: None, .. }));
        click_text(&ctx, &mut app, "Keep closed");
        std::fs::write(dir.join("payload.jar"), "stub").unwrap();
        let link = dir.join("notes.txt");
        // FAT and exFAT have no links.
        if std::os::unix::fs::symlink("payload.jar", &link).is_ok() {
            app.open(0, link);
            assert!(matches!(&app.notices[0], Notice::ConfirmRun { link: Some(target), .. } if target == "payload.jar"));
            click_text(&ctx, &mut app, "Keep closed");
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!marker.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn show_in_folder_opens_a_tab_with_the_file_selected_and_reuses_it() {
    let (root, file, ctx, mut app) = safety_app("show_in_folder");
    let downloads = root.join("Downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    let tabs = app.panes[0].tabs.len();
    app.show_in_folder(downloads.clone(), vec![], false);
    assert_eq!(app.panes[0].tabs.len(), tabs + 1);
    assert_eq!(app.panes[0].path(), downloads.as_path());
    let wait = |app: &mut App, done: &dyn Fn(&App) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !done(app) {
            assert!(std::time::Instant::now() < deadline, "timed out");
            frame(&ctx, app, vec![], Modifiers::NONE);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    wait(&mut app, &|app| app.cache.get(&downloads).is_some_and(|l| l.generation > 0));

    // A file downloaded after the folder was read is still found and selected.
    let pdf = downloads.join("faktura.pdf");
    std::fs::write(&pdf, "pdf").unwrap();
    app.show_in_folder(downloads.clone(), vec![pdf.clone()], false);
    assert_eq!(app.panes[0].tabs.len(), tabs + 1, "the open tab is reused");
    wait(&mut app, &|app| app.panes[0].cursor_path.as_ref() == Some(&pdf));
    assert!(app.panes[0].selected.contains(&pdf) && app.panes[0].selected.len() == 1);

    // From another tab, it switches back instead of opening another.
    app.show_in_folder(root.clone(), vec![file.clone()], false);
    assert_eq!(app.panes[0].path(), root.as_path());
    app.show_in_folder(downloads.clone(), vec![], false);
    assert_eq!(app.panes[0].path(), downloads.as_path());
    assert_eq!(app.panes[0].tabs.iter().filter(|t| t.path == downloads).count(), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_device_not_mounted_yet_is_connected_before_a_panel_opens_it() {
    use crate::app::{Connecting, DriveInfo, Notice};
    let (root, _, ctx, mut app) = safety_app("connect");
    let guess = root.join("mtp:host=Maker_Reader");
    let device = DriveInfo { path: guess.clone(), name: "Reader".into(), label: "Phone or e-reader (MTP)".into(), total: 0, free: 0,
        network: false, remote: String::new(), eject: None, mount: Some("mtp://ferrous_test_no_such_device/".into()) };
    app.drives.push(device.clone());

    // The folder does not exist yet: the panel waits for the device instead of failing.
    app.navigate(0, guess.join("Books"), None);
    assert_eq!(app.panes[0].path(), root.as_path());
    assert_eq!(app.connecting.len(), 1);
    app.navigate(0, guess.clone(), None);
    assert_eq!(app.connecting.len(), 1, "a second click does not mount it twice");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !app.connecting.is_empty() {
        assert!(std::time::Instant::now() < deadline, "connecting timed out");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(matches!(&app.notices[0], Notice::Problems { title, lines } if title == "Reader could not be opened" && lines[1].contains("Calibre")),
        "{:?}", app.notices.first().map(|n| std::mem::discriminant(n)));
    assert_eq!(app.panes[0].path(), root.as_path());
    app.notices.clear();

    // Mounted: GVfs named the folder differently, and the panel opens the right one.
    let real = root.join("real");
    std::fs::create_dir_all(real.join("Books")).unwrap();
    app.drives.retain(|d| d.path != guess);
    app.drives.push(device);
    let connecting = Connecting { pane: 0, from: root.clone(), to: guess.join("Books"), select: None, device: guess.clone(), name: "Reader".into() };
    app.connecting.push((connecting, crate::background::Task::done(Ok(real.clone()))));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert_eq!(app.panes[0].path(), real.join("Books").as_path());
    let listed = app.drives.iter().find(|d| d.name == "Reader").unwrap();
    assert!(listed.path == real && listed.mount.is_none(), "{listed:?}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn eject_waits_for_running_operations_and_tabs_leave_a_drive_that_went() {
    use crate::app::{DriveInfo, Notice};
    use crate::ops::{Job, OpKind, Progress};
    use std::sync::{Arc, Mutex, atomic::AtomicBool};
    let (root, _, ctx, mut app) = safety_app("eject");
    let drive = DriveInfo { path: root.clone(), name: "Stick".into(), label: String::new(), total: 0, free: 0,
        network: false, remote: String::new(), eject: Some("/dev/ferrous-test-no-such-device".into()), mount: None };

    app.jobs.push(Job { kind: OpKind::Copy, dest: None, progress: Arc::new(Mutex::new(Progress::default())), cancel: Arc::new(AtomicBool::new(false)) });
    app.eject(&drive);
    assert!(app.ejecting.is_empty(), "nothing starts while files are moving");
    assert!(matches!(&app.notices[0], Notice::Problems { lines, .. } if lines[0].contains("still running")));
    app.notices.clear();
    app.jobs.clear();

    // A failure keeps the tab and says why. udisks refuses a device that does not exist.
    app.eject(&drive);
    assert_eq!(app.ejecting.len(), 1);
    app.eject(&drive);
    assert_eq!(app.ejecting.len(), 1, "a second click does not start a second eject");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !app.ejecting.is_empty() {
        assert!(std::time::Instant::now() < deadline, "eject timed out");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(matches!(&app.notices[0], Notice::Problems { title, .. } if title.contains("not ejected")));
    assert_eq!(app.panes[0].path(), root.as_path());
    app.notices.clear();

    let done = crate::background::Task::done(Ok("It is safe to remove the drive".to_string()));
    app.ejecting.push(((root.clone(), "Stick".into()), done));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(crate::app::is_computer(app.panes[0].path()), "the tab left the drive");
    assert!(app.notices.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

/// Ejects the drive for real, so it has to be plugged in again afterwards.
/// FERROUS_FS_TARGETS="/run/media/$USER/STICK" cargo test real_drive_ejects -- --ignored --nocapture
#[test]
#[ignore = "Unmounts and powers off the drive named in FERROUS_FS_TARGETS"]
#[cfg(target_os = "linux")]
fn real_drive_ejects_only_when_nothing_uses_it() {
    let target = std::path::PathBuf::from(std::env::var("FERROUS_FS_TARGETS").expect("FERROUS_FS_TARGETS"));
    let drive = crate::drives::list().into_iter().find(|d| d.path == target).expect("drive is listed");
    let id = drive.eject.clone().expect("a USB drive offers Eject");
    // Unwritten data has to survive too, so this leaves some behind.
    let file = target.join("fc-eject-test.txt");
    std::fs::write(&file, "still here after replugging").unwrap();
    let held = std::fs::File::open(&file).unwrap();
    let busy = crate::drives::eject(&target, &id);
    eprintln!("while in use: {busy:?}");
    assert!(busy.unwrap_err().contains("in use"));
    assert!(file.exists(), "a refused eject leaves the drive mounted");
    drop(held);
    let done = crate::drives::eject(&target, &id);
    eprintln!("when free: {done:?}");
    assert!(done.unwrap().contains("safe to remove"));
    assert!(!file.exists() && !crate::drives::list().iter().any(|d| d.path == target));
}

/// Click the painted text `label`, wherever the layout put it.
fn click_text(ctx: &egui::Context, app: &mut App, label: &str) {
    let mut found = None;
    for _ in 0..3 { // Windows first perform an invisible sizing pass.
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| app.draw(ui));
        out.textures_delta.clear();
        found = out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(t) if t.galley.job.text == label => Some(Rect::from_min_size(t.pos, t.galley.size()).center()),
            _ => None,
        });
    }
    click(ctx, app, found.unwrap_or_else(|| panic!("{label:?} is not on screen")), Modifiers::NONE);
}

#[test]
fn notice_buttons_do_what_they_say() {
    use crate::app::Notice;
    use crate::ops::{Job, OpKind, Progress};
    use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
    let (root, file, ctx, mut app) = safety_app("buttons");
    let confirm = |path: &std::path::Path| Notice::ConfirmDestroy { items: vec![(path.to_path_buf(), "network locations have no Recycle Bin".into())] };

    app.notices.push(confirm(&file));
    click_text(&ctx, &mut app, "Keep the files");
    assert!(app.notices.is_empty() && app.jobs.is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), b"keep");

    // A name that does not exist: the whole path runs, and nothing can really be lost.
    app.notices.push(confirm(&root.join("already-gone.txt")));
    click_text(&ctx, &mut app, "Delete permanently");
    // Failing on a missing name can take less than the click's own frame. The error below
    // proves the job ran either way.
    assert!(app.jobs.first().is_none_or(|job| job.kind == OpKind::Destroy));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !app.jobs.is_empty() {
        assert!(std::time::Instant::now() < deadline, "delete timed out");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(matches!(&app.notices[0], Notice::Problems { lines, .. } if lines[0].contains("already-gone.txt")));
    click_text(&ctx, &mut app, "Close");
    assert!(app.notices.is_empty());

    // Running a name that does not exist starts nothing, whatever the launcher does.
    let run = || Notice::ConfirmRun { path: root.join("missing-setup.exe"), place: "a removable drive", link: None };
    app.notices.push(run());
    click_text(&ctx, &mut app, "Keep closed");
    assert!(app.notices.is_empty());
    app.notices.push(run());
    frame(&ctx, &mut app, vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }], Modifiers::NONE);
    assert_eq!(app.notices.len(), 1, "Enter never confirms");
    click_text(&ctx, &mut app, "Run");
    assert!(app.notices.is_empty());

    let job = Job { kind: OpKind::Move, dest: None, progress: Arc::new(Mutex::new(Progress::default())), cancel: Arc::new(AtomicBool::new(false)) };
    let cancel = job.cancel.clone();
    app.jobs.push(job);
    app.notices.push(Notice::ConfirmClose);
    click_text(&ctx, &mut app, "Keep working");
    assert!(!app.closing && !cancel.load(Ordering::Relaxed));
    app.notices.push(Notice::ConfirmClose);
    click_text(&ctx, &mut app, "Cancel operations and close");
    assert!(app.closing && cancel.load(Ordering::Relaxed));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn archives_unpack_by_double_click_and_from_the_menu() {
    use crate::ops::OpKind;
    let (root, _, ctx, mut app) = safety_app("archives");
    let archive = root.join("pack.zip");
    std::fs::write(&archive, include_bytes!("testdata/sample.zip")).unwrap();
    app.reload_all();
    let wait_for = |ctx: &egui::Context, app: &mut App, what: &str, done: &dyn Fn(&App) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !done(app) {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
            frame(ctx, app, vec![], Modifiers::NONE);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    wait_for(&ctx, &mut app, "the archive to be listed", &|app| app.panes[0].view.len() == 2);
    let row = |ctx: &egui::Context, app: &mut App| {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| app.draw(ui));
        out.textures_delta.clear();
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(t) if t.galley.job.text == "pack.zip" => Some(Rect::from_min_size(t.pos, t.galley.size()).center()),
            _ => None,
        }).expect("the archive's row is painted")
    };

    let pos = row(&ctx, &mut app);
    click(&ctx, &mut app, pos, Modifiers::NONE);
    click(&ctx, &mut app, pos, Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(app.jobs.first().is_none_or(|job| job.kind == OpKind::Extract));
    wait_for(&ctx, &mut app, "the double click", &|app| app.jobs.is_empty());
    let first = root.join("pack");
    assert_eq!(std::fs::read(first.join("top.txt")).unwrap(), b"top\n");
    assert!(app.notices.is_empty());
    assert_eq!(app.panes[0].selected.iter().collect::<Vec<_>>(), [&first], "what arrived is selected");

    // Let the earlier click expire, so the right click stands alone.
    std::thread::sleep(std::time::Duration::from_millis(600));
    wait_for(&ctx, &mut app, "the new folder to be listed", &|app| app.panes[0].view.len() == 3);
    let pos = row(&ctx, &mut app);
    frame(&ctx, &mut app, vec![Event::PointerMoved(pos)], Modifiers::NONE);
    for pressed in [true, false] {
        frame(&ctx, &mut app, vec![Event::PointerButton {
            pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE,
        }], Modifiers::NONE);
    }
    click_text(&ctx, &mut app, "Extract here");
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    wait_for(&ctx, &mut app, "the menu's extraction", &|app| app.jobs.is_empty());
    assert_eq!(std::fs::read(root.join("pack - Copy").join("top.txt")).unwrap(), b"top\n");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn locked_archives_ask_again_until_the_password_fits() {
    use crate::app::Dialog;
    let (root, _, ctx, mut app) = safety_app("password");
    let archive = root.join("locked.7z");
    std::fs::write(&archive, include_bytes!("testdata/locked-p.7z")).unwrap();
    let settle = |ctx: &egui::Context, app: &mut App, what: &str, done: &dyn Fn(&App) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !done(app) {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
            frame(ctx, app, vec![], Modifiers::NONE);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let asked = |app: &App, expected: bool| matches!(&app.dialog, Some(Dialog::Password { wrong, .. }) if *wrong == expected);
    app.open(0, archive);
    settle(&ctx, &mut app, "the first question", &|app| asked(app, false));
    assert!(app.notices.is_empty(), "a locked archive is not a failure");

    let answer = |ctx: &egui::Context, app: &mut App, password: &str| {
        if let Some(Dialog::Password { name, .. }) = &mut app.dialog { *name = password.into(); }
        click_text(ctx, app, "Extract");
    };
    answer(&ctx, &mut app, "not it");
    settle(&ctx, &mut app, "the second question", &|app| asked(app, true));
    assert!(!root.join("in").exists());

    answer(&ctx, &mut app, "secret");
    settle(&ctx, &mut app, "the extraction", &|app| app.dialog.is_none() && app.jobs.is_empty());
    assert_eq!(std::fs::read(root.join("in/d/a.txt")).unwrap(), b"hello\n");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn space_opens_the_preview_arrows_change_its_file_and_escape_closes_it() {
    let (root, file, ctx, mut app) = safety_app("preview_keys");
    std::fs::write(root.join("second.txt"), b"two").unwrap();
    app.request_folder(&root, true);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.panes[0].view.len() != 2 {
        assert!(std::time::Instant::now() < deadline, "folder load timed out");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app.panes[0].cursor = Some(0);
    frame(&ctx, &mut app, vec![Event::Text(" ".into())], Modifiers::NONE);
    assert!(app.preview_window);
    assert_eq!(app.preview.path.as_ref(), Some(&file));
    key(&ctx, &mut app, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(app.preview.path.as_ref(), Some(&root.join("second.txt")));
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(!app.preview_window);
    assert!(app.quick.is_none());
    frame(&ctx, &mut app, vec![Event::Text(" ".into())], Modifiers::NONE);
    assert!(app.preview_window, "a preview closed from the list opens again at once");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn music_goes_on_while_its_file_is_on_show_and_ends_when_the_cursor_leaves_it() {
    use crate::preview::sound::State;
    let (root, _, ctx, mut app) = safety_app("music");
    let song = root.join("a song.mp3");
    std::fs::write(&song, b"only the name matters here").unwrap();
    app.request_folder(&root, true);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.panes[0].view.len() != 2 {
        assert!(std::time::Instant::now() < deadline, "folder load timed out");
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app.st.show_preview = true;
    // One panel, so that it is wide enough for the pane at its right.
    while app.panes.len() > 1 { app.close_panel(app.panes.len() - 1); }
    app.active = 0;
    app.panes[0].cursor = Some(0);
    assert_eq!(app.cursor_entry(0).map(|e| e.path.clone()), Some(song.clone()));
    app.panes[0].cursor = Some(0);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert_eq!(app.sound.status().state, State::Playing, "preview starts automatically");
    app.sound.toggle(&song, &ctx);
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.sound.status().state, State::Paused, "manual pause survives redraws");
    app.sound.toggle(&song, &ctx);
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.sound.status().state, State::Playing, "the pane shows the file");
    key(&ctx, &mut app, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(app.sound.status().state, State::Idle, "another file is on show");
    app.panes[0].cursor = Some(0);
    app.st.show_preview = false;
    app.sound.toggle(&song, &ctx);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert_eq!(app.sound.status().state, State::Idle, "no pane and no window: nothing shows the file");
    frame(&ctx, &mut app, vec![Event::Text(" ".into())], Modifiers::NONE);
    assert!(app.preview_window);
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.sound.status().state, State::Playing, "the preview window shows it");
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert_eq!(app.sound.status().state, State::Idle, "closing the preview ends the music");
    std::fs::remove_dir_all(root).unwrap();
}

/// Where the painted text `label` is, after the windows have settled.
fn text_rect(ctx: &egui::Context, app: &mut App, label: &str) -> Rect {
    let mut found = None;
    for _ in 0..3 {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| app.draw(ui));
        out.textures_delta.clear();
        found = out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(t) if t.galley.job.text == label => Some(Rect::from_min_size(t.pos, t.galley.size())),
            _ => None,
        });
    }
    found.unwrap_or_else(|| panic!("{label:?} is not on screen"))
}

#[test]
fn window_title_bar_closes_it_and_stays_while_the_content_scrolls() {
    let (root, _file, ctx, mut app) = safety_app("chrome");
    app.settings_open = true;
    let (title, heading) = (text_rect(&ctx, &mut app, "Settings"), text_rect(&ctx, &mut app, "Files & folders"));
    let inside = pos2(title.center().x, title.center().y + 200.0);
    frame(&ctx, &mut app, vec![Event::PointerMoved(inside)], Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -40.0),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    }], Modifiers::NONE);
    for _ in 0..30 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(text_rect(&ctx, &mut app, "Settings").min.y, title.min.y, "the title bar must not scroll");
    assert!(text_rect(&ctx, &mut app, "Files & folders").min.y < heading.min.y, "the content must scroll");

    let window = ctx.memory(|m| m.area_rect(egui::Id::unique("settings_panel_v2"))).unwrap();
    click(&ctx, &mut app, pos2(window.max.x - 23.0, title.center().y), Modifiers::NONE);
    assert!(!app.settings_open, "the X closes the window");
    std::fs::remove_dir_all(root).unwrap();
}

/// Whether this exact text is painted, and not clipped away, in the next frame.
fn paints_text(ctx: &egui::Context, app: &mut App, wanted: &str) -> bool {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| app.draw(ui));
    output.textures_delta.clear();
    output.shapes.iter().any(|s| matches!(&s.shape, egui::epaint::Shape::Text(t) if t.galley.job.text == wanted
        && s.clip_rect.contains(Rect::from_min_size(t.pos, t.galley.size()).center())))
}

/// Whether this exact text is painted in the next frame, even where its field clips it.
fn paints_text_clipped_or_not(ctx: &egui::Context, app: &mut App, wanted: &str) -> bool {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| app.draw(ui));
    output.textures_delta.clear();
    output.shapes.iter().any(|s| matches!(&s.shape, egui::epaint::Shape::Text(t) if t.galley.job.text == wanted))
}

/// Waits for a suggestion that a long temporary path may push past the end of its field.
fn wait_for_suggestion(ctx: &egui::Context, app: &mut App, wanted: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !paints_text_clipped_or_not(ctx, app, wanted) {
        assert!(std::time::Instant::now() < deadline, "{wanted} was never offered");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn wait_for_text(ctx: &egui::Context, app: &mut App, wanted: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !paints_text(ctx, app, wanted) {
        assert!(std::time::Instant::now() < deadline, "{wanted} was never painted");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Where the strip of panel `strip` drew its tab at `slot`.
fn tab_rect(app: &App, strip: usize, slot: usize) -> Rect {
    app.tab_rects.iter().filter(|(shown, ..)| *shown == strip).nth(slot).unwrap_or_else(|| panic!("no tab {slot} in the strip of panel {strip}")).3
}

/// egui lets a field keep Tab only once it has held the focus for a frame.
fn open_path_edit(ctx: &egui::Context, app: &mut App, text: String) {
    app.panes[0].path_edit = Some(text);
    for _ in 0..3 { frame(ctx, app, vec![], Modifiers::NONE); }
}

#[test]
fn the_path_field_completes_folders_in_its_own_line() {
    let root = std::env::temp_dir().join(format!("fc_path_completion_{}", std::process::id()));
    std::fs::create_dir_all(root.join("Documents/notes")).unwrap();
    let sep = std::path::MAIN_SEPARATOR;
    let typed = |rest: &str| format!("{}{sep}{rest}", root.display());
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.st.show_hidden = false;
    // A temporary folder can be a long path, and a suggestion past the field's end is not seen.
    while app.panes.len() > 1 { app.close_panel(app.panes.len() - 1); }
    app.panes[0].tab().path = root.clone();
    app.active = 0;
    frame(&ctx, &mut app, vec![], Modifiers::NONE);

    // Tab and Right take the suggestion and the next level is offered.
    open_path_edit(&ctx, &mut app, typed("doc"));
    wait_for_text(&ctx, &mut app, &format!("uments{sep}"));
    key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
    assert_eq!(app.panes[0].path_edit, Some(typed(&format!("Documents{sep}"))));
    wait_for_text(&ctx, &mut app, &format!("notes{sep}"));
    key(&ctx, &mut app, Key::ArrowRight, Modifiers::NONE);
    let deepest = typed(&format!("Documents{sep}notes{sep}"));
    assert_eq!(app.panes[0].path_edit, Some(deepest.clone()));

    // With nothing left to suggest, Tab leaves the edit alone.
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
    assert_eq!(app.panes[0].path_edit, Some(deepest));
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert_eq!(app.panes[0].path_edit, None);

    // Away from the end of the text there is no suggestion, and Right only moves.
    open_path_edit(&ctx, &mut app, typed("Doc"));
    wait_for_text(&ctx, &mut app, &format!("uments{sep}"));
    key(&ctx, &mut app, Key::Home, Modifiers::NONE);
    assert!(!paints_text(&ctx, &mut app, &format!("uments{sep}")));
    key(&ctx, &mut app, Key::ArrowRight, Modifiers::NONE);
    assert_eq!(app.panes[0].path_edit, Some(typed("Doc")));
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);

    // Enter goes where the line says, and the path keeps no trailing separator.
    open_path_edit(&ctx, &mut app, typed("Doc"));
    wait_for_text(&ctx, &mut app, &format!("uments{sep}"));
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.panes[0].path().as_os_str(), root.join("Documents").as_os_str());
    std::fs::remove_dir_all(root).unwrap();
}

/// Where this exact text is painted highest up inside a panel.
fn painted_at(ctx: &egui::Context, app: &mut App, wanted: &str, pane: Rect) -> Pos2 {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| app.draw(ui));
    output.textures_delta.clear();
    output.shapes.iter().filter_map(|s| match &s.shape {
        egui::epaint::Shape::Text(t) if t.galley.job.text == wanted => {
            Some(Rect::from_min_size(t.pos, t.galley.size()).center())
        }
        _ => None,
    }).filter(|p| pane.contains(*p)).min_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap_or_else(|| panic!("{wanted} is not painted"))
}

#[test]
fn a_hidden_sidebar_section_leaves_no_extra_gap() {
    use crate::app::DropTarget;
    use crate::settings::{FavGroup, SidebarSection};
    let root = std::env::temp_dir().join(format!("fc_sidebar_gap_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.st.favorites = vec![FavGroup::new("One", vec![root.clone()]), FavGroup::new("Two", vec![root.clone()])];
    app.st.show_history = false;
    app.st.sidebar_order = vec![SidebarSection::Favorite(0), SidebarSection::History,
        SidebarSection::Favorite(1), SidebarSection::Drives, SidebarSection::Cloud];
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let cards: Vec<Rect> = app.drop_zones.iter()
        .filter_map(|(r, t)| matches!(t, DropTarget::Favorites { .. }).then_some(*r)).collect();
    assert_eq!(cards.len(), 2);
    let pane = app.pane_rects.iter().map(|(_, r)| r.min.x).fold(f32::INFINITY, f32::min);
    assert_eq!(cards[1].min.y - cards[0].max.y, pane - cards[0].max.x, "the gap beside the sidebar is the reference");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_sidebar_moves_to_the_right_with_the_same_gaps_and_hides_by_shortcut() {
    use crate::app::DropTarget;
    use crate::settings::{FavGroup, SidebarSection};
    let root = std::env::temp_dir().join(format!("fc_sidebar_right_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.st.favorites = vec![FavGroup::new("One", vec![root.clone()]), FavGroup::new("Two", vec![root.clone()])];
    app.st.sidebar_order = vec![SidebarSection::Favorite(0), SidebarSection::Favorite(1)];
    app.st.sidebar_right = true;
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let cards: Vec<Rect> = app.drop_zones.iter()
        .filter_map(|(r, t)| matches!(t, DropTarget::Favorites { .. }).then_some(*r)).collect();
    assert_eq!(cards.len(), 2);
    let panes_right = app.pane_rects.iter().map(|(_, r)| r.max.x).fold(f32::NEG_INFINITY, f32::max);
    let panes_left = app.pane_rects.iter().map(|(_, r)| r.min.x).fold(f32::INFINITY, f32::min);
    assert!(cards[0].min.x > panes_right, "the sidebar is right of the file panels");
    assert_eq!(cards[0].min.x - panes_right, cards[1].min.y - cards[0].max.y, "the same gap as between the cards");
    assert_eq!(panes_left, f32::from(crate::ui::SIDEBAR_GAP), "the window's left edge keeps the outer gap");

    key(&ctx, &mut app, Key::B, Modifiers::COMMAND | Modifiers::SHIFT);
    assert!(!app.st.show_sidebar, "Ctrl+Shift+B hides it");
    for _ in 0..2 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(!app.drop_zones.iter().any(|(_, t)| matches!(t, DropTarget::Favorites { .. })));
    key(&ctx, &mut app, Key::B, Modifiers::COMMAND | Modifiers::SHIFT);
    assert!(app.st.show_sidebar, "and brings it back");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn closing_a_panel_closes_a_dialog_that_could_point_at_it() {
    let (ctx, mut app, root) = neovim_app("close_panel");
    app.open_panel(0, None);
    let last = app.panes.len() - 1;
    app.dialog = Some(crate::app::Dialog::NewFolder { pane: last, name: String::new(), focus: true });
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    app.close_panel(last);
    assert!(app.dialog.is_none());
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_rename_survives_a_refresh_and_ends_when_its_row_leaves_the_view() {
    let (ctx, mut app, root) = neovim_app("rename_view");
    let start = |app: &mut App, row: usize| {
        let e = app.entry_at(0, row).unwrap().clone();
        app.panes[0].rename = Some((e.path.clone(), e.name().to_string()));
        app.panes[0].rename_focus = true;
    };
    start(&mut app, 0);
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let focused = ctx.memory(|m| m.focused());
    assert_eq!(focused, Some(egui::Id::unique(("rename_field", 0))));

    // A new first row moves the one being renamed.
    std::fs::create_dir(root.join("aaa")).unwrap();
    app.acts.push(crate::app::Act::Refresh);
    wait_for_rows(&ctx, &mut app, 31);
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(app.panes[0].rename.is_some());
    assert_eq!(ctx.memory(|m| m.focused()), focused, "the field keeps the keyboard");

    app.panes[0].scroll_to = Some(30);
    for _ in 0..5 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(app.panes[0].rename.is_none(), "keys must not reach the files through a hidden field");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn moving_a_group_skips_sections_that_are_hidden() {
    use crate::settings::{FavGroup, SidebarSection::*};
    let root = std::env::temp_dir().join(format!("fc_group_move_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.st.favorites = vec![FavGroup::new("One", vec![root.clone()])];
    app.st.show_cloud = false;
    app.st.show_history = false;
    app.st.sidebar_order = vec![Drives, Cloud, Favorite(0), History, Layouts];
    app.acts.push(crate::app::Act::MoveGroup(0, -1));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert_eq!(app.st.sidebar_order, [Favorite(0), Cloud, Drives, History, Layouts]);
    app.acts.push(crate::app::Act::MoveGroup(0, -1));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert_eq!(app.st.sidebar_order, [Favorite(0), Cloud, Drives, History, Layouts], "already first on screen");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn deleting_with_the_mouse_asks_first_and_can_be_declined() {
    let (ctx, mut app, root) = neovim_app("ask_trash");
    let row = app.entry_at(0, 0).unwrap().path.clone();
    app.panes[0].cursor = Some(0);
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    app.acts.push(crate::app::Act::AskTrash(0));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(matches!(&app.notices[0], crate::app::Notice::ConfirmTrash { items } if items == std::slice::from_ref(&row)));
    assert!(app.jobs.is_empty(), "nothing moves before the answer");
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert_eq!(app.notices.len(), 1, "Enter never confirms");
    click_button(&ctx, &mut app, "Keep the files");
    assert!(app.notices.is_empty() && app.jobs.is_empty());
    assert!(row.is_dir());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn text_stays_put_when_it_becomes_editable() {
    use crate::app::Tab;
    let root = std::env::temp_dir().join(format!("fc_in_place_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("notes.txt");
    std::fs::write(&file, "x").unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.panes[0].tabs = vec![Tab::new(root.clone())];
    app.panes[0].active = 0;
    wait_for_rows(&ctx, &mut app, 1);
    let pane = app.pane_rects.iter().find(|(k, _)| *k == 0).unwrap().1;
    let near = |a: Pos2, b: Pos2| (a - b).length() <= 1.0;

    let name = painted_at(&ctx, &mut app, "notes.txt", pane);
    app.panes[0].rename = Some((file, "notes.txt".into()));
    app.panes[0].rename_focus = true;
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let editing = painted_at(&ctx, &mut app, "notes.txt", pane);
    assert!(near(name, editing), "the name moved from {name:?} to {editing:?}");
    let chosen = egui::TextEdit::load_state(&ctx, egui::Id::unique(("rename_field", 0))).unwrap().cursor.char_range().unwrap();
    assert_eq!((chosen.secondary.index.0, chosen.primary.index.0), (0, 5), "the name is selected, not the extension");
    app.panes[0].rename = None;

    // The tab above carries the same folder name.
    let below_tabs = Rect::from_min_max(pane.min + vec2(0.0, 30.0), pane.max);
    let crumb = painted_at(&ctx, &mut app, &root.file_name().unwrap().to_string_lossy(), below_tabs);
    let typed = root.display().to_string();
    open_path_edit(&ctx, &mut app, typed.clone());
    let field = painted_at(&ctx, &mut app, &typed, pane);
    assert!((crumb.y - field.y).abs() <= 1.0, "the path moved from {} to {}", crumb.y, field.y);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn tabs_and_path_pieces_become_shortcuts_without_moving_anything() {
    use crate::app::{DropTarget, Tab};
    use crate::settings::{FavGroup, SidebarSection};
    let root = std::env::temp_dir().join(format!("fc_crumb_drag_{}", std::process::id()));
    let (one, two, kept) = (root.join("one"), root.join("one/two"), root.join("kept"));
    std::fs::create_dir_all(&two).unwrap();
    std::fs::create_dir_all(&kept).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.st.favorites = vec![FavGroup::new("Beloved", vec![kept.clone()])];
    app.st.sidebar_order = vec![SidebarSection::Favorite(0), SidebarSection::Drives,
        SidebarSection::Cloud, SidebarSection::History];
    assert!(app.panes.len() >= 2);
    app.panes[0].tabs = vec![Tab::new(two.clone())];
    app.panes[0].active = 0;
    app.panes[1].tabs = vec![Tab::new(root.clone())];
    app.panes[1].active = 0;
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let pane = |app: &App, id| app.pane_rects.iter().find(|(k, _)| *k == id).unwrap().1;
    let card = |app: &App| app.drop_zones.iter().find_map(|(r, t)| matches!(t, DropTarget::Favorites { .. }).then_some(*r)).unwrap();
    let h = app.row_h() + 1.0;
    let row_top = |card: Rect| card.max.y - 6.0 - h - 1.0;

    // A tab lands above the shortcut and stays open.
    let c = card(&app);
    let (a, tabs) = (pane(&app, 0), app.panes.len());
    drag_mouse(&ctx, &mut app, pos2(a.min.x + 50.0, a.min.y + 16.0), pos2(c.min.x + 40.0, row_top(c) + 1.0));
    assert_eq!(app.st.favorites[0].paths, [two.clone(), kept.clone()]);
    assert_eq!((app.panes.len(), app.panes[0].tabs.len()), (tabs, 1), "the tab is not moved or closed");
    assert!(!egui::DragAndDrop::has_any_payload(&ctx));

    // A path piece lands below the last shortcut.
    let piece = painted_at(&ctx, &mut app, "one", a);
    let c = card(&app);
    drag_mouse(&ctx, &mut app, piece, pos2(c.min.x + 40.0, c.max.y - 8.0));
    assert_eq!(app.st.favorites[0].paths, [two.clone(), kept.clone(), one.clone()]);

    // Over another panel it opens a tab, and over its own list nothing happens.
    let piece = painted_at(&ctx, &mut app, "one", a);
    let other = pane(&app, 1).center();
    drag_mouse(&ctx, &mut app, piece, other);
    assert_eq!(app.panes[1].path(), one.as_path());
    assert_eq!(app.panes[1].tabs.len(), 2);
    let piece = painted_at(&ctx, &mut app, "one", a);
    drag_mouse(&ctx, &mut app, piece, a.center());
    assert_eq!(app.panes[0].tabs.len(), 1, "a drop on its own list opens nothing");
    assert!(app.jobs.is_empty(), "no file operation starts");
    assert!(two.is_dir() && kept.is_dir(), "folders stay where they are");

    // "This PC" is no folder, so it cannot be dragged. A long path would leave it out.
    app.panes[0].tabs = vec![Tab::new(root.ancestors().last().unwrap().to_path_buf())];
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let computer = painted_at(&ctx, &mut app, "This PC", a);
    let favorites = app.st.favorites[0].paths.clone();
    let c = card(&app);
    drag_mouse(&ctx, &mut app, computer, pos2(c.min.x + 40.0, c.max.y - 8.0));
    assert_eq!(app.st.favorites[0].paths, favorites);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn history_folders_drag_into_a_group_and_shortcuts_drag_out_of_it() {
    use crate::app::DropTarget;
    use crate::settings::{FavGroup, SidebarSection};
    let root = std::env::temp_dir().join(format!("fc_history_drag_{}", std::process::id()));
    let (seen, kept) = (root.join("fc-seen"), root.join("fc-kept"));
    std::fs::create_dir_all(&seen).unwrap();
    std::fs::create_dir_all(&kept).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.st.favorites = vec![FavGroup::new("Beloved", vec![kept.clone()])];
    app.st.history = vec![seen.clone()];
    app.st.show_history = true;
    app.st.sidebar_order = vec![SidebarSection::Favorite(0), SidebarSection::History,
        SidebarSection::Drives, SidebarSection::Cloud];
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let card = |app: &App| app.drop_zones.iter().find_map(|(r, t)| matches!(t, DropTarget::Favorites { .. }).then_some(*r)).unwrap();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0));

    let from = painted_at(&ctx, &mut app, "fc-seen", screen);
    let c = card(&app);
    drag_mouse(&ctx, &mut app, from, pos2(c.min.x + 40.0, c.max.y - 8.0));
    assert_eq!(app.st.favorites[0].paths, [kept.clone(), seen.clone()], "a history folder becomes a shortcut");
    assert_eq!(app.st.history, [seen.clone()], "and stays in the history");

    let pane = app.pane_rects[0].1;
    let c = card(&app);
    let shortcut = painted_at(&ctx, &mut app, "fc-kept", c);
    drag_mouse(&ctx, &mut app, shortcut, pane.center());
    assert_eq!(app.st.favorites[0].paths, [seen.clone()], "a shortcut let go outside the groups is removed");
    assert!(kept.is_dir(), "its folder stays");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn ctrl_l_selects_the_whole_path_like_a_browser() {
    let root = std::env::temp_dir().join(format!("fc_ctrl_l_{}", std::process::id()));
    std::fs::create_dir_all(root.join("inner")).unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.panes[0].tab().path = root.clone();
    app.active = 0;
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let press = |ctx: &egui::Context, app: &mut App| key(ctx, app, Key::L, Modifiers::COMMAND);
    let typing = |ctx: &egui::Context, app: &mut App, t: &str| frame(ctx, app, vec![Event::Text(t.into())], Modifiers::NONE);

    press(&ctx, &mut app);
    assert_eq!(app.panes[0].path_edit, Some(root.display().to_string()));
    typing(&ctx, &mut app, "a");
    assert_eq!(app.panes[0].path_edit.as_deref(), Some("a"), "typing replaces the selected path");

    // Inside the field the shortcut selects everything again.
    typing(&ctx, &mut app, "b");
    assert_eq!(app.panes[0].path_edit.as_deref(), Some("ab"));
    press(&ctx, &mut app);
    typing(&ctx, &mut app, "c");
    assert_eq!(app.panes[0].path_edit.as_deref(), Some("c"));

    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert_eq!(app.panes[0].path_edit, None);
    std::fs::remove_dir_all(root).unwrap();
}

/// Presses a key the way egui-winit reports it, with the character it types.
fn type_key(ctx: &egui::Context, app: &mut App, k: Key, mods: Modifiers, text: Option<&str>) {
    let mut events = vec![key_event(k, false, mods)];
    if let Some(t) = text { events.push(Event::Text(t.into())); }
    frame(ctx, app, events, mods);
    // egui reports a second press as a repeat until the key has been released.
    frame(ctx, app, vec![Event::Key { key: k, physical_key: None, pressed: false, repeat: false, modifiers: mods }], mods);
    frame(ctx, app, vec![], Modifiers::NONE);
}

fn letter(ctx: &egui::Context, app: &mut App, c: char) {
    let k = Key::from_name(&c.to_ascii_uppercase().to_string()).unwrap();
    let mods = if c.is_ascii_uppercase() { Modifiers::SHIFT } else { Modifiers::NONE };
    type_key(ctx, app, k, mods, Some(&c.to_string()));
}

fn word(ctx: &egui::Context, app: &mut App, text: &str) {
    for c in text.chars() { letter(ctx, app, c); }
}

/// A panel on a folder of 30 subfolders, with the keys in Neovim mode.
fn neovim_app(tag: &str) -> (egui::Context, App, std::path::PathBuf) {
    let root = std::env::temp_dir().join(format!("fc_vim_{tag}_{}", std::process::id()));
    for n in 0..30 { std::fs::create_dir_all(root.join(format!("dir{n:02}/inner"))).unwrap(); }
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.st.vim_keys = true;
    app.panes[0].tabs = vec![crate::app::Tab::new(root.clone())];
    app.panes[0].active = 0;
    app.active = 0;
    wait_for_rows(&ctx, &mut app, 30);
    (ctx, app, root)
}

fn wait_for_rows(ctx: &egui::Context, app: &mut App, rows: usize) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.panes[0].view.len() != rows {
        assert!(std::time::Instant::now() < deadline, "listing never reached {rows} rows");
        frame(ctx, app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn neovim_keys_move_count_and_stay_off_until_enabled() {
    let (ctx, mut app, root) = neovim_app("move");
    app.st.vim_keys = false;
    word(&ctx, &mut app, "j");
    assert_eq!(app.panes[0].filter, "j", "letters filter while the mode is off");
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert_eq!(app.panes[0].filter, "");
    app.st.vim_keys = true;
    wait_for_rows(&ctx, &mut app, 30);

    word(&ctx, &mut app, "j");
    assert_eq!(app.panes[0].cursor, Some(0));
    word(&ctx, &mut app, "jj");
    assert_eq!(app.panes[0].cursor, Some(2));
    assert_eq!(app.panes[0].filter, "", "the mode's letters never reach the filter");
    word(&ctx, &mut app, "k");
    assert_eq!(app.panes[0].cursor, Some(1));
    type_key(&ctx, &mut app, Key::Num5, Modifiers::NONE, Some("5"));
    assert_eq!(app.matcher.pending(), "5");
    word(&ctx, &mut app, "j");
    assert_eq!(app.panes[0].cursor, Some(6));
    word(&ctx, &mut app, "G");
    assert_eq!(app.panes[0].cursor, Some(29));
    word(&ctx, &mut app, "gg");
    assert_eq!(app.panes[0].cursor, Some(0));
    type_key(&ctx, &mut app, Key::Num7, Modifiers::NONE, Some("7"));
    word(&ctx, &mut app, "G");
    assert_eq!(app.panes[0].cursor, Some(6), "7G is row number 7");
    type_key(&ctx, &mut app, Key::Num3, Modifiers::NONE, Some("3"));
    word(&ctx, &mut app, "gg");
    assert_eq!(app.panes[0].cursor, Some(2));
    let page = ((app.panes[0].list_h / app.row_h()).floor() as usize).max(1);
    key(&ctx, &mut app, Key::D, Modifiers::COMMAND);
    assert_eq!(app.panes[0].cursor, Some(2 + (page / 2).max(1)));
    assert!(app.jobs.is_empty(), "Ctrl+D scrolls here and does not duplicate");
    key(&ctx, &mut app, Key::U, Modifiers::COMMAND);
    assert_eq!(app.panes[0].cursor, Some(2));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn neovim_keys_walk_folders_tabs_and_panels() {
    let (ctx, mut app, root) = neovim_app("walk");
    word(&ctx, &mut app, "j");
    word(&ctx, &mut app, "l");
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.panes[0].path(), root.join("dir00").as_path());
    word(&ctx, &mut app, "h");
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.panes[0].path(), root.as_path());

    word(&ctx, &mut app, "gh");
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.panes[0].path(), dirs::home_dir().unwrap().as_path());

    // An unknown second key abandons the sequence and does nothing else.
    let here = app.panes[0].path().to_path_buf();
    word(&ctx, &mut app, "g");
    assert_eq!(app.matcher.pending(), "g");
    word(&ctx, &mut app, "z");
    assert_eq!(app.matcher.pending(), "");
    assert_eq!(app.panes[0].path(), here.as_path());

    app.panes[0].tabs.push(crate::app::Tab::new(root.clone()));
    app.panes[0].active = 0;
    word(&ctx, &mut app, "L");
    assert_eq!(app.panes[0].active, 1, "Shift+L is the next tab");
    word(&ctx, &mut app, "H");
    assert_eq!(app.panes[0].active, 0, "Shift+H is the previous tab");

    assert!(app.panes.len() >= 2);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    key(&ctx, &mut app, Key::W, Modifiers::COMMAND);
    assert_eq!(app.panes[0].tabs.len(), 2, "Ctrl+W waits for the next key here");
    word(&ctx, &mut app, "l");
    assert_eq!(app.active, 1, "Ctrl+W l is the panel to the right");
    app.active = 0;
    key(&ctx, &mut app, Key::W, Modifiers::COMMAND);
    word(&ctx, &mut app, "q");
    for _ in 0..2 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.panes[0].tabs.len(), 1, "Ctrl+W q closes the tab");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn neovim_l_held_down_never_opens_a_file() {
    let root = std::env::temp_dir().join(format!("fc_vim_hold_{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.fc-held"), b"x").unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.st.vim_keys = true;
    app.panes[0].tab().path = root.clone();
    app.active = 0;
    wait_for_rows(&ctx, &mut app, 1);
    word(&ctx, &mut app, "j");
    app.acts.clear();
    app.run_command(0, crate::keymap::Command::FolderIn, false, None, true, 10);
    assert!(app.acts.is_empty(), "a repeat must not open the file");
    app.run_command(0, crate::keymap::Command::FolderIn, false, None, false, 10);
    assert_eq!(app.acts.len(), 1, "a real press does");
    app.acts.clear();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn neovim_tree_uses_h_and_l() {
    let (ctx, mut app, root) = neovim_app("tree");
    let first = root.join("dir00");
    word(&ctx, &mut app, "j");
    app.st.tree_files = true;
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    word(&ctx, &mut app, "l");
    assert!(app.panes[0].expanded.contains(&first), "l expands in the tree");
    assert_eq!(app.panes[0].path(), root.as_path());
    word(&ctx, &mut app, "h");
    assert!(!app.panes[0].expanded.contains(&first), "h collapses");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn neovim_selection_and_clipboard_never_touch_the_disk() {
    let (ctx, mut app, root) = neovim_app("clip");
    word(&ctx, &mut app, "j");
    word(&ctx, &mut app, "V");
    word(&ctx, &mut app, "jj");
    assert_eq!(app.panes[0].selected.len(), 3, "movement selects rows");
    assert!(app.panes[0].vim_visual);
    word(&ctx, &mut app, "hl");
    for _ in 0..2 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.panes[0].path(), root.as_path(), "h and l do nothing while selecting");
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(!app.panes[0].vim_visual);
    assert_eq!(app.panes[0].selected.len(), 1);

    word(&ctx, &mut app, "v");
    word(&ctx, &mut app, "j");
    word(&ctx, &mut app, "y");
    for _ in 0..2 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(!app.panes[0].vim_visual);
    assert!(app.clip.as_ref().is_some_and(|(p, cut)| p.len() == 2 && !*cut), "y copies the selection");

    word(&ctx, &mut app, "j");
    word(&ctx, &mut app, "dd");
    for _ in 0..2 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(app.clip.as_ref().is_some_and(|(_, cut)| *cut), "dd cuts");
    assert!(app.jobs.is_empty());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 30, "dd leaves the files in place");
    word(&ctx, &mut app, "yy");
    for _ in 0..2 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(app.clip.as_ref().is_some_and(|(_, cut)| !*cut), "yy copies");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn neovim_slash_filters_and_gives_the_letters_back() {
    let (ctx, mut app, root) = neovim_app("filter");
    // On this layout the key and the character agree; both reach the app.
    type_key(&ctx, &mut app, Key::Slash, Modifiers::NONE, Some("/"));
    assert!(app.panes[0].vim_filtering);
    assert_eq!(app.panes[0].filter, "", "the slash itself is not filtered for");
    word(&ctx, &mut app, "dir2");
    assert_eq!(app.panes[0].filter, "dir2");
    wait_for_rows(&ctx, &mut app, 10);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(!app.panes[0].vim_filtering);
    assert_eq!(app.panes[0].filter, "dir2", "Enter keeps the filter");
    word(&ctx, &mut app, "j");
    assert_eq!(app.panes[0].filter, "dir2", "letters are commands again");

    type_key(&ctx, &mut app, Key::Slash, Modifiers::NONE, Some("/"));
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(!app.panes[0].vim_filtering);
    assert_eq!(app.panes[0].filter, "", "Esc clears it");

    type_key(&ctx, &mut app, Key::Slash, Modifiers::NONE, Some("/"));
    word(&ctx, &mut app, "a");
    key(&ctx, &mut app, Key::Backspace, Modifiers::NONE);
    assert!(!app.panes[0].vim_filtering, "erasing everything leaves the filter");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn neovim_letters_stay_text_in_the_path_field() {
    let (ctx, mut app, root) = neovim_app("text");
    app.panes[0].path_edit = Some(String::new());
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    frame(&ctx, &mut app, vec![key_event(Key::J, false, Modifiers::NONE), Event::Text("j".into())], Modifiers::NONE);
    assert_eq!(app.panes[0].path_edit.as_deref(), Some("j"));
    assert_eq!(app.panes[0].cursor, None);
    std::fs::remove_dir_all(root).unwrap();
}

fn screen() -> Rect {
    Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))
}

fn recording(app: &mut App, layer: crate::keymap::Layer, capture: crate::ui_keys::Capture) {
    let mut window = crate::ui_keys::ShortcutsWindow::new(layer);
    window.capture = Some(capture);
    app.shortcuts = Some(window);
}

fn recorded(app: &App) -> Vec<crate::keymap::Chord> {
    app.shortcuts.as_ref().unwrap().capture.as_ref().unwrap().keys.clone()
}

fn click_button(ctx: &egui::Context, app: &mut App, text: &str) {
    for _ in 0..3 { frame(ctx, app, vec![], Modifiers::NONE); }
    let at = painted_at(ctx, app, text, screen());
    click(ctx, app, at, Modifiers::NONE);
}

#[test]
fn the_leader_runs_shortcuts_and_can_be_changed_in_the_window() {
    use crate::keymap::Layer;
    use crate::ui_keys::Capture;
    let (ctx, mut app, root) = neovim_app("leader");
    type_key(&ctx, &mut app, Key::B, Modifiers::COMMAND, None);
    word(&ctx, &mut app, "bn");
    assert_eq!(app.panes[0].tabs.len(), 2, "Ctrl+B b n opens a tab");

    recording(&mut app, Layer::Neovim, Capture::leader());
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    type_key(&ctx, &mut app, Key::Space, Modifiers::NONE, Some(" "));
    click_button(&ctx, &mut app, "Save");
    assert_eq!(app.st.keymap.leader, "space");
    app.shortcuts = None;
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }

    type_key(&ctx, &mut app, Key::Space, Modifiers::NONE, Some(" "));
    word(&ctx, &mut app, "bd");
    assert_eq!(app.panes[0].tabs.len(), 1, "Space b d closes the tab");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_leader_cannot_be_recorded_as_a_shortcut_of_its_own() {
    use crate::keymap::{Command, Layer};
    use crate::ui_keys::Capture;
    let (ctx, mut app, root) = neovim_app("record_leader");
    recording(&mut app, Layer::Neovim, Capture::command(Command::Refresh));
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    type_key(&ctx, &mut app, Key::B, Modifiers::COMMAND, None);
    assert!(!paints_text(&ctx, &mut app, "Replace"));
    click_button(&ctx, &mut app, "Save");
    assert!(app.shortcuts.as_ref().unwrap().capture.is_some(), "Save stays off");
    assert!(app.st.keymap.neovim.bindings.is_empty(), "no leader shortcut was taken away");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn restoring_settings_restores_the_shortcuts_in_use() {
    use crate::keymap::{Command, Layer, Mode, parse_keys};
    let (ctx, mut app, root) = neovim_app("restore_keys");
    app.st.vim_keys = false;
    app.st.keymap.set_keys(Layer::Standard, Command::Refresh.info(), &[parse_keys("ctrl+y").unwrap()]);
    app.keys = crate::keymap::Keymap::new(&app.st.keymap);
    assert_eq!(app.keys.label(Mode::Standard, Command::Refresh).as_deref(), Some("Ctrl+Y"));
    app.settings_open = true;
    click_button(&ctx, &mut app, "Restore to default");
    assert_eq!(app.keys.label(Mode::Standard, Command::Refresh).as_deref(), Some("F5"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_sequence_that_fits_nothing_gives_its_letter_back_to_the_filter() {
    let (ctx, mut app, root) = neovim_app("filter_sequence");
    assert_eq!(app.panes[0].tabs.len(), 1);
    type_key(&ctx, &mut app, Key::Slash, Modifiers::NONE, Some("/"));
    assert!(app.panes[0].vim_filtering);
    type_key(&ctx, &mut app, Key::W, Modifiers::COMMAND, None);
    letter(&ctx, &mut app, 'z');
    assert_eq!(app.panes[0].filter, "z");
    assert!(app.matcher.keys().is_empty());
    assert_eq!(app.panes[0].tabs.len(), 1);
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_leader_previews_a_file_while_the_filter_is_typed() {
    let (ctx, mut app, root) = neovim_app("filter_preview");
    app.st.keymap.leader = "ctrl+b".into();
    app.keys = crate::keymap::Keymap::new(&app.st.keymap);
    type_key(&ctx, &mut app, Key::Slash, Modifiers::NONE, Some("/"));
    word(&ctx, &mut app, "dir0");
    wait_for_rows(&ctx, &mut app, 10);
    type_key(&ctx, &mut app, Key::B, Modifiers::COMMAND, None);
    word(&ctx, &mut app, "up");
    assert!(app.preview_window, "Ctrl+B u p previews the row under the cursor");
    assert_eq!(app.panes[0].filter, "dir0", "the shortcut's letters stay out of the filter");
    assert!(app.panes[0].vim_filtering, "and the filter can still be typed");
    word(&ctx, &mut app, "5");
    assert_eq!(app.panes[0].filter, "dir05");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn space_previews_a_file_while_the_filter_is_typed() {
    let (ctx, mut app, root) = neovim_app("filter_space");
    type_key(&ctx, &mut app, Key::Slash, Modifiers::NONE, Some("/"));
    word(&ctx, &mut app, "dir0");
    wait_for_rows(&ctx, &mut app, 10);
    type_key(&ctx, &mut app, Key::Space, Modifiers::NONE, Some(" "));
    assert!(app.preview_window, "Space previews, as it does everywhere else");
    assert_eq!(app.panes[0].filter, "dir0", "and types no space into the filter");
    assert!(app.panes[0].vim_filtering, "the filter can still be typed");
    word(&ctx, &mut app, "5");
    assert_eq!(app.panes[0].filter, "dir05");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_recorded_shortcut_replaces_its_old_owner_and_works() {
    use crate::keymap::{Command, Layer, parse_keys};
    use crate::ui_keys::Capture;
    let (ctx, mut app, root) = neovim_app("record");
    app.st.vim_keys = false;
    recording(&mut app, Layer::Standard, Capture::command(Command::Refresh));
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }

    key(&ctx, &mut app, Key::T, Modifiers::COMMAND);
    assert_eq!(recorded(&app), parse_keys("ctrl+t").unwrap());
    assert_eq!(app.panes[0].tabs.len(), 1, "recording keeps the key from doing its usual job");

    click_button(&ctx, &mut app, "Replace");
    assert!(app.shortcuts.as_ref().unwrap().capture.is_none());
    assert_eq!(app.st.keymap.standard.bindings["refresh"], "f5, ctrl+t");
    assert_eq!(app.st.keymap.standard.bindings["new_tab"], "");
    app.shortcuts = None;
    key(&ctx, &mut app, Key::T, Modifiers::COMMAND);
    assert_eq!(app.panes[0].tabs.len(), 1, "the old command lost its shortcut");
    assert_eq!(app.key_hint(Command::NewTab), None);
    assert_eq!(app.tip("Create new tab", Command::NewTab), "Create new tab");
    assert_eq!(app.tip("Refresh", Command::Refresh), "Refresh (F5)");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cancelling_a_recording_changes_nothing() {
    use crate::keymap::{Command, Layer};
    use crate::ui_keys::Capture;
    let (ctx, mut app, root) = neovim_app("cancel");
    recording(&mut app, Layer::Neovim, Capture::command(Command::Refresh));
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    word(&ctx, &mut app, "q");
    assert_eq!(recorded(&app).len(), 1);
    assert_eq!(app.panes[0].cursor, None);
    click_button(&ctx, &mut app, "Cancel");
    assert!(app.shortcuts.as_ref().unwrap().capture.is_none());
    assert_eq!(app.st.keymap, Default::default());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_folder_of_your_own_opens_from_a_recorded_sequence() {
    use crate::keymap::{Layer, parse_keys};
    use crate::ui_keys::Capture;
    let (ctx, mut app, root) = neovim_app("folder");
    let wanted = root.join("dir07");
    recording(&mut app, Layer::Neovim, Capture::folder(wanted.display().to_string()));
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    word(&ctx, &mut app, "gp");
    assert_eq!(recorded(&app), parse_keys("g p").unwrap());
    click_button(&ctx, &mut app, "Save");
    assert_eq!(app.st.keymap.neovim.folders.len(), 1);
    app.shortcuts = None;
    word(&ctx, &mut app, "gp");
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.panes[0].path(), wanted.as_path());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn enter_and_punctuation_can_be_recorded() {
    use crate::keymap::{Command, Layer, parse_keys};
    use crate::ui_keys::Capture;
    let (ctx, mut app, root) = neovim_app("special");
    recording(&mut app, Layer::Neovim, Capture::command(Command::Refresh));
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    type_key(&ctx, &mut app, Key::Slash, Modifiers::NONE, Some("/"));
    assert_eq!(recorded(&app), parse_keys("enter /").unwrap());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn which_key_appears_after_a_pause_and_goes_away() {
    let (ctx, mut app, root) = neovim_app("which");
    app.which_key_delay = std::time::Duration::from_secs(3600);
    word(&ctx, &mut app, "g");
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(!paints_text(&ctx, &mut app, "Home folder"), "quick typing shows no panel");

    app.which_key_delay = std::time::Duration::ZERO;
    wait_for_text(&ctx, &mut app, "Home folder");
    assert!(paints_text(&ctx, &mut app, "First item"));

    word(&ctx, &mut app, "g");
    assert_eq!(app.matcher.pending(), "");
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(!paints_text(&ctx, &mut app, "Home folder"), "a finished shortcut closes it");

    word(&ctx, &mut app, "g");
    wait_for_text(&ctx, &mut app, "Home folder");
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert_eq!(app.matcher.pending(), "", "Esc cancels the sequence");
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(!paints_text(&ctx, &mut app, "Home folder"));

    app.st.which_key = false;
    word(&ctx, &mut app, "g");
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(!paints_text(&ctx, &mut app, "Home folder"), "the setting turns it off");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn your_own_command_picks_a_folder_and_where_it_opens() {
    use crate::keymap::{Layer, parse_keys};
    use crate::ui_keys::{Capture, Subject};
    let (ctx, mut app, root) = neovim_app("command");
    let wanted = root.join("dir03");
    recording(&mut app, Layer::Neovim, Capture::folder(String::new()));
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }

    // Typing in the folder field is not recording.
    let field = painted_at(&ctx, &mut app, "/path/to/folder", screen());
    click(&ctx, &mut app, field, Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::Text(wanted.display().to_string())], Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let form = |app: &App| match &app.shortcuts.as_ref().unwrap().capture.as_ref().unwrap().subject {
        Subject::Folder(f) => (f.path.clone(), f.new_tab),
        _ => panic!("not a folder form"),
    };
    assert_eq!(form(&app).0, wanted.display().to_string());
    assert!(recorded(&app).is_empty());

    // Away from the field the keys are recorded again.
    click_button(&ctx, &mut app, "New tab");
    assert!(form(&app).1);
    word(&ctx, &mut app, "go");
    assert_eq!(recorded(&app), parse_keys("g o").unwrap());
    click_button(&ctx, &mut app, "Save");
    app.shortcuts = None;

    let tabs = app.panes[0].tabs.len();
    word(&ctx, &mut app, "go");
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.panes[0].tabs.len(), tabs + 1, "it opened a new tab");
    assert_eq!(app.panes[0].path(), wanted.as_path());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_other_path_fields_complete_folders_as_the_path_bar_does() {
    use crate::keymap::Layer;
    use crate::ui_keys::{Capture, Subject};
    use crate::app::Dialog;
    let (ctx, mut app, root) = neovim_app("fields_complete");
    let sep = std::path::MAIN_SEPARATOR;
    let typed = format!("{}{sep}dir0", root.display());
    let done = format!("{typed}0{sep}");

    // The folder of a command of one's own.
    recording(&mut app, Layer::Neovim, Capture::folder(String::new()));
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let field = painted_at(&ctx, &mut app, "/path/to/folder", screen());
    click(&ctx, &mut app, field, Modifiers::NONE);
    frame(&ctx, &mut app, vec![Event::Text(typed.clone())], Modifiers::NONE);
    wait_for_suggestion(&ctx, &mut app, &format!("0{sep}"));
    key(&ctx, &mut app, Key::Tab, Modifiers::NONE);
    match &app.shortcuts.as_ref().unwrap().capture.as_ref().unwrap().subject {
        Subject::Folder(form) => assert_eq!(form.path, done),
        _ => panic!("not a folder form"),
    }
    app.shortcuts = None;

    // The path of a location added to the sidebar.
    app.dialog = Some(Dialog::AddLocation { group: 0, name: typed, focus: true });
    wait_for_suggestion(&ctx, &mut app, &format!("0{sep}"));
    key(&ctx, &mut app, Key::ArrowRight, Modifiers::NONE);
    match &app.dialog {
        Some(Dialog::AddLocation { name, .. }) => assert_eq!(*name, done),
        _ => panic!("the dialog closed"),
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_command_can_be_changed_without_clashing_with_itself() {
    use crate::keymap::{FolderKey, Layer, Target, parse_keys};
    let (ctx, mut app, root) = neovim_app("change");
    let (first, second) = (root.join("dir01"), root.join("dir02"));
    app.st.keymap.neovim.folders.push(FolderKey { keys: "g o".into(), path: first.clone(), new_tab: false });
    app.shortcuts = Some(crate::ui_keys::ShortcutsWindow::new(Layer::Neovim));
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let chip = painted_at(&ctx, &mut app, "g o", screen());
    click(&ctx, &mut app, chip, Modifiers::NONE);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert_eq!(recorded(&app), parse_keys("g o").unwrap(), "the old keys are shown");
    if let Some(crate::ui_keys::Subject::Folder(form)) = app.shortcuts.as_mut().unwrap().capture.as_mut().map(|c| &mut c.subject) {
        form.path = second.display().to_string();
    }
    click_button(&ctx, &mut app, "Save");
    let folders = &app.st.keymap.neovim.folders;
    assert_eq!(folders.len(), 1, "the entry is changed, not added to");
    assert_eq!(folders[0].target(), Target::Folder { path: second.clone(), new_tab: false });
    app.keys = crate::keymap::Keymap::new(&app.st.keymap);
    app.shortcuts = None;
    word(&ctx, &mut app, "go");
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert_eq!(app.panes[0].path(), second.as_path());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn your_commands_come_first_and_the_form_stays_in_view() {
    use crate::keymap::{Command, FolderKey, Layer};
    use crate::ui_keys::{Capture, ShortcutsWindow};
    let (ctx, mut app, root) = neovim_app("layout");
    app.st.keymap.neovim.folders.push(FolderKey { keys: "g o".into(), path: root.join("dir01"), new_tab: false });
    app.shortcuts = Some(ShortcutsWindow::new(Layer::Neovim));
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    let top = painted_at(&ctx, &mut app, "Your commands", screen());
    assert!(top.y < painted_at(&ctx, &mut app, "Moving", screen()).y);

    // Scroll to the bottom of the list, as if adding a shortcut to its last row.
    let over_list = painted_at(&ctx, &mut app, "Move down", screen());
    frame(&ctx, &mut app, vec![Event::PointerMoved(over_list)], Modifiers::NONE);
    let wheel = Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -4000.0), phase: egui::TouchPhase::Move, modifiers: Modifiers::NONE, source: egui::MouseWheelSource::Wheel };
    frame(&ctx, &mut app, vec![wheel], Modifiers::NONE);
    for _ in 0..60 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(!paints_text(&ctx, &mut app, "Move down"), "the list has scrolled away");
    app.shortcuts.as_mut().unwrap().capture = Some(Capture::command(Command::Refresh));
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(paints_text(&ctx, &mut app, "Cancel"), "the form is visible without scrolling back");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn searching_also_narrows_your_commands() {
    use crate::keymap::{FolderKey, Layer};
    let (ctx, mut app, root) = neovim_app("search");
    app.st.keymap.neovim.folders.push(FolderKey { keys: "g o".into(), path: root.join("dir01"), new_tab: false });
    let mut window = crate::ui_keys::ShortcutsWindow::new(Layer::Neovim);
    window.search = "dir01".into();
    app.shortcuts = Some(window);
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(paints_text(&ctx, &mut app, "g o"), "found by its folder");
    app.shortcuts.as_mut().unwrap().search = "nothing like it".into();
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(!paints_text(&ctx, &mut app, "g o"));
    std::fs::remove_dir_all(root).unwrap();
}

#[path = "palette_tests.rs"]
mod palette_tests;

#[test]
fn font_symbols_exist_and_sit_on_the_middle_of_their_buttons() {
    let ctx = egui::Context::default();
    crate::fonts(&ctx);
    let mut out = ctx.run_ui(RawInput::default(), |ui| {
        let target = pos2(40.0, 30.5);
        let font = egui::FontId::proportional(14.0);
        for face in ["⚙", "◑", "👁", "🔍", "⬆", "⬅", "➡", "⟳", "🗋", "🗀", "🗑", "✏", "🗐", "✂", "📋", "☰", "⚠", "🔒", ">_"] {
            assert!(ui.fonts_mut(|f| f.has_glyphs(&font, face)), "{face} has no font");
            let drawn = crate::icons::ink_centre(ui.painter(), target, face, font.clone());
            assert!((drawn - target).abs().max_elem() <= 0.5, "{face} is off the middle at {drawn:?}");
        }
    });
    out.textures_delta.clear();
}

fn narrow_frame(ctx: &egui::Context, app: &mut App, events: Vec<Event>, wanted: &str) -> bool {
    let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 700.0))), events, ..Default::default() };
    let mut output = ctx.run_ui(input, |ui| app.draw(ui));
    output.textures_delta.clear();
    output.shapes.iter().any(|s| matches!(&s.shape, egui::epaint::Shape::Text(t) if t.galley.job.text == wanted))
}

fn narrow_root(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("fc_narrow_{tag}_{}", std::process::id()))
}

fn narrow_app(tag: &str) -> (egui::Context, App) {
    use crate::app::Tab;
    let ctx = egui::Context::default();
    let home = narrow_root(tag);
    for name in ["alpha", "beta", "gamma"] { std::fs::create_dir_all(home.join(name)).unwrap(); }
    let mut app = App::new(Some(home.join(format!("unused-narrow-{tag}.png"))));
    app.st.show_sidebar = false;
    app.panes[0].tabs = vec![Tab::new(home.join("alpha")), Tab::new(home.join("beta"))];
    app.panes[1].tabs = vec![Tab::new(home.join("gamma"))];
    app.panes[0].active = 0;
    app.panes[1].active = 0;
    app.active = 0;
    (ctx, app)
}

/// The strip's tab at `slot`, clear of its close button, in a 600-wide window holding `tabs` tabs.
fn narrow_tab(app: &App, slot: usize, tabs: usize) -> Pos2 {
    let strip = app.pane_rects[0].0;
    let drawn: Vec<Rect> = app.tab_rects.iter().filter(|(shown, ..)| *shown == strip).map(|(.., r)| *r).collect();
    assert_eq!(drawn.len(), tabs);
    drawn[slot].center() - vec2(10.0, 0.0)
}

fn narrow_drag(ctx: &egui::Context, app: &mut App, start: Pos2, end: Pos2) -> bool {
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    narrow_frame(ctx, app, vec![Event::PointerMoved(start)], "");
    narrow_frame(ctx, app, vec![button(start, true)], "");
    let mut warned = false;
    for _ in 0..3 { warned |= narrow_frame(ctx, app, vec![Event::PointerMoved(end)], "Not enough room to split"); }
    narrow_frame(ctx, app, vec![button(end, false)], "");
    narrow_frame(ctx, app, vec![], "");
    warned
}

#[test]
fn a_narrow_window_lists_every_panel_as_a_tab_and_gives_the_layout_back() {
    let (ctx, mut app) = narrow_app("stack");
    narrow_frame(&ctx, &mut app, vec![], "");
    assert!(narrow_frame(&ctx, &mut app, vec![], "gamma"), "the hidden panel's tab is in the strip");
    assert!(app.panels_stacked);
    assert_eq!(app.tab_slots(0), [(0, 0), (0, 1), (1, 0)]);

    let at = narrow_tab(&app, 2, 3);
    narrow_frame(&ctx, &mut app, vec![Event::PointerMoved(at)], "");
    let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    narrow_frame(&ctx, &mut app, vec![button(true)], "");
    narrow_frame(&ctx, &mut app, vec![button(false)], "");
    narrow_frame(&ctx, &mut app, vec![], "");
    assert_eq!(app.active, 1, "its tab brings the other panel into view");
    assert_eq!(app.pane_rects.len(), 1);

    for _ in 0..2 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    assert!(!app.panels_stacked);
    assert_eq!((app.panes.len(), app.pane_rects.len()), (2, 2), "a wide window shows the layout again");
    std::fs::remove_dir_all(narrow_root("stack")).unwrap();
}

#[test]
fn a_tab_dragged_along_a_narrow_strip_joins_its_new_neighbours() {
    let (ctx, mut app) = narrow_app("reorder");
    for _ in 0..2 { narrow_frame(&ctx, &mut app, vec![], ""); }
    let (start, end) = (narrow_tab(&app, 0, 3), narrow_tab(&app, 2, 3) + vec2(70.0, 0.0));
    assert!(!narrow_drag(&ctx, &mut app, start, end), "dropping on the strip is allowed");
    assert_eq!((app.panes[0].tabs.len(), app.panes[1].tabs.len()), (1, 2));
    assert_eq!(app.active, 1, "the tab that moved stays in view");
    assert_eq!(app.panes[1].active, 1);
    std::fs::remove_dir_all(narrow_root("reorder")).unwrap();
}

#[test]
fn splitting_without_room_says_so_and_leaves_the_tab_alone() {
    let (ctx, mut app) = narrow_app("refuse");
    app.close_panel(1);
    for _ in 0..2 { narrow_frame(&ctx, &mut app, vec![], ""); }
    let r = app.pane_rects[0].1;
    let start = narrow_tab(&app, 0, 2);
    assert!(narrow_drag(&ctx, &mut app, start, pos2(r.max.x - 10.0, r.center().y)), "the warning shows during the drag");
    assert_eq!((app.panes.len(), app.panes[0].tabs.len()), (1, 2));
    assert!(app.toasts.last().is_some_and(|t| t.text.contains("Make the window wider")));
    std::fs::remove_dir_all(narrow_root("refuse")).unwrap();
}

#[test]
fn a_tall_narrow_window_still_splits_top_and_bottom() {
    let (ctx, mut app) = narrow_app("rows");
    app.close_panel(1);
    for _ in 0..2 { narrow_frame(&ctx, &mut app, vec![], ""); }
    let r = app.pane_rects[0].1;
    let start = narrow_tab(&app, 0, 2);
    assert!(!narrow_drag(&ctx, &mut app, start, pos2(r.center().x, r.max.y - 20.0)), "there is room below");
    assert_eq!(app.panes.len(), 2);
    assert!(!app.panels_stacked);
    assert_eq!(app.pane_rects.len(), 2, "both panels are on screen at once");
    std::fs::remove_dir_all(narrow_root("rows")).unwrap();
}

#[test]
fn moving_a_stacked_panel_below_brings_both_into_view() {
    let (ctx, mut app) = narrow_app("unstack");
    for _ in 0..2 { narrow_frame(&ctx, &mut app, vec![], ""); }
    assert!(app.panels_stacked, "side by side they do not fit");
    let r = app.pane_rects[0].1;
    let start = narrow_tab(&app, 2, 3);
    assert!(!narrow_drag(&ctx, &mut app, start, pos2(r.center().x, r.max.y - 20.0)));
    assert_eq!(app.panes.len(), 2);
    assert!(!app.panels_stacked, "one above the other they do");
    std::fs::remove_dir_all(narrow_root("unstack")).unwrap();
}

/// The right edge of the sidebar's cards, as painted in one more frame.
fn cards_right(ctx: &egui::Context, app: &mut App) -> f32 {
    let card = app.pal.surface(app.pal.card);
    let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))), ..Default::default() };
    let mut output = ctx.run_ui(input, |ui| app.draw(ui));
    output.textures_delta.clear();
    output.shapes.iter().filter_map(|s| match &s.shape {
        egui::epaint::Shape::Rect(r) if r.fill == card => Some(r.rect.max.x),
        _ => None,
    }).fold(0.0, f32::max)
}

#[test]
fn the_sidebar_stops_at_its_limits_while_dragged_and_stays_there() {
    let (ctx, mut app, root) = neovim_app("sidebar_limits");
    let at = |x: f32| pos2(x, 400.0);
    for round in [false, true] {
        app.st.rounded = round;
        for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
        // From the sidebar's own edge to where the panels begin: the gap between them.
        let gap = 10.0;
        for far in [900.0, 20.0] {
            let before = app.panels_area.x;
            let edge = at(1200.0 - before - gap);
            frame(&ctx, &mut app, vec![Event::PointerMoved(edge)], Modifiers::NONE);
            frame(&ctx, &mut app, vec![Event::PointerButton { pos: edge, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }], Modifiers::NONE);
            for _ in 0..3 { frame(&ctx, &mut app, vec![Event::PointerMoved(at(far))], Modifiers::NONE); }
            let held = app.panels_area.x;
            assert_ne!(held, before, "the edge was not caught at {edge:?}");
            // While held past the limit the cards still reach the sidebar's edge: the
            // pointer cannot take the edge further than the sidebar itself goes.
            let sidebar = 1200.0 - held - gap;
            assert_eq!(cards_right(&ctx, &mut app) + 6.0, sidebar, "round {round}, held at {far}");
            frame(&ctx, &mut app, vec![Event::PointerButton { pos: at(far), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }], Modifiers::NONE);
            for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
            assert_eq!(app.panels_area.x, held, "round {round}, dragged to {far}: it moved back when let go");
            assert_eq!(cards_right(&ctx, &mut app) + 6.0, sidebar, "round {round}, let go at {far}");
        }
        let sidebar = 1200.0 - app.panels_area.x - gap;
        assert_eq!(sidebar, crate::ui::sidebar_min(), "round {round}: as narrow as egui was told it may be");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn tabs_are_as_wide_as_their_names_within_limits_and_the_widest_give_way_first() {
    use crate::ui::tab_widths;
    // Room for all: each takes what its name needs, a short one not less than the least.
    assert_eq!(tab_widths(1000.0, &[20.0, 60.0, 500.0]), [84.0, 114.0, 190.0]);
    // 300 of room for 388: only the wide ones narrow, to the same width.
    let tight = tab_widths(440.0, &[20.0, 60.0, 500.0]);
    assert_eq!(tight[0], 84.0, "the short tab keeps its width");
    assert_eq!(tight[1], tight[2]);
    assert!(tight.iter().sum::<f32>() <= 300.0 && tight.iter().sum::<f32>() > 296.0, "{tight:?}");
    // No room at all still leaves something of every tab.
    assert_eq!(tab_widths(100.0, &[20.0, 60.0]), [12.0, 12.0]);
    assert!(tab_widths(500.0, &[]).is_empty());
}

/// Every symbol written into the windows' text has a glyph in the bundled font, so
/// none shows as an empty box. Only text in quotes on one line is looked at.
#[test]
fn every_symbol_in_window_text_has_a_glyph() {
    let sources = [
        ("ui_theme.rs", include_str!("ui_theme.rs")),
        ("ui_win.rs", include_str!("ui_win.rs")),
        ("ui_palette.rs", include_str!("ui_palette.rs")),
        ("ui_list.rs", include_str!("ui_list.rs")),
        ("ui_keys.rs", include_str!("ui_keys.rs")),
    ];
    let ctx = egui::Context::default();
    crate::fonts(&ctx);
    let mut out = ctx.run_ui(RawInput::default(), |ui| {
        let font = egui::FontId::proportional(14.0);
        let mut missing = Vec::new();
        for (file, text) in sources {
            for (n, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or_default();
                for (k, quoted) in code.split('"').enumerate() {
                    if k % 2 == 0 {
                        continue;
                    }
                    for c in quoted.chars().filter(|c| !c.is_ascii()) {
                        if !ui.fonts_mut(|f| f.has_glyphs(&font, &c.to_string())) {
                            missing.push(format!("{file}:{}: {c} (U+{:04X})", n + 1, c as u32));
                        }
                    }
                }
            }
        }
        assert!(missing.is_empty(), "no glyph for:\n{}", missing.join("\n"));
    });
    out.textures_delta.clear();
}

/// The toolbar's theme button opens a list of every theme; choosing one uses it and
/// closes the list.
#[test]
fn the_theme_button_lists_the_themes_to_choose_from() {
    use crate::theme::{ThemeId, ThemeName};
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused-theme-menu.png")));
    app.st.theme = ThemeName::Dark.into();
    app.user_themes = vec![crate::user_theme::UserTheme::parse(
        "mine",
        "name = \"Mine\"\nbackground = \"#103010\"\nforeground = \"#f0f0f0\"\naccent = \"#ff8800\"\n",
    )
    .unwrap()];
    for _ in 0..3 { frame(&ctx, &mut app, vec![], Modifiers::NONE); }
    click_text(&ctx, &mut app, "◑");
    assert_eq!(app.st.theme, ThemeName::Dark.into(), "opening the list changes nothing");
    click_text(&ctx, &mut app, "Gruvbox");
    assert_eq!(app.st.theme, ThemeName::Gruvbox.into());
    assert!(!egui::Popup::is_any_open(&ctx), "the list closes after a choice");
    click_text(&ctx, &mut app, "◑");
    click_text(&ctx, &mut app, "Mine");
    assert_eq!(app.st.theme, ThemeId::Custom("mine".into()), "own themes are in the list too");
}

#[test]
fn localsend_selection_allows_local_files_including_movies() {
    use crate::app::{
        all_localsend_paths, computer, is_local_file_path, localsend_menu_label,
        localsend_selection,
    };

    let root = std::env::temp_dir().join(format!("fc_localsend_sel_{}", std::process::id()));
    let folder = root.join("videos");
    let movie = root.join("holiday.mp4");
    let clip = root.join("clip.mkv");
    let notes = root.join("notes.txt");

    assert!(is_local_file_path(&movie));
    assert!(is_local_file_path(&folder));
    assert!(!is_local_file_path(&computer()));
    assert!(!is_local_file_path(std::path::Path::new("relative/movie.mp4")));
    assert!(!is_local_file_path(&root.join("..")));
    #[cfg(target_os = "linux")]
    {
        assert!(!is_local_file_path(std::path::Path::new("/")));
        if let Some(gvfs_root) = crate::gvfs::root() {
            assert!(!is_local_file_path(&gvfs_root));
            assert!(!is_local_file_path(&gvfs_root.join("smb-share:server=nas,share=media/movie.mp4")));
            assert!(!is_local_file_path(&gvfs_root.join("mtp:host=Phone/DCIM/movie.mp4")));
        }
    }
    #[cfg(windows)]
    {
        assert!(!is_local_file_path(std::path::Path::new(r"C:\")));
        assert!(!is_local_file_path(std::path::Path::new(r"\\?\C:\")));
        assert!(!is_local_file_path(std::path::Path::new(r"\\server\share\movie.mp4")));
        assert!(!is_local_file_path(std::path::Path::new(r"\\?\UNC\server\share\movie.mp4")));
        assert!(!is_local_file_path(std::path::Path::new(r"\\.\PhysicalDrive0\x")));
    }

    assert!(!all_localsend_paths([]));
    assert_eq!(localsend_selection([]), None);
    assert!(all_localsend_paths([movie.as_path()]));
    assert_eq!(localsend_selection([movie.as_path()]), Some(vec![movie.clone()]));
    assert_eq!(localsend_selection([folder.as_path()]), Some(vec![folder.clone()]));
    assert_eq!(
        localsend_selection([notes.as_path(), folder.as_path(), clip.as_path(), movie.as_path()]),
        Some(vec![notes.clone(), folder.clone(), clip.clone(), movie.clone()]),
        "selection order must be preserved for files and folders"
    );
    assert!(!all_localsend_paths([movie.as_path(), computer().as_path()]));
    assert_eq!(localsend_selection([computer().as_path()]), None);
    assert_eq!(localsend_selection([movie.as_path(), computer().as_path()]), None);

    assert_eq!(localsend_menu_label(1), "Send with LocalSend");
    assert_eq!(localsend_menu_label(2), "Send 2 items with LocalSend");
    assert_eq!(localsend_menu_label(3), "Send 3 items with LocalSend");
}

#[test]
fn localsend_context_menu_and_result_toasts() {
    use crate::app::ToastKind;
    use crate::background::Task;

    let root = std::env::temp_dir().join(format!("fc_localsend_ui_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("folder");
    std::fs::create_dir_all(&folder).unwrap();
    let movie = root.join("movie.mp4");
    let notes = root.join("notes.txt");
    std::fs::write(&movie, b"movie").unwrap();
    std::fs::write(&notes, b"notes").unwrap();

    let ctx = egui::Context::default();
    let mut app = App::new(Some(root.join("unused.png")));
    app.panes[0].tab().path = root.clone();
    wait_for_rows(&ctx, &mut app, 3);

    let snapshot = |ctx: &egui::Context, app: &mut App| -> egui::FullOutput {
        frame(ctx, app, vec![], Modifiers::NONE);
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
                ..Default::default()
            },
            |ui| app.draw(ui),
        );
        out.textures_delta.clear();
        out
    };
    let find_text = |out: &egui::FullOutput, needle: &str| -> Option<Pos2> {
        out.shapes.iter().find_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t) if t.galley.job.text == needle => {
                Some(Rect::from_min_size(t.pos, t.galley.size()).center())
            }
            _ => None,
        })
    };
    let has_localsend = |out: &egui::FullOutput| -> bool {
        out.shapes.iter().any(|s| match &s.shape {
            egui::epaint::Shape::Text(t) => t.galley.job.text.contains("LocalSend"),
            _ => false,
        })
    };
    let right_click = |ctx: &egui::Context, app: &mut App, pos: Pos2| {
        frame(ctx, app, vec![Event::PointerMoved(pos)], Modifiers::NONE);
        for pressed in [true, false] {
            frame(
                ctx,
                app,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
                Modifiers::NONE,
            );
        }
    };
    let close_menu = |ctx: &egui::Context, app: &mut App| {
        frame(ctx, app, vec![key_event(Key::Escape, false, Modifiers::NONE)], Modifiers::NONE);
        frame(ctx, app, vec![], Modifiers::NONE);
    };

    // Single movie file.
    let out = snapshot(&ctx, &mut app);
    let movie_pos = find_text(&out, "movie.mp4").expect("movie row is visible");
    right_click(&ctx, &mut app, movie_pos);
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "Send with LocalSend").is_some(), "single movie offers LocalSend");
    assert!(find_text(&out, "Ctrl+Shift+S").is_some(), "context menu shows shortcut hint");
    close_menu(&ctx, &mut app);

    // Multiple selected local files (movie + text).
    app.panes[0].selected = [movie.clone(), notes.clone()].into_iter().collect();
    let out = snapshot(&ctx, &mut app);
    let movie_pos = find_text(&out, "movie.mp4").expect("movie row is visible");
    right_click(&ctx, &mut app, movie_pos);
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "Send 2 items with LocalSend").is_some(), "multi-file selection shows item count");
    close_menu(&ctx, &mut app);

    // Mixed file + folder selection.
    app.panes[0].selected = [movie.clone(), folder.clone()].into_iter().collect();
    let out = snapshot(&ctx, &mut app);
    let movie_pos = find_text(&out, "movie.mp4").expect("movie row is visible");
    right_click(&ctx, &mut app, movie_pos);
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "Send 2 items with LocalSend").is_some(), "mixed file and folder selection offers LocalSend");
    close_menu(&ctx, &mut app);

    // Right-clicking an unselected row preserves clicked semantics (single item, not the prior selection).
    app.panes[0].selected = [movie.clone(), folder.clone()].into_iter().collect();
    let out = snapshot(&ctx, &mut app);
    let notes_pos = find_text(&out, "notes.txt").expect("notes row is visible");
    right_click(&ctx, &mut app, notes_pos);
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "Send with LocalSend").is_some(), "unselected row right-click offers single LocalSend");
    close_menu(&ctx, &mut app);

    // Single folder.
    app.panes[0].selected = [folder.clone()].into_iter().collect();
    let out = snapshot(&ctx, &mut app);
    let folder_pos = find_text(&out, "folder").expect("folder row is visible");
    right_click(&ctx, &mut app, folder_pos);
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "Send with LocalSend").is_some(), "folder selection offers LocalSend");
    close_menu(&ctx, &mut app);

    // Selection containing a virtual root hides LocalSend (no partial send).
    app.panes[0].selected = [movie.clone(), crate::app::computer()].into_iter().collect();
    let out = snapshot(&ctx, &mut app);
    let movie_pos = find_text(&out, "movie.mp4").expect("movie row is visible");
    right_click(&ctx, &mut app, movie_pos);
    let out = snapshot(&ctx, &mut app);
    assert!(!has_localsend(&out), "virtual path in selection hides LocalSend");
    close_menu(&ctx, &mut app);

    // Re-selecting multiple files after invalid selection restores LocalSend.
    app.panes[0].selected = [movie.clone(), notes.clone()].into_iter().collect();
    let out = snapshot(&ctx, &mut app);
    let movie_pos = find_text(&out, "movie.mp4").expect("movie row is visible");
    right_click(&ctx, &mut app, movie_pos);
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "Send 2 items with LocalSend").is_some(), "re-selected items restore LocalSend");
    close_menu(&ctx, &mut app);

    // Result handling via pending lookup queue (without invoking the real LocalSend binary).
    app.toasts.clear();
    for (paths, result) in [
        (vec![movie.clone()], Ok(())),
        (vec![movie.clone(), notes.clone()], Ok(())),
        (vec![movie.clone()], Err("LocalSend isn't installed".into())),
        (vec![movie.clone()], Err(String::new())),
    ] {
        app.localsend_lookup_pending = Some((
            paths,
            Task::done(crate::app::LocalSendLookup::Standard(result)),
        ));
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
        assert!(app.localsend_lookup_pending.is_none());
    }
    let seen: Vec<(ToastKind, &str)> = app.toasts.iter().map(|t| (t.kind, t.text.as_str())).collect();
    assert_eq!(
        seen,
        vec![
            (ToastKind::Info, "Opened movie.mp4 in LocalSend. Choose a device to send"),
            (ToastKind::Info, "Opened 2 items in LocalSend. Choose a device to send"),
            (ToastKind::Error, "Couldn't send with LocalSend: LocalSend isn't installed"),
            (ToastKind::Error, "Couldn't send with LocalSend"),
        ]
    );

    // Empty invocation reports an error without spawning a task.
    app.toasts.clear();
    app.send_with_localsend(Vec::new());
    assert!(app.localsend_lookup_pending.is_none());
    assert_eq!(app.toasts[0].kind, ToastKind::Error);
    assert_eq!(app.toasts[0].text, "Couldn't send with LocalSend: Select at least one local item");

    std::fs::remove_dir_all(root).unwrap();
}

#[derive(Default)]
struct MockLocalSendState {
    devices_calls: Vec<bool>,
    devices_results: std::collections::VecDeque<Result<Option<crate::localsend::Discovery>, String>>,
    validate_calls: Vec<Vec<std::path::PathBuf>>,
    validate_result: Option<Result<(), String>>,
    send_calls: Vec<(Vec<std::path::PathBuf>, String)>,
    send_results: std::collections::VecDeque<Result<crate::localsend::Transfer, String>>,
    transfer_calls: Vec<String>,
    transfer_results: std::collections::VecDeque<Result<crate::localsend::Transfer, String>>,
    cancel_calls: Vec<String>,
    cancel_results: std::collections::VecDeque<Result<(), String>>,
    standard_calls: Vec<Vec<std::path::PathBuf>>,
    standard_result: Option<Result<(), String>>,
}

#[derive(Default)]
struct MockLocalSend {
    state: std::sync::Mutex<MockLocalSendState>,
}

impl MockLocalSend {
    fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MockLocalSendState> {
        self.state.lock().unwrap()
    }
}

impl crate::app::LocalSendBackend for MockLocalSend {
    fn omarchy_devices(&self, refresh: bool) -> Result<Option<crate::localsend::Discovery>, String> {
        let mut s = self.lock();
        s.devices_calls.push(refresh);
        s.devices_results
            .pop_front()
            .unwrap_or_else(|| Ok(Some(crate::localsend::Discovery { devices: Vec::new(), refreshing: false })))
    }

    fn omarchy_validate(&self, paths: &[std::path::PathBuf]) -> Result<(), String> {
        let mut s = self.lock();
        s.validate_calls.push(paths.to_vec());
        s.validate_result.clone().unwrap_or(Ok(()))
    }

    fn omarchy_send(
        &self,
        paths: &[std::path::PathBuf],
        fingerprint: &str,
    ) -> Result<crate::localsend::Transfer, String> {
        let mut s = self.lock();
        s.send_calls.push((paths.to_vec(), fingerprint.to_string()));
        s.send_results.pop_front().unwrap_or_else(|| {
            Ok(crate::localsend::Transfer {
                id: format!("tx-{}", s.send_calls.len()),
                state: "preparing".into(),
                completed: 0,
                total: 0,
                error: None,
            })
        })
    }

    fn omarchy_transfer(&self, id: &str) -> Result<crate::localsend::Transfer, String> {
        let mut s = self.lock();
        s.transfer_calls.push(id.to_string());
        s.transfer_results.pop_front().unwrap_or_else(|| {
            Ok(crate::localsend::Transfer {
                id: id.to_string(),
                state: "completed".into(),
                completed: 100,
                total: 100,
                error: None,
            })
        })
    }

    fn omarchy_cancel(&self, id: &str) -> Result<(), String> {
        let mut s = self.lock();
        s.cancel_calls.push(id.to_string());
        s.cancel_results.pop_front().unwrap_or(Ok(()))
    }

    fn standard_send(&self, paths: &[std::path::PathBuf]) -> Result<(), String> {
        let mut s = self.lock();
        s.standard_calls.push(paths.to_vec());
        s.standard_result.clone().unwrap_or(Ok(()))
    }
}

fn mock_device(alias: &str, fp: &str, address: &str, model: &str, kind: &str) -> crate::localsend::Device {
    crate::localsend::Device {
        alias: alias.into(),
        fingerprint: fp.into(),
        address: address.into(),
        model: model.into(),
        kind: kind.into(),
    }
}

fn wait_until(ctx: &egui::Context, app: &mut App, mut done: impl FnMut(&App) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !done(app) {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for background task");
        frame(ctx, app, vec![], Modifiers::NONE);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn localsend_omarchy_lookup_and_request_toasts() {
    use crate::app::{LocalSendLookup, Notice, ToastKind, run_localsend_lookup};
    use crate::background::Task;
    use crate::localsend::Discovery;

    let movie = std::path::PathBuf::from("/tmp/fc_mock_movie.mp4");
    let notes = std::path::PathBuf::from("/tmp/fc_mock_notes.txt");
    let pixel = mock_device("Pixel 8", "fp-pixel", "192.168.1.42", "Google Pixel 8", "mobile");

    // 1. Worker lookup: absent daemon falls back to standard GUI without calling validate or refresh.
    let mock = MockLocalSend::new();
    mock.lock().devices_results.push_back(Ok(None));
    let out = run_localsend_lookup(&*mock, std::slice::from_ref(&movie));
    assert!(matches!(out, LocalSendLookup::Standard(Ok(()))));
    assert_eq!(mock.lock().devices_calls, vec![false]);
    assert!(mock.lock().validate_calls.is_empty());
    assert_eq!(mock.lock().standard_calls, vec![vec![movie.clone()]]);

    // 2. Worker lookup: active daemon validates early before opening picker or triggering refresh,
    //    and never falls back to the standard GUI on validation failure.
    let mock = MockLocalSend::new();
    mock.lock().devices_results.push_back(Ok(Some(Discovery {
        devices: vec![pixel.clone()],
        refreshing: false,
    })));
    mock.lock().validate_result = Some(Err("Cannot send symlink".into()));
    let out = run_localsend_lookup(&*mock, std::slice::from_ref(&movie));
    assert!(matches!(out, LocalSendLookup::Error(ref e) if e == "Cannot send symlink"));
    assert_eq!(mock.lock().devices_calls, vec![false]);
    assert_eq!(mock.lock().validate_calls.len(), 1);
    assert!(mock.lock().standard_calls.is_empty());

    // 3. Worker lookup: active idle daemon triggers auto-discovery (`refresh: true`) on opening.
    let mock = MockLocalSend::new();
    mock.lock().devices_results.push_back(Ok(Some(Discovery {
        devices: Vec::new(),
        refreshing: false,
    })));
    mock.lock().devices_results.push_back(Ok(Some(Discovery {
        devices: vec![pixel.clone()],
        refreshing: true,
    })));
    let out = run_localsend_lookup(&*mock, std::slice::from_ref(&movie));
    match out {
        LocalSendLookup::Discovery(d) => {
            assert_eq!(d.devices, vec![pixel.clone()]);
            assert!(d.refreshing);
        }
        _ => panic!("expected Discovery outcome"),
    }
    assert_eq!(mock.lock().devices_calls, vec![false, true]);
    assert!(mock.lock().standard_calls.is_empty());

    // 4. Worker lookup: if daemon is already refreshing, reuse snapshot without redundant refresh.
    let mock = MockLocalSend::new();
    mock.lock().devices_results.push_back(Ok(Some(Discovery {
        devices: vec![pixel.clone()],
        refreshing: true,
    })));
    let out = run_localsend_lookup(&*mock, std::slice::from_ref(&movie));
    assert!(matches!(out, LocalSendLookup::Discovery(ref d) if d.refreshing));
    assert_eq!(mock.lock().devices_calls, vec![false]);

    // 5. Worker lookup: RPC error never falls back to standard GUI.
    let mock = MockLocalSend::new();
    mock.lock().devices_results.push_back(Err("socket permission denied".into()));
    let out = run_localsend_lookup(&*mock, std::slice::from_ref(&movie));
    assert!(matches!(out, LocalSendLookup::Error(ref e) if e == "socket permission denied"));
    assert!(mock.lock().standard_calls.is_empty());

    // 6. App lookup handling: opens chooser, focuses ROOT viewport, and prevents races/overlaps.
    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused_ls_lookup.png")));
    let mock = MockLocalSend::new();
    app.set_localsend_backend(mock.clone());

    app.localsend_lookup_pending = Some((
        vec![movie.clone()],
        Task::done(LocalSendLookup::Discovery(Discovery {
            devices: vec![pixel.clone()],
            refreshing: true,
        })),
    ));
    let mut out = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
            ..Default::default()
        },
        |ui| app.draw(ui),
    );
    out.textures_delta.clear();
    assert!(app.localsend_lookup_pending.is_none());
    assert!(app.toasts.is_empty());
    let chooser = app.localsend_chooser.as_ref().expect("chooser opens for Discovery");
    assert_eq!(chooser.paths, vec![movie.clone()]);
    assert_eq!(chooser.devices, vec![pixel.clone()]);
    assert!(chooser.is_scanning());
    let focused_root = out
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .is_some_and(|v| v.commands.contains(&egui::ViewportCommand::Focus));
    assert!(focused_root, "opening chooser must focus ROOT viewport (e.g. from search)");

    // Triggering send_with_localsend while chooser is already open does not spawn an overlapping lookup.
    app.send_with_localsend(vec![notes.clone()]);
    assert!(app.localsend_lookup_pending.is_none());
    assert_eq!(app.localsend_chooser.as_ref().unwrap().paths, vec![movie.clone()]);

    // Ok(Some(empty)) also opens the chooser (never falls back to GUI).
    app.localsend_chooser = None;
    app.localsend_lookup_pending = Some((
        vec![movie.clone()],
        Task::done(LocalSendLookup::Discovery(Discovery {
            devices: Vec::new(),
            refreshing: false,
        })),
    ));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    let chooser = app.localsend_chooser.as_ref().expect("chooser opens for empty discovery");
    assert!(chooser.devices.is_empty());
    assert!(!chooser.is_scanning());

    // Prevent dialog race: a lookup finishing while a modal notice is open must not open chooser on top.
    app.localsend_chooser = None;
    app.notices.push(Notice::Problems {
        title: "Notice".into(),
        lines: vec!["Busy".into()],
    });
    app.localsend_lookup_pending = Some((
        vec![movie.clone()],
        Task::done(LocalSendLookup::Discovery(Discovery {
            devices: vec![pixel.clone()],
            refreshing: false,
        })),
    ));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(app.localsend_chooser.is_none(), "chooser must not open over an active modal notice");
    // Starting a new lookup while modal notice is open is also blocked.
    app.send_with_localsend(vec![movie.clone()]);
    assert!(app.localsend_lookup_pending.is_none());
    app.notices.clear();

    // Prevent overlapping lookups while one is already in flight.
    let (_keep_tx, rx) = std::sync::mpsc::channel::<LocalSendLookup>();
    // Trigger one lookup via mock that resolves cleanly, after checking a second call is ignored while busy.
    let pending_mock = MockLocalSend::new();
    pending_mock.lock().devices_results.push_back(Ok(None));
    app.set_localsend_backend(pending_mock.clone());
    app.localsend_lookup_pending = Some((vec![movie.clone()], Task::done(LocalSendLookup::Error("first".into()))));
    app.send_with_localsend(vec![notes.clone()]);
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(pending_mock.lock().devices_calls.is_empty(), "overlapping lookup must be ignored");
    drop(rx);

    // Error lookup and standard fallback report expected toasts with "items" wording.
    app.toasts.clear();
    app.localsend_lookup_pending = Some((
        vec![movie.clone()],
        Task::done(LocalSendLookup::Error("daemon unreachable".into())),
    ));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    app.localsend_lookup_pending = Some((
        vec![movie.clone(), notes.clone()],
        Task::done(LocalSendLookup::Standard(Ok(()))),
    ));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(app.localsend_chooser.is_none());
    let seen: Vec<(ToastKind, &str)> = app.toasts.iter().map(|t| (t.kind, t.text.as_str())).collect();
    assert_eq!(
        seen,
        vec![
            (ToastKind::Error, "Couldn't send with LocalSend: daemon unreachable"),
            (ToastKind::Info, "Opened 2 items in LocalSend. Choose a device to send"),
        ]
    );
}

#[test]
fn localsend_chooser_ui_cancel_selection_and_refresh_state() {
    use crate::app::{LOCALSEND_MAX_REQUERIES, LocalSendChooser};
    use crate::background::Task;
    use crate::localsend::{Discovery, Transfer};

    let movie = std::path::PathBuf::from("/tmp/fc_chooser_movie.mp4");
    let notes = std::path::PathBuf::from("/tmp/fc_chooser_notes.txt");
    let dev_a = mock_device("Pixel 8", "fp-a", "192.168.1.42", "Google Pixel 8", "mobile");
    let dev_b = mock_device("Work Laptop", "fp-b", "192.168.1.88", "ThinkPad X1", "desktop");

    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused_ls_chooser.png")));
    let mock = MockLocalSend::new();
    app.set_localsend_backend(mock.clone());

    let snapshot = |ctx: &egui::Context, app: &mut App| -> egui::FullOutput {
        frame(ctx, app, vec![], Modifiers::NONE);
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
                ..Default::default()
            },
            |ui| app.draw(ui),
        );
        out.textures_delta.clear();
        out
    };
    let find_text = |out: &egui::FullOutput, needle: &str| -> Option<Pos2> {
        out.shapes.iter().find_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t) if t.galley.job.text == needle => {
                Some(Rect::from_min_size(t.pos, t.galley.size()).center())
            }
            _ => None,
        })
    };
    let click = |ctx: &egui::Context, app: &mut App, pos: Pos2| {
        frame(ctx, app, vec![Event::PointerMoved(pos)], Modifiers::NONE);
        for pressed in [true, false] {
            frame(
                ctx,
                app,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
                Modifiers::NONE,
            );
        }
    };
    let double_click = |ctx: &egui::Context, app: &mut App, pos: Pos2| {
        click(ctx, app, pos);
        click(ctx, app, pos);
    };

    // Empty state shows filename and closes cleanly on Escape without sending.
    app.localsend_chooser = Some(LocalSendChooser::with_backend(
        vec![movie.clone()],
        Discovery { devices: Vec::new(), refreshing: false },
        mock.clone(),
    ));
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "Sending fc_chooser_movie.mp4").is_some());
    assert!(find_text(&out, "No nearby LocalSend devices found.").is_some());
    key(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(app.localsend_chooser.is_none());
    assert!(mock.lock().send_calls.is_empty());

    // Multi-item chooser renders "items", aliases, model/address, and device type.
    app.localsend_chooser = Some(LocalSendChooser::with_backend(
        vec![movie.clone(), notes.clone()],
        Discovery { devices: vec![dev_a.clone(), dev_b.clone()], refreshing: false },
        mock.clone(),
    ));
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "Sending 2 items").is_some());
    assert!(find_text(&out, "Pixel 8").is_some());
    assert!(find_text(&out, "Mobile").is_some());
    assert!(find_text(&out, "Google Pixel 8 · 192.168.1.42").is_some());
    assert!(find_text(&out, "Work Laptop").is_some());
    assert!(find_text(&out, "Desktop").is_some());
    assert!(find_text(&out, "ThinkPad X1 · 192.168.1.88").is_some());

    // Single-click selects without starting a send.
    let dev_a_pos = find_text(&out, "Pixel 8").expect("Pixel 8 row visible");
    click(&ctx, &mut app, dev_a_pos);
    assert_eq!(app.localsend_chooser.as_ref().and_then(|c| c.selected.as_deref()), Some("fp-a"));
    assert!(mock.lock().send_calls.is_empty());

    // Arrow navigation moves selection, clamps at ends, and requests scroll into view.
    key(&ctx, &mut app, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(app.localsend_chooser.as_ref().and_then(|c| c.selected.as_deref()), Some("fp-b"));
    key(&ctx, &mut app, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(app.localsend_chooser.as_ref().and_then(|c| c.selected.as_deref()), Some("fp-b"));
    key(&ctx, &mut app, Key::ArrowUp, Modifiers::NONE);
    assert_eq!(app.localsend_chooser.as_ref().and_then(|c| c.selected.as_deref()), Some("fp-a"));

    // Keyboard scroll-into-view brings off-screen device into the scroll viewport.
    let many: Vec<_> = (0..14)
        .map(|i| mock_device(&format!("Device {i:02}"), &format!("fp-{i:02}"), &format!("10.0.0.{i}"), "Model", "desktop"))
        .collect();
    app.localsend_chooser = Some(LocalSendChooser::with_backend(
        vec![movie.clone()],
        Discovery { devices: many, refreshing: false },
        mock.clone(),
    ));
    let before = snapshot(&ctx, &mut app);
    let last_before = find_text(&before, "Device 13");
    for _ in 0..14 {
        key(&ctx, &mut app, Key::ArrowDown, Modifiers::NONE);
    }
    let after = snapshot(&ctx, &mut app);
    assert_eq!(app.localsend_chooser.as_ref().and_then(|c| c.selected.as_deref()), Some("fp-13"));
    let last_after = find_text(&after, "Device 13").expect("Device 13 rendered after scrolling");
    if let Some(prev_pos) = last_before {
        assert!(last_after.y < prev_pos.y, "scroll area must move Device 13 upward into view");
    }

    // Refresh button disabled during scan, follows daemon.refreshing with bounded retries,
    // and stops cleanly on false, exhausted retries, Ok(None), or Err.
    app.localsend_chooser = Some(LocalSendChooser::with_backend(
        vec![movie.clone()],
        Discovery { devices: vec![dev_a.clone()], refreshing: true },
        mock.clone(),
    ));
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "Searching…").is_some());
    let refresh_pos = find_text(&out, "⟳ Refresh").expect("Refresh button visible");
    click(&ctx, &mut app, refresh_pos);
    assert!(mock.lock().devices_calls.is_empty(), "Refresh must stay disabled during scan");

    {
        let chooser = app.localsend_chooser.as_mut().unwrap();
        assert_eq!(chooser.requeries_left, LOCALSEND_MAX_REQUERIES);
        chooser.selected = Some("fp-a".into());
        chooser.requeries_left = 1;
        chooser.task = Some(Task::done(Ok(Some(Discovery {
            devices: vec![dev_a.clone()],
            refreshing: true,
        }))));
        chooser.poll(&ctx, &app.wake);
        assert_eq!(chooser.selected.as_deref(), Some("fp-a"));
        assert!(chooser.is_scanning());
        assert_eq!(chooser.requeries_left, 0);
        assert!(chooser.requery_at.is_some());

        // Bounded retries exhausted even while daemon still reports refreshing: true.
        chooser.requery_at = None;
        chooser.task = Some(Task::done(Ok(Some(Discovery {
            devices: vec![dev_a.clone()],
            refreshing: true,
        }))));
        chooser.poll(&ctx, &app.wake);
        assert!(!chooser.is_scanning(), "bounded retries must stop polling");
        assert!(chooser.requery_at.is_none());

        // daemon.refreshing == false stops immediately and clears missing selection.
        chooser.requeries_left = 5;
        chooser.refreshing = true;
        chooser.task = Some(Task::done(Ok(Some(Discovery {
            devices: vec![dev_b.clone()],
            refreshing: false,
        }))));
        chooser.poll(&ctx, &app.wake);
        assert_eq!(chooser.devices, vec![dev_b.clone()]);
        assert!(chooser.selected.is_none());
        assert!(!chooser.is_scanning());
        assert_eq!(chooser.requeries_left, 0);

        // Ok(None) and Err set inline errors without GUI fallback or losing device list.
        chooser.task = Some(Task::done(Ok(None)));
        chooser.poll(&ctx, &app.wake);
        assert_eq!(chooser.error.as_deref(), Some("Omarchy LocalSend daemon is no longer running."));
        assert_eq!(chooser.devices, vec![dev_b.clone()]);

        chooser.task = Some(Task::done(Err("rpc timeout".into())));
        chooser.poll(&ctx, &app.wake);
        assert_eq!(chooser.error.as_deref(), Some("rpc timeout"));
        assert!(!chooser.is_scanning());
    }

    // Enter guard when Cancel or Refresh is focused: must NEVER trigger a send!
    app.localsend_chooser = Some(LocalSendChooser::with_backend(
        vec![movie.clone()],
        Discovery { devices: vec![dev_a.clone(), dev_b.clone()], refreshing: false },
        mock.clone(),
    ));
    app.localsend_chooser.as_mut().unwrap().selected = Some("fp-a".into());
    let _ = snapshot(&ctx, &mut app);
    let (cancel_id, _) = app.localsend_chooser.as_ref().unwrap().footer_ids.expect("footer IDs recorded");
    ctx.memory_mut(|m| m.request_focus(cancel_id));
    let _ = snapshot(&ctx, &mut app);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(app.localsend_chooser.is_none(), "Enter on focused Cancel must close chooser");
    assert!(mock.lock().send_calls.is_empty(), "Enter on focused Cancel must not send");

    app.localsend_chooser = Some(LocalSendChooser::with_backend(
        vec![movie.clone()],
        Discovery { devices: vec![dev_a.clone(), dev_b.clone()], refreshing: false },
        mock.clone(),
    ));
    app.localsend_chooser.as_mut().unwrap().selected = Some("fp-a".into());
    mock.lock().devices_results.push_back(Ok(Some(Discovery {
        devices: vec![dev_a.clone(), dev_b.clone()],
        refreshing: false,
    })));
    let _ = snapshot(&ctx, &mut app);
    let (_, refresh_id) = app.localsend_chooser.as_ref().unwrap().footer_ids.expect("footer IDs recorded");
    ctx.memory_mut(|m| m.request_focus(refresh_id));
    let _ = snapshot(&ctx, &mut app);
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(app.localsend_chooser.is_some(), "Enter on focused Refresh must keep chooser open");
    assert!(mock.lock().send_calls.is_empty(), "Enter on focused Refresh must not send");
    wait_until(&ctx, &mut app, |_| !mock.lock().devices_calls.is_empty());
    assert_eq!(mock.lock().devices_calls, vec![true]);

    // Actual Send button click triggers mock omarchy_send once without real network.
    mock.lock().send_results.push_back(Ok(Transfer {
        id: "tx-btn".into(),
        state: "completed".into(),
        completed: 10,
        total: 10,
        error: None,
    }));
    app.localsend_chooser = Some(LocalSendChooser::with_backend(
        vec![movie.clone()],
        Discovery { devices: vec![dev_a.clone(), dev_b.clone()], refreshing: false },
        mock.clone(),
    ));
    let out = snapshot(&ctx, &mut app);
    let dev_a_pos = find_text(&out, "Pixel 8").unwrap();
    click(&ctx, &mut app, dev_a_pos);
    let out = snapshot(&ctx, &mut app);
    let send_pos = find_text(&out, "Send").expect("Send button visible");
    click(&ctx, &mut app, send_pos);
    assert!(app.localsend_chooser.is_none());
    wait_until(&ctx, &mut app, |a| a.localsend_transfers.is_empty() && !a.toasts.is_empty());
    assert_eq!(mock.lock().send_calls, vec![(vec![movie.clone()], "fp-a".into())]);

    // Actual Enter key (without Cancel/Refresh focused) sends selected device once.
    mock.lock().send_calls.clear();
    mock.lock().send_results.push_back(Ok(Transfer {
        id: "tx-enter".into(),
        state: "completed".into(),
        completed: 10,
        total: 10,
        error: None,
    }));
    app.toasts.clear();
    app.localsend_chooser = Some(LocalSendChooser::with_backend(
        vec![movie.clone(), notes.clone()],
        Discovery { devices: vec![dev_a.clone(), dev_b.clone()], refreshing: false },
        mock.clone(),
    ));
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
    let _ = snapshot(&ctx, &mut app);
    key(&ctx, &mut app, Key::ArrowDown, Modifiers::NONE); // fp-a
    key(&ctx, &mut app, Key::ArrowDown, Modifiers::NONE); // fp-b
    key(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(app.localsend_chooser.is_none());
    wait_until(&ctx, &mut app, |a| a.localsend_transfers.is_empty() && !a.toasts.is_empty());
    assert_eq!(mock.lock().send_calls, vec![(vec![movie.clone(), notes.clone()], "fp-b".into())]);

    // Actual double-click on a device row sends once without real network.
    mock.lock().send_calls.clear();
    mock.lock().send_results.push_back(Ok(Transfer {
        id: "tx-dbl".into(),
        state: "completed".into(),
        completed: 10,
        total: 10,
        error: None,
    }));
    app.toasts.clear();
    app.localsend_chooser = Some(LocalSendChooser::with_backend(
        vec![movie.clone()],
        Discovery { devices: vec![dev_a.clone(), dev_b.clone()], refreshing: false },
        mock.clone(),
    ));
    // Let the earlier click expire before a deliberate double-click.
    for _ in 0..45 {
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
    }
    let out = snapshot(&ctx, &mut app);
    let dev_a_pos = find_text(&out, "Pixel 8").unwrap();
    double_click(&ctx, &mut app, dev_a_pos);
    assert!(app.localsend_chooser.is_none());
    wait_until(&ctx, &mut app, |a| a.localsend_transfers.is_empty() && !a.toasts.is_empty());
    assert_eq!(mock.lock().send_calls, vec![(vec![movie.clone()], "fp-a".into())]);
}

#[test]
fn localsend_omarchy_transfer_progress_cancel_and_outcomes() {
    use crate::app::{
        LOCALSEND_MAX_CANCELLING_POLLS, LOCALSEND_MAX_STALL_POLLS, LOCALSEND_TRANSFER_MAX_ERRORS,
        ToastKind, TransferPhase,
    };
    use crate::background::Task;
    use crate::localsend::Transfer;

    let movie = std::path::PathBuf::from("/tmp/fc_tx_movie.mp4");
    let folder = std::path::PathBuf::from("/tmp/fc_tx_folder");
    let pixel = mock_device("Pixel 8", "fp-pixel", "192.168.1.42", "Google Pixel 8", "mobile");

    let ctx = egui::Context::default();
    let mut app = App::new(Some(std::env::temp_dir().join("unused_ls_tx.png")));
    let mock = MockLocalSend::new();
    app.set_localsend_backend(mock.clone());

    let snapshot = |ctx: &egui::Context, app: &mut App| -> egui::FullOutput {
        frame(ctx, app, vec![], Modifiers::NONE);
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 750.0))),
                ..Default::default()
            },
            |ui| app.draw(ui),
        );
        out.textures_delta.clear();
        out
    };
    let find_text = |out: &egui::FullOutput, needle: &str| -> Option<Pos2> {
        out.shapes.iter().find_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t) if t.galley.job.text == needle => {
                Some(Rect::from_min_size(t.pos, t.galley.size()).center())
            }
            _ => None,
        })
    };
    let has_text_containing = |out: &egui::FullOutput, needle: &str| -> bool {
        out.shapes.iter().any(|s| match &s.shape {
            egui::epaint::Shape::Text(t) => t.galley.job.text.contains(needle),
            _ => false,
        })
    };
    let click = |ctx: &egui::Context, app: &mut App, pos: Pos2| {
        frame(ctx, app, vec![Event::PointerMoved(pos)], Modifiers::NONE);
        for pressed in [true, false] {
            frame(
                ctx,
                app,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
                Modifiers::NONE,
            );
        }
    };

    // 1. Happy path: preparing -> transferring (50%) -> completed, polling ONLY exact returned ID.
    mock.lock().send_results.push_back(Ok(Transfer {
        id: "tx-42".into(),
        state: "preparing".into(),
        completed: 0,
        total: 1_000_000,
        error: None,
    }));
    mock.lock().transfer_results.push_back(Ok(Transfer {
        id: "tx-42".into(),
        state: "transferring".into(),
        completed: 500_000,
        total: 1_000_000,
        error: None,
    }));
    mock.lock().transfer_results.push_back(Ok(Transfer {
        id: "tx-42".into(),
        state: "completed".into(),
        completed: 1_000_000,
        total: 1_000_000,
        error: None,
    }));

    app.send_with_localsend_device(vec![movie.clone()], pixel.clone());
    wait_until(&ctx, &mut app, |a| {
        a.localsend_transfers
            .first()
            .is_some_and(|t| matches!(t.phase, TransferPhase::Active(_)))
    });
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "LocalSend → Pixel 8").is_some());
    assert!(has_text_containing(&out, "Waiting for recipient…"));

    // Trigger next poll -> transferring 50%.
    app.localsend_transfers[0].next_poll_at = Some(std::time::Instant::now());
    wait_until(&ctx, &mut app, |a| {
        a.localsend_transfers
            .first()
            .and_then(|t| t.progress_fraction())
            .is_some()
    });
    let out = snapshot(&ctx, &mut app);
    assert!(has_text_containing(&out, "50%"));

    // Trigger final poll -> completed toast & card removed.
    app.localsend_transfers[0].next_poll_at = Some(std::time::Instant::now());
    wait_until(&ctx, &mut app, |a| a.localsend_transfers.is_empty());
    assert_eq!(mock.lock().transfer_calls, vec!["tx-42".to_string(), "tx-42".to_string()]);
    assert_eq!(app.toasts.len(), 1);
    assert_eq!(app.toasts[0].kind, ToastKind::Success);
    assert_eq!(app.toasts[0].text, "Sent fc_tx_movie.mp4 to Pixel 8");

    // 2. Cancellation via actual Cancel button click: no duplicate cancel calls, reports cancelled.
    app.toasts.clear();
    mock.lock().transfer_calls.clear();
    mock.lock().cancel_calls.clear();
    mock.lock().send_results.push_back(Ok(Transfer {
        id: "tx-cancel".into(),
        state: "transferring".into(),
        completed: 200,
        total: 1000,
        error: None,
    }));
    mock.lock().cancel_results.push_back(Ok(()));
    mock.lock().transfer_results.push_back(Ok(Transfer {
        id: "tx-cancel".into(),
        state: "cancelling".into(),
        completed: 200,
        total: 1000,
        error: None,
    }));
    mock.lock().transfer_results.push_back(Ok(Transfer {
        id: "tx-cancel".into(),
        state: "cancelled".into(),
        completed: 200,
        total: 1000,
        error: None,
    }));

    app.send_with_localsend_device(vec![movie.clone(), folder.clone()], pixel.clone());
    wait_until(&ctx, &mut app, |a| {
        a.localsend_transfers
            .first()
            .is_some_and(|t| t.can_cancel())
    });
    let out = snapshot(&ctx, &mut app);
    assert!(has_text_containing(&out, "2 items"));
    let cancel_pos = find_text(&out, "Cancel").expect("Cancel button visible on transfer card");
    click(&ctx, &mut app, cancel_pos);
    // Clicking again while cancelling must not duplicate cancel RPC.
    let out = snapshot(&ctx, &mut app);
    assert!(find_text(&out, "Cancelling…").is_some());
    click(&ctx, &mut app, cancel_pos);
    wait_until(&ctx, &mut app, |_| !mock.lock().transfer_calls.is_empty());
    assert_eq!(mock.lock().cancel_calls, vec!["tx-cancel".to_string()]);
    // Next poll delivers terminal "cancelled".
    if let Some(tx) = app.localsend_transfers.first_mut() {
        tx.next_poll_at = Some(std::time::Instant::now());
    }
    wait_until(&ctx, &mut app, |a| a.localsend_transfers.is_empty());
    assert_eq!(app.toasts.len(), 1);
    assert_eq!(app.toasts[0].kind, ToastKind::Info);
    assert_eq!(app.toasts[0].text, "Cancelled sending 2 items to Pixel 8");

    // 3. Cancel RPC error reports toast and re-enables retry.
    app.toasts.clear();
    mock.lock().send_results.push_back(Ok(Transfer {
        id: "tx-cerr".into(),
        state: "transferring".into(),
        completed: 10,
        total: 100,
        error: None,
    }));
    mock.lock().cancel_results.push_back(Err("daemon busy".into()));
    mock.lock().transfer_results.push_back(Ok(Transfer {
        id: "tx-cerr".into(),
        state: "transferring".into(),
        completed: 20,
        total: 100,
        error: None,
    }));
    app.send_with_localsend_device(vec![movie.clone()], pixel.clone());
    wait_until(&ctx, &mut app, |a| a.localsend_transfers.first().is_some_and(|t| t.can_cancel()));
    app.localsend_transfers[0].request_cancel(&app.wake);
    wait_until(&ctx, &mut app, |a| !a.toasts.is_empty());
    assert_eq!(app.toasts[0].kind, ToastKind::Error);
    assert_eq!(app.toasts[0].text, "Couldn't cancel LocalSend transfer to Pixel 8: daemon busy");
    assert!(app.localsend_transfers[0].can_cancel(), "failed cancel must allow retry");
    app.localsend_transfers.clear();

    // 4. Terminal / error / unknown / mismatched-id / bounded-poll outcomes.
    let cases = [
        (
            Ok(Transfer { id: "t1".into(), state: "declined".into(), completed: 0, total: 10, error: None }),
            ToastKind::Error,
            "Pixel 8 declined fc_tx_movie.mp4",
        ),
        (
            Ok(Transfer { id: "t2".into(), state: "failed".into(), completed: 0, total: 10, error: Some("broken pipe".into()) }),
            ToastKind::Error,
            "LocalSend transfer to Pixel 8 failed: broken pipe",
        ),
        (
            Ok(Transfer { id: "t3".into(), state: "failed".into(), completed: 0, total: 10, error: None }),
            ToastKind::Error,
            "LocalSend transfer to Pixel 8 failed",
        ),
        (
            Ok(Transfer { id: "t4".into(), state: "mystery".into(), completed: 0, total: 10, error: None }),
            ToastKind::Error,
            "LocalSend transfer to Pixel 8 returned an unknown status (mystery)",
        ),
        (
            Ok(Transfer { id: String::new(), state: "preparing".into(), completed: 0, total: 10, error: None }),
            ToastKind::Error,
            "Couldn't track LocalSend transfer to Pixel 8: missing transfer ID",
        ),
        (
            Err("rejected".into()),
            ToastKind::Error,
            "Couldn't start LocalSend request to Pixel 8: rejected",
        ),
        (
            Err(String::new()),
            ToastKind::Error,
            "Couldn't start LocalSend request to Pixel 8",
        ),
    ];
    for (res, expected_kind, expected_msg) in cases {
        app.toasts.clear();
        mock.lock().send_results.push_back(res);
        app.send_with_localsend_device(vec![movie.clone()], pixel.clone());
        wait_until(&ctx, &mut app, |a| a.localsend_transfers.is_empty());
        assert_eq!(app.toasts.len(), 1);
        assert_eq!(app.toasts[0].kind, expected_kind);
        assert_eq!(app.toasts[0].text, expected_msg);
    }

    // 5. Mismatched transfer ID returned by poll stops tracking cleanly.
    app.toasts.clear();
    mock.lock().send_results.push_back(Ok(Transfer {
        id: "tx-mine".into(),
        state: "preparing".into(),
        completed: 0,
        total: 10,
        error: None,
    }));
    app.send_with_localsend_device(vec![movie.clone()], pixel.clone());
    wait_until(&ctx, &mut app, |a| a.localsend_transfers.first().is_some_and(|t| t.transfer_id() == Some("tx-mine")));
    app.localsend_transfers[0].poll_task = Some(Task::done(Ok(Transfer {
        id: "tx-someone-else".into(),
        state: "transferring".into(),
        completed: 5,
        total: 10,
        error: None,
    })));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(app.localsend_transfers.is_empty());
    assert_eq!(app.toasts[0].kind, ToastKind::Error);
    assert!(app.toasts[0].text.contains("different transfer"));

    // 6. Bounded poll errors, cancelling timeout, and stall bound stop cleanly.
    app.toasts.clear();
    mock.lock().send_results.push_back(Ok(Transfer {
        id: "tx-err".into(),
        state: "transferring".into(),
        completed: 0,
        total: 100,
        error: None,
    }));
    app.send_with_localsend_device(vec![movie.clone()], pixel.clone());
    wait_until(&ctx, &mut app, |a| a.localsend_transfers.first().is_some_and(|t| t.transfer_id() == Some("tx-err")));
    for _ in 0..LOCALSEND_TRANSFER_MAX_ERRORS {
        app.localsend_transfers[0].poll_task = Some(Task::done(Err("socket gone".into())));
        frame(&ctx, &mut app, vec![], Modifiers::NONE);
    }
    assert!(app.localsend_transfers.is_empty());
    assert_eq!(app.toasts[0].kind, ToastKind::Error);
    assert_eq!(app.toasts[0].text, "Lost track of LocalSend transfer to Pixel 8: socket gone");

    app.toasts.clear();
    mock.lock().send_results.push_back(Ok(Transfer {
        id: "tx-stuck-cancel".into(),
        state: "cancelling".into(),
        completed: 0,
        total: 100,
        error: None,
    }));
    app.send_with_localsend_device(vec![movie.clone()], pixel.clone());
    wait_until(&ctx, &mut app, |a| a.localsend_transfers.first().is_some_and(|t| t.transfer_id() == Some("tx-stuck-cancel")));
    app.localsend_transfers[0].cancelling_polls = LOCALSEND_MAX_CANCELLING_POLLS - 1;
    app.localsend_transfers[0].poll_task = Some(Task::done(Ok(Transfer {
        id: "tx-stuck-cancel".into(),
        state: "cancelling".into(),
        completed: 0,
        total: 100,
        error: None,
    })));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(app.localsend_transfers.is_empty());
    assert_eq!(app.toasts[0].kind, ToastKind::Error);
    assert!(app.toasts[0].text.contains("confirm cancellation"));

    app.toasts.clear();
    mock.lock().send_results.push_back(Ok(Transfer {
        id: "tx-stall".into(),
        state: "preparing".into(),
        completed: 0,
        total: 100,
        error: None,
    }));
    app.send_with_localsend_device(vec![movie.clone()], pixel.clone());
    wait_until(&ctx, &mut app, |a| a.localsend_transfers.first().is_some_and(|t| t.transfer_id() == Some("tx-stall")));
    app.localsend_transfers[0].stall_polls = LOCALSEND_MAX_STALL_POLLS - 1;
    app.localsend_transfers[0].poll_task = Some(Task::done(Ok(Transfer {
        id: "tx-stall".into(),
        state: "preparing".into(),
        completed: 0,
        total: 100,
        error: None,
    })));
    frame(&ctx, &mut app, vec![], Modifiers::NONE);
    assert!(app.localsend_transfers.is_empty());
    assert_eq!(app.toasts[0].kind, ToastKind::Error);
    assert!(app.toasts[0].text.contains("no status updates"));
}

