//! Opt-in performance measurements on representative long documents: the real
//! edit, scroll, find, open/save and export paths plus a software-rendered
//! window frame. `LOOM_FRAME_BENCH=1` prints numbers; `LOOM_FRAME_BENCH=enforce`
//! also fails when a budget is exceeded.

use super::actions_tests::{test_state, text_document};
use super::*;
use std::time::Instant;

const KEYSTROKE_BUDGET_100_MS: f64 = 16.7;
const KEYSTROKE_BUDGET_400_MS: f64 = 33.0;
const RENDER_BUDGET_MS: f64 = 45.0;
const OPEN_BUDGET_400_MS: f64 = 2000.0;
/// Peak-RSS budgets in MiB (printed as `peak_rss_mb`), asserted only under
/// `LOOM_FRAME_BENCH=enforce` on macOS. Calibrated 2026-12-11 on macOS
/// M2 Pro, release, `--test-threads=1`: measured 20p=196, 100p=177,
/// 400p=392 MiB, so budgets are ~2x/2x/1.6x measured. Scenarios share one
/// test process (run order is alphabetical in libtest: 100p, 100x20 table,
/// 20p, 400p, ...), so a later reading inherits earlier allocator
/// retention; the macOS metric here is current RSS via `ps` (see
/// `peak_working_set_mb`), not a getrusage peak. Linux (VmHWM peak) and
/// Windows (PeakWorkingSet64) definitions/hosts are uncalibrated against
/// these numbers, so off macOS RSS is printed but not asserted; the time
/// budgets above remain asserted on every OS.
const RSS_BUDGET_20_PAGES_MB: f64 = 384.0;
const RSS_BUDGET_100_PAGES_MB: f64 = 384.0;
const RSS_BUDGET_400_PAGES_MB: f64 = 640.0;
/// The software renderer panics once content passes 32,767 px, and the editor's
/// text input holds the whole document, so past about this many pages a
/// software-rendered frame cannot be captured. That is a limit of the capture
/// harness (the GPU renderer is not affected); windowing the editor text is a
/// separate redesign. Long-document render timing is therefore skipped, not
/// counted as a failure.
const SOFTWARE_RENDER_MAX_PAGES: usize = 30;

fn pct(sorted: &[f64], fraction: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * fraction).round() as usize]
}

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1e3
}

fn stats(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(f64::total_cmp);
    (pct(&v, 0.5), pct(&v, 0.95), v[v.len() - 1])
}

fn parse_powershell_bytes_mb(output: &str) -> Option<f64> {
    output
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|bytes| bytes.is_finite() && *bytes >= 0.0)
        .map(|bytes| bytes / 1_048_576.0)
}

fn parse_vmhwm_mb(status: &str) -> Option<f64> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kib| kib.parse::<f64>().ok())
        .filter(|kib| kib.is_finite() && *kib >= 0.0)
        .map(|kib| kib / 1_024.0)
}

fn parse_ps_rss_mb(output: &str) -> Option<f64> {
    output
        .split_whitespace()
        .next()
        .and_then(|kib| kib.parse::<f64>().ok())
        .filter(|kib| kib.is_finite() && *kib >= 0.0)
        .map(|kib| kib / 1_024.0)
}

fn peak_working_set_mb() -> f64 {
    #[cfg(target_os = "windows")]
    {
        let pid = std::process::id();
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {pid}).PeakWorkingSet64"),
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| parse_powershell_bytes_mb(&s))
            .unwrap_or(f64::NAN)
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| parse_vmhwm_mb(&status))
            .unwrap_or(f64::NAN)
    }
    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id().to_string();
        std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| parse_ps_rss_mb(&s))
            .unwrap_or(f64::NAN)
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        f64::NAN
    }
}

#[test]
fn peak_working_set_mb_parses_all_platform_formats_and_reports_current_process() {
    assert_eq!(parse_powershell_bytes_mb("  104857600 \r\n"), Some(100.0));
    assert_eq!(
        parse_vmhwm_mb("Name:\tloom-writer\nVmHWM:\t   65536 kB\nVmRSS:\t   32768 kB\n"),
        Some(64.0)
    );
    assert_eq!(parse_ps_rss_mb("  32768\n"), Some(32.0));
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    {
        let rss = peak_working_set_mb();
        assert!(
            rss.is_finite() && rss > 0.0,
            "expected positive finite peak RSS on this host, got {rss}"
        );
    }
}

fn paragraph(n: usize) -> String {
    format!(
        "Paragraph {n} lorem ipsum dolor sit amet, consectetur dolor adipiscing elit sed do \
         eiusmod tempor incididunt ut labore et dolore magna aliqua."
    )
}

/// A document of roughly `pages` pages: paragraphs, a heading every 25th, a
/// bold run in every 7th and a comment on every 200th paragraph.
pub(super) fn build_document(pages: usize) -> WriterDocument {
    let paragraphs = pages * 20;
    let text = (0..paragraphs)
        .map(paragraph)
        .collect::<Vec<_>>()
        .join("\n");
    let mut doc = text_document(&text);
    let mut offset = 0usize;
    let mut starts = Vec::with_capacity(paragraphs);
    for n in 0..paragraphs {
        starts.push(offset);
        offset += paragraph(n).len() + 1;
    }
    for (n, &start) in starts.iter().enumerate() {
        if n % 25 == 0 {
            loom_writer_core::set_selection_heading(&mut doc, TextSelection::caret(start), 1);
        }
        if n % 7 == 0 {
            loom_writer_core::set_selection_bold(
                &mut doc,
                TextSelection::range(start + 10, start + 25),
                true,
            );
        }
    }
    for n in (0..paragraphs).step_by(200) {
        let id = doc.blocks[n].id;
        doc.add_comment_thread(id, 0, 9, "bench comment")
            .expect("comment");
    }
    doc
}

pub(super) fn setup(doc: WriterDocument) -> (WriterApp, Rc<GuiState>) {
    let dialogs = Rc::new(loom_desktop::ScriptedFileDialogs::new([], [None]));
    let (app, state) = test_state(doc, dialogs);
    wire_writer_shared_callbacks(&app, &state, None);
    app.window().set_size(PhysicalSize::new(1280, 800));
    apply_layout_breakpoints(&app, 1280);
    apply_state(&app, &state);
    (app, state)
}

/// Render one frame; `None` when Slint's software renderer panics (its glyph
/// coordinates are 16-bit, so text laid out beyond 32,767 px overflows).
fn try_render(app: &WriterApp) -> Option<f64> {
    if !RENDER_SUPPORTED.with(std::cell::Cell::get) {
        return None;
    }
    let t = Instant::now();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        snapshot_component(app, 1280.0, 800.0, 1.0).expect("frame");
    }))
    .ok()
    .map(|()| ms(t))
}

fn bench_size(pages: usize, mode: &str) {
    let built = Instant::now();
    let doc = build_document(pages);
    let build_ms = ms(built);
    let real_pages = doc
        .paginate(&doc.page.page_style())
        .map(|p| p.len())
        .unwrap_or(0);
    let render_supported = real_pages <= SOFTWARE_RENDER_MAX_PAGES;
    RENDER_SUPPORTED.with(|flag| flag.set(render_supported));

    // Layout/paginate and first render.
    let t = Instant::now();
    let (app, state) = setup(doc);
    let apply_ms = ms(t);
    let first_render_ms = try_render(&app).unwrap_or(f64::NAN);
    let t = Instant::now();
    {
        let current = state.current.borrow();
        let _ = current.paginate(&current.page.page_style());
    }
    let paginate_ms = ms(t);

    // Keystrokes in the middle of the document through the real edit callback.
    let base = state.current.borrow().editor_text();
    let mid = {
        let mut i = base.len() / 2;
        while !base.is_char_boundary(i) || base.as_bytes()[i] == b'\n' {
            i += 1;
        }
        i
    };
    let mut text = base.clone();
    let mut keys = Vec::new();
    for k in 0..200usize {
        let at = mid + k;
        text.insert(at, 'x');
        let caret = (at + 1) as i32;
        let t = Instant::now();
        app.invoke_document_edited(text.as_str().into(), caret, caret);
        keys.push(ms(t));
    }
    let (k50, k95, kmax) = stats(keys);
    assert_eq!(state.current.borrow().editor_text(), text, "edits applied");

    // Scroll callback + software-rendered frame.
    let mut scroll = Vec::new();
    let mut render = Vec::new();
    let mut render_panics = 0;
    for step in 0..60u32 {
        let y = 120.0 + step as f32 * 900.0;
        let t = Instant::now();
        app.invoke_page_scroll_changed(0.0, y);
        scroll.push(ms(t));
        match try_render(&app) {
            Some(t) => render.push(t),
            None if render_supported => render_panics += 1,
            None => {}
        }
    }
    let (s50, s95, smax) = stats(scroll);
    let (r50, r95, rmax) = if render.is_empty() {
        (f64::NAN, f64::NAN, f64::NAN)
    } else {
        stats(render)
    };

    // Open and save.
    let dir = std::env::temp_dir().join(format!("loom-writer-bench-{pages}"));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("bench.loomdoc");
    let current = state.current.borrow().clone();
    let t = Instant::now();
    crate::save_flow::save_file(&path, &current).expect("save");
    let save_ms = ms(t);
    let t = Instant::now();
    let loaded = load_file(&path).expect("open");
    let open_ms = ms(t);
    let size_kb = std::fs::metadata(&path)
        .map(|m| m.len() / 1024)
        .unwrap_or(0);
    assert_eq!(loaded.editor_text(), current.editor_text());
    let t = Instant::now();
    let _opened = setup(loaded);
    let open_apply_ms = ms(t);

    // PDF export.
    let t = Instant::now();
    let pdf = loom_writer_core::export_pdf(&current).expect("export frame benchmark PDF");
    let pdf_ms = ms(t);
    let _ = std::fs::remove_dir_all(&dir);

    // Find all: thousands of matches.
    let bar = app.global::<FindBar>();
    bar.invoke_open_requested(false);
    let t = Instant::now();
    bar.invoke_query_changed("dolor".into());
    let find_ms = ms(t);
    let match_count =
        find_bar::editor_matches(&state.current.borrow(), "dolor", Default::default()).len();
    let rss = peak_working_set_mb();
    let rss_budget_mb = if pages <= 20 {
        RSS_BUDGET_20_PAGES_MB
    } else if pages <= 100 {
        RSS_BUDGET_100_PAGES_MB
    } else {
        RSS_BUDGET_400_PAGES_MB
    };

    eprintln!(
        "WRITER_BENCH pages={pages} real_pages={real_pages} build_ms={build_ms:.0} \
         apply_state_ms={apply_ms:.1} first_render_ms={first_render_ms:.1} paginate_ms={paginate_ms:.1} \
         keystroke_ms p50={k50:.2} p95={k95:.2} max={kmax:.2}; scroll_cb_ms p50={s50:.2} p95={s95:.2} max={smax:.2}; \
         render_ms p50={r50:.2} p95={r95:.2} max={rmax:.2}; save_ms={save_ms:.1} open_ms={open_ms:.1} \
         open_apply_ms={open_apply_ms:.1} file_kb={size_kb}; pdf_ms={pdf_ms:.1} pdf_kb={}; \
         find_matches={match_count} find_update_ms={find_ms:.1}; peak_rss_mb={rss:.0} peak_rss_budget_mb={rss_budget_mb:.0}; render_panics={render_panics}/60 render_skipped_over_software_limit={}",
        pdf.len() / 1024,
        !render_supported
    );
    if mode == "enforce" {
        let key_budget = if pages <= 100 {
            KEYSTROKE_BUDGET_100_MS
        } else {
            KEYSTROKE_BUDGET_400_MS
        };
        assert!(
            k95 < key_budget,
            "{pages}p keystroke p95 {k95:.2} ms > {key_budget} ms"
        );
        if render_supported {
            assert_eq!(render_panics, 0, "{pages}p software render panicked");
            assert!(
                r95 < RENDER_BUDGET_MS,
                "{pages}p render p95 {r95:.2} ms > {RENDER_BUDGET_MS} ms"
            );
        }
        assert!(
            s95 < KEYSTROKE_BUDGET_100_MS,
            "{pages}p scroll callback p95 {s95:.2} ms"
        );
        if pages >= 400 {
            let open = open_ms + open_apply_ms;
            assert!(open < OPEN_BUDGET_400_MS, "{pages}p open {open:.0} ms");
        }
        // RSS budgets are macOS-calibrated (see constants); off macOS the
        // value above is printed for future per-OS calibration only.
        #[cfg(target_os = "macos")]
        assert!(
            rss <= rss_budget_mb,
            "{pages}p peak RSS {rss:.0} MiB exceeds {rss_budget_mb:.0} MiB"
        );
    }
}

std::thread_local! {
    /// Whether the document being measured is short enough to render in software.
    static RENDER_SUPPORTED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

#[test]
fn writer_frame_bench_20_pages() {
    if let Ok(mode) = std::env::var("LOOM_FRAME_BENCH") {
        bench_size(20, &mode);
    }
}

#[test]
fn writer_frame_bench_100_pages() {
    if let Ok(mode) = std::env::var("LOOM_FRAME_BENCH") {
        bench_size(100, &mode);
    }
}

#[test]
fn writer_frame_bench_400_pages() {
    if let Ok(mode) = std::env::var("LOOM_FRAME_BENCH") {
        bench_size(400, &mode);
    }
}

#[test]
fn writer_frame_bench_100x20_table() {
    let mode = match std::env::var("LOOM_FRAME_BENCH") {
        Ok(m) => m,
        Err(_) => return,
    };
    let mut doc = blank_document();
    let (rows, cols) = match std::env::var("LOOM_TABLE_DIMS") {
        Ok(v) => {
            let (r, c) = v.split_once('x').expect("ROWSxCOLS");
            (r.parse().unwrap(), c.parse().unwrap())
        }
        Err(_) => (100, 20),
    };
    doc.insert_table_block(0, rows, cols).expect("insert table");
    let (app, state) = setup(doc);
    let _ = try_render(&app);
    focus_page_at_launch(&app);
    let _ = try_render(&app);

    let text_before = state.current.borrow().editor_text();

    // 10 warm-up keystrokes through Window::dispatch_event
    for i in 0..10 {
        let ch = (b'0' + (i % 10) as u8) as char;
        app.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed {
                text: ch.to_string().into(),
            });
        app.window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased {
                text: ch.to_string().into(),
            });
    }

    let text_after_warmup = state.current.borrow().editor_text();
    assert_ne!(
        text_before, text_after_warmup,
        "keystrokes through Window::dispatch_event must update document"
    );

    // 100 timed samples through Window::dispatch_event
    let mut latencies = Vec::with_capacity(100);
    let mut pressed = Vec::with_capacity(100);
    for i in 0..100 {
        let ch = (b'a' + (i % 26) as u8) as char;
        let t = Instant::now();
        app.window()
            .dispatch_event(slint::platform::WindowEvent::KeyPressed {
                text: ch.to_string().into(),
            });
        pressed.push(ms(t));
        app.window()
            .dispatch_event(slint::platform::WindowEvent::KeyReleased {
                text: ch.to_string().into(),
            });
        latencies.push(ms(t));
    }
    let (pp50, _, _) = stats(pressed);
    eprintln!("WRITER_TABLE_PRESS_ONLY p50={pp50:.2}");
    let (p50, p95, max) = stats(latencies);

    eprintln!(
        "WRITER_TABLE_BENCH rows=100 cols=20 keystroke_ms p50={p50:.2} p95={p95:.2} max={max:.2}"
    );

    if mode == "enforce" || mode == "1" {
        assert!(
            p95 < KEYSTROKE_BUDGET_100_MS,
            "100x20 table keystroke p95 {p95:.2} ms > {KEYSTROKE_BUDGET_100_MS} ms"
        );
    }
}

/// Times the pieces of one keystroke on the UI thread so a failed budget can be
/// pinned to a stage. Printed with `LOOM_FRAME_BENCH=1`; asserts nothing.
#[test]
fn writer_keystroke_stage_profile() {
    if std::env::var("LOOM_FRAME_BENCH").is_err() {
        return;
    }
    for pages in [20usize, 100, 400] {
        let (app, state) = setup(build_document(pages));
        let base = state.current.borrow().clone();
        let text = base.editor_text();
        let mid = text.len() / 2;
        let mut edited = text.clone();
        edited.insert(mid, 'x');
        let stage = |name: &str, f: &mut dyn FnMut()| {
            let t = Instant::now();
            for _ in 0..5 {
                f();
            }
            eprintln!("STAGE pages={pages} {name}: {:.2} ms", ms(t) / 5.0);
        };
        stage("document clone", &mut || {
            let _ = base.clone();
        });
        stage("replace_editor_text_at", &mut || {
            let mut d = base.clone();
            let _ = d.replace_editor_text_at(&edited, Some(mid + 1));
        });
        stage("document equality", &mut || {
            let _ = base == base.clone();
        });
        stage("editor_text()", &mut || {
            let _ = base.editor_text();
        });
        stage("apply_document_with_viewport", &mut || {
            apply_document_with_viewport(&app, &base, *state.viewport.borrow());
        });
        stage("recovery::record_document", &mut || {
            let _ = recovery::record_document(&base, None);
        });
        stage("document_is_dirty", &mut || {
            let _ = document_is_dirty(&state);
        });
        stage("refresh_writer_registry", &mut || {
            refresh_writer_registry(&app, &state);
        });
        stage("reveal_caret", &mut || {
            reveal_caret(&app, &state);
        });
        stage("layout (full)", &mut || {
            let style = base.page.page_style();
            let _ = base.layout(
                &style,
                PageViewport {
                    width: style.width_pt,
                    height: style.height_pt,
                    zoom: 1.0,
                    scroll_x: 0.0,
                    scroll_y: 0.0,
                },
            );
        });
        stage("apply_state (whole)", &mut || {
            apply_state(&app, &state);
        });
        stage("projection::project (window)", &mut || {
            let _ = projection::project(&base, *state.viewport.borrow(), Some(800.0));
        });
        stage("text_counts", &mut || {
            let _ = base.text_counts();
        });
        stage("selection_announcement", &mut || {
            let _ = selection_announcement(&base, &base.selection());
        });
        stage("formatting_state_for_selection", &mut || {
            let selection = base.selection();
            let _ = formatting_state_for_selection(
                &base,
                DocumentSelection::range(selection.anchor, selection.focus),
            );
        });
        stage("retained_bytes", &mut || {
            let _ = crate::history::retained_bytes(&base, &base);
        });
        stage("apply_state_with deferred", &mut || {
            apply_state_with(&app, &state, RecoveryWrite::Deferred);
        });
        stage("apply_typing (whole keystroke)", &mut || {
            let mut next = state.current.borrow().clone();
            let at = next.selection().focus;
            let mut text = next.editor_text();
            text.insert(at, 'y');
            let _ = next.replace_editor_text_at(&text, Some(at + 1));
            apply_typing(&app, &state, next);
        });
    }
}

/// Issue #95 profile: Meeting Minutes template vs blank vs template
/// without its table, through the real keystroke callback. The shaped
/// tile cache in `render_text` keeps unchanged lines off the rasterizer;
/// this profile is where a regression shows up first.
#[test]
fn writer_meeting_template_profile() {
    if std::env::var("LOOM_FRAME_BENCH").is_err() {
        return;
    }
    let mut meeting_no_table = template_document(TemplateId::MeetingNotes);
    meeting_no_table
        .blocks
        .retain(|block| block.kind != loom_writer_core::TABLE_BLOCK_KIND);
    let variants: Vec<(&str, WriterDocument)> = vec![
        ("blank", text_document("Hello world")),
        ("meeting", template_document(TemplateId::MeetingNotes)),
        ("meeting-no-table", meeting_no_table),
        ("proposal", template_document(TemplateId::ProjectProposal)),
    ];
    for (name, doc) in variants {
        let (app, state) = setup(doc);
        let base = state.current.borrow().clone();
        eprintln!(
            "TPL {name}: blocks={} editor_len={}",
            base.blocks.len(),
            base.editor_text().len()
        );
        let stage = |label: &str, f: &mut dyn FnMut()| {
            let t = Instant::now();
            for _ in 0..20 {
                f();
            }
            eprintln!("TPL {name} {label}: {:.2} ms", ms(t) / 20.0);
        };
        stage("apply_document_with_viewport", &mut || {
            apply_document_with_viewport(&app, &base, *state.viewport.borrow());
        });
        stage("  project_document_controls", &mut || {
            formatting_actions::project_document_controls(&app, &base);
        });
        stage("  typography sync", &mut || {
            typography_actions::sync_from_document(&app, &base);
        });
        stage("  refresh_render_projection", &mut || {
            refresh_writer_render_projection(&app, &base, *state.viewport.borrow());
        });
        stage("  compute_render_projection", &mut || {
            let _ = compute_render_projection(&app, &base, *state.viewport.borrow());
        });
        stage("  project_scale_theme(app)", &mut || {
            let _ = projection::project_with_viewport_scale_and_theme(
                &base,
                *state.viewport.borrow(),
                app.get_view_width(),
                Some(app.get_page_view_height()),
                app.window().scale_factor(),
                Theme::get(&app).get_is_high_contrast(),
            );
        });
        stage("  two_up adjust (incl project)", &mut || {
            let mut p = projection::project_with_viewport_scale_and_theme(
                &base,
                *state.viewport.borrow(),
                app.get_view_width(),
                Some(app.get_page_view_height()),
                app.window().scale_factor(),
                false,
            );
            two_up::adjust_projection(&app, &base, &mut p);
        });
        stage("  find match_rects", &mut || {
            let _ = find_bar::match_rects(&app, &base);
        });
        stage("  picture_key", &mut || {
            let _ = picture_actions::picture_key(&base);
        });
        stage("  outline publish", &mut || {
            outline::publish(&app, &base);
        });
        stage("  page_setup project", &mut || {
            page_setup_actions::project(&app, &base);
        });
        stage("  revision sync_state", &mut || {
            revision_actions::sync_state(&app, &base, *state.viewport.borrow());
        });
        stage("  editor_text+counts", &mut || {
            let _ = base.editor_text();
            let _ = base.text_counts();
        });
        stage("projection::project", &mut || {
            let _ = projection::project(&base, *state.viewport.borrow(), Some(800.0));
        });
        stage("layout(full)", &mut || {
            let style = base.page.page_style();
            let _ = base.layout(
                &style,
                PageViewport {
                    width: style.width_pt,
                    height: style.height_pt,
                    zoom: 1.0,
                    scroll_x: 0.0,
                    scroll_y: 0.0,
                },
            );
        });
        // Real keystrokes through the document-edited callback.
        let mut text = base.editor_text();
        let mut keys = Vec::new();
        for _ in 0..50 {
            text.insert(0, 'x');
            let t = Instant::now();
            app.invoke_document_edited(text.as_str().into(), 1, 1);
            keys.push(ms(t));
        }
        let (k50, k95, _) = stats(keys);
        eprintln!("TPL {name} keystroke: p50={k50:.2} p95={k95:.2} ms");
    }
}

#[test]
fn writer_table_stage_profile() {
    if std::env::var("LOOM_FRAME_BENCH").is_err() {
        return;
    }
    let mut doc = blank_document();
    doc.insert_table_block(0, 100, 20).unwrap();
    let (app, state) = setup(doc);
    let base = state.current.borrow().clone();
    let stage = |name: &str, f: &mut dyn FnMut()| {
        let t = Instant::now();
        for _ in 0..10 {
            f();
        }
        eprintln!("TSTAGE {name}: {:.2} ms", ms(t) / 10.0);
    };
    let text = base.editor_text();
    let mut n = 0usize;
    let mut variants: Vec<loom_writer_core::WriterDocument> = Vec::new();
    stage("replace_editor_text_at (edit)", &mut || {
        n += 1;
        let mut edited = text.clone();
        edited.insert(4, 'x');
        let mut d = base.clone();
        let _ = d.replace_editor_text_at(&edited, Some(5));
        variants.push(d);
    });
    let mut i = 0usize;
    stage("apply edited doc (cache miss)", &mut || {
        let d = &variants[i % variants.len()];
        i += 1;
        let mut d = d.clone();
        d.blocks[0].id += i as u64 + 1000;
        apply_document_with_viewport(&app, &d, *state.viewport.borrow());
    });
    let edited_text = {
        let mut t = base.editor_text();
        t.insert(4, 'x');
        t
    };
    stage("editor_text", &mut || {
        let _ = base.editor_text();
    });
    stage("table_safe_edit", &mut || {
        let _ = base.table_safe_edit(&edited_text, Some(5));
    });
    stage("document clone", &mut || {
        let _ = base.clone();
    });
    stage("apply_document_with_viewport", &mut || {
        apply_document_with_viewport(&app, &base, *state.viewport.borrow());
    });
    stage("document_is_dirty", &mut || {
        let _ = document_is_dirty(&state);
    });
    stage("refresh_writer_registry", &mut || {
        refresh_writer_registry(&app, &state);
    });
    stage("reveal_caret", &mut || {
        reveal_caret(&app, &state);
    });
    stage("apply_state (whole)", &mut || {
        apply_state(&app, &state);
    });
}
