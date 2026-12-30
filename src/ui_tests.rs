use super::*;
use eframe::App;

fn render(ctx: &egui::Context, app: &mut ViewerApp, input: egui::RawInput) -> egui::FullOutput {
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = ctx.run_ui(input, |ui| app.ui(ui, &mut frame));
    // These tests inspect layout without a GPU texture manager.
    output.textures_delta.clear();
    output
}

#[test]
fn viewer_layout() {
    for &(theme, _) in widgets::UiTheme::ALL {
        let ctx = egui::Context::default();
        install_style(&ctx);
        let mut app = ViewerApp::idle(ctx.clone());
        app.ui_theme = theme;
        app.scale_mode = ScaleMode::Manual;
        app.recent_source = Some(CameraSource::FitsFile("sample.fits".into()));
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1100., 800.),
            )),
            ..Default::default()
        };
        let mut output = render(&ctx, &mut app, input);
        for _ in 0..3 {
            output.append(render(&ctx, &mut app, Default::default()));
        }
        let open = text_rect(&output, "Open FITS…").unwrap();
        let connect = text_rect(&output, "Connect Camera…").unwrap();
        assert!(open.right() < connect.left());
        assert!(text_rect(&output, "Reopen FITS: sample.fits").is_some());
        app.display_params.scale_max = 65535.;
        app.replace_current_frame(FrameData::from_pixels(
            pixels::Pixels::U16(Arc::new((0..4096).map(|i| (i * 15) as u16).collect())),
            64,
            64,
            16,
        ));
        for _ in 0..3 {
            output.append(render(&ctx, &mut app, Default::default()));
        }
        assert!(text_rect(&output, "Open FITS…").is_none());
        assert!(text_rect(&output, "64×64").is_some());
        assert!(text_rect(&output, "0.0 fps").is_some());
        assert!(text_rect(&output, "FPS").is_none());
        assert!(text_rect(&output, "Fit").is_some());
    }
}

#[test]
fn replacing_fits_load_discards_queued_preview_and_late_result() {
    let mut app = ViewerApp::idle(egui::Context::default());
    let (old_tx, preview) = bounded(1);
    let (result_tx, result) = bounded(1);
    app.attach_fits(FitsLoad { path: "old.fits".into(), preview, result });
    let frame = || FrameData::from_pixels(pixels::Pixels::U16(Arc::new(vec![1; 4])), 2, 2, 16);
    old_tx.send(frame()).unwrap();

    let (new_tx, preview) = bounded(1);
    let (_result_tx, result) = bounded(1);
    app.attach_fits(FitsLoad { path: "new.fits".into(), preview, result });
    assert!(result_tx.try_send(Err("old error".into())).is_err());
    app.poll_fits_load();
    assert!(app.frame_rx.is_empty());
    assert!(app.pending_fits_load.is_some());

    new_tx.send(frame()).unwrap();
    app.poll_fits_load();
    assert!(app.frame_rx.recv_timeout(std::time::Duration::from_secs(2)).is_ok());
}

#[test]
fn hidden_sidebar_consumes_cancelled_file_picker() {
    let ctx = egui::Context::default();
    install_style(&ctx);
    let mut app = ViewerApp::idle(ctx.clone());
    app.side_panel_open = false;
    let (tx, rx) = bounded(1);
    tx.send(None).unwrap();
    app.pending_fits_path = Some(rx);
    render(&ctx, &mut app, Default::default());
    assert!(app.pending_fits_path.is_none());
    assert!(!app.side_panel_open);
}

fn text_rect(output: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
    output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
        _ => None,
    })
}

fn click(ctx: &egui::Context, app: &mut ViewerApp, pos: egui::Pos2) -> egui::FullOutput {
    for pressed in [true, false] {
        render(
            ctx,
            app,
            egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
                ..Default::default()
            },
        );
    }
    render(ctx, app, Default::default())
}

#[test]
fn sidebar_sections_toggle_independently() {
    let ctx = egui::Context::default();
    install_style(&ctx);
    let mut app = ViewerApp::idle(ctx.clone());
    render(&ctx, &mut app, Default::default());
    let output = render(&ctx, &mut app, Default::default());
    let pos = text_rect(&output, "DISPLAY").unwrap().center();
    assert!(text_rect(&output, "Auto Stretch").is_some());
    let closed = click(&ctx, &mut app, pos);
    assert!(text_rect(&closed, "Auto Stretch").is_none());
    assert!(text_rect(&closed, "Dropped").is_some());
    let opened = click(&ctx, &mut app, pos);
    assert!(text_rect(&opened, "Auto Stretch").is_some());
}

#[test]
fn repeated_still_keeps_display_cache_and_paused_scale_changes_apply() {
    let ctx = egui::Context::default();
    install_style(&ctx);
    let mut app = ViewerApp::idle(ctx.clone());
    // Feed the display receiver directly so the test never races the pump.
    let (tx, rx) = bounded(2);
    app.frame_tx = tx.into();
    app.frame_rx = rx;
    let frame = FrameData::from_pixels(
        pixels::Pixels::U16(Arc::new(vec![123; 64 * 64])),
        64,
        64,
        16,
    );
    app.frame_tx.deliver(frame.clone()).ok().unwrap();
    app.poll_frame();
    let serial = app.frame_serial;
    app.frame_tx.deliver(frame).ok().unwrap();
    app.poll_frame();
    assert_eq!(serial, app.frame_serial);
    app.scale_mode = ScaleMode::Full;
    app.apply_display_scale();
    assert_eq!(app.display_params.scale_max, 65535.);
    app.frame_tx
        .deliver(FrameData::from_pixels(
            pixels::Pixels::U16(Arc::new(vec![124; 64 * 64])),
            64,
            64,
            16,
        ))
        .ok()
        .unwrap();
    app.poll_frame();
    assert_ne!(serial, app.frame_serial);
}

#[test]
fn scale_popup_updates_a_paused_frame_without_new_pixels() {
    let ctx = egui::Context::default();
    install_style(&ctx);
    let mut app = ViewerApp::idle(ctx.clone());
    app.replace_current_frame(FrameData::from_pixels(
        pixels::Pixels::U16(Arc::new(vec![100; 64 * 64])),
        64,
        64,
        16,
    ));
    app.apply_display_scale();
    render(&ctx, &mut app, Default::default());
    let before = render(&ctx, &mut app, Default::default());
    let pos = text_rect(&before, "Auto (Min/Max)").unwrap().center();
    let popup = click(&ctx, &mut app, pos);
    let full = text_rect(&popup, "Full Range").unwrap().center();
    click(&ctx, &mut app, full);
    assert!(app.scale_mode == ScaleMode::Full);
    assert_eq!(app.display_params.scale_max, 65535.);
    assert_eq!(app.frame_serial, 0);
}

/// Includes widget layout, the open palette popup and egui tessellation.
/// Excludes GPU upload, presentation, and the background extraction worker.
#[cfg(feature = "starsolve")]
#[test]
#[ignore]
fn menu_repaint_bench() {
    for span in [1, 800] {
        println!("Pixel intensity span {span}");
        benchmark_menu(span);
    }
}

#[cfg(feature = "starsolve")]
fn benchmark_menu(span: u16) {
    let ctx = egui::Context::default();
    install_style(&ctx);
    let mut app = ViewerApp::idle(ctx.clone());
    let (w, h) = (4096, 3072);
    app.replace_current_frame(FrameData::from_pixels(
        Pixels::U16(Arc::new(
            (0..w * h).map(|i| 1024 + (i as u16 % span)).collect(),
        )),
        w,
        h,
        16,
    ));
    let stars: Vec<_> = (0..4000)
        .map(|i| tetra3::Centroid {
            x: ((i * 1777) % 4096) as f32 - 2048.,
            y: ((i * 431) % 3072) as f32 - 1536.,
            mass: Some((4001 - i) as f32),
            cov: None,
            shape: None,
        })
        .collect();
    let field = starmatch::FieldMatch {
        states: (0..4000)
            .map(|i| {
                if i < 100 {
                    starmatch::CentroidState::Solved
                } else {
                    starmatch::CentroidState::Identified
                }
            })
            .collect(),
        projections: vec![None; 4000],
        ..Default::default()
    };
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1680., 1050.),
        )),
        ..Default::default()
    };
    render(&ctx, &mut app, input);
    let out = render(&ctx, &mut app, Default::default());
    let pos = text_rect(&out, "Grayscale").unwrap().center();
    click(&ctx, &mut app, pos);
    for mode in ["hidden", "rings", "matched"] {
        app.overlays.install(overlays::Scene::build(
            &stars,
            (mode == "matched").then_some(&field),
            None,
            [w, h],
            #[cfg(feature = "focus")]
            None,
        ));
        app.overlays.settings.enabled = mode != "hidden";
        let mut elapsed = Vec::new();
        for i in 0..50 {
            let input = egui::RawInput {
                events: vec![egui::Event::PointerMoved(
                    pos + egui::vec2(0., 30. + (i % 5) as f32 * 24.),
                )],
                ..Default::default()
            };
            let start = Instant::now();
            let out = render(&ctx, &mut app, input);
            if i == 5 {
                assert!(text_rect(&out, "Viridis").is_some());
            }
            let layout = start.elapsed();
            std::hint::black_box(ctx.tessellate(out.shapes, out.pixels_per_point));
            if i >= 10 {
                elapsed.push((start.elapsed(), layout));
            }
        }
        elapsed.sort();
        println!(
            "{mode}: median {:?} (layout {:?}), p95 {:?}",
            elapsed[20].0, elapsed[20].1, elapsed[37].0
        );
    }
}

#[test]
fn histogram_grid_stays_small_as_scale_handles_expand_the_plot() {
    let ticks = egui_plot::uniform_grid_spacer(hist_grid_steps);
    for bounds in [(1023.97, 1024.03), (0., 4095.), (-100., 65535.)] {
        let marks = ticks(egui_plot::GridInput {
            bounds,
            base_step_size: 0.001,
        });
        assert!((2..=12).contains(&marks.len()), "{bounds:?}");
    }
}

#[cfg(feature = "starsolve")]
#[test]
fn plate_solve_advanced_is_opt_in_and_resettable() {
    let ctx = egui::Context::default();
    install_style(&ctx);
    ctx.all_styles_mut(|style| style.animation_time = 0.);
    let mut app = ViewerApp::idle(ctx.clone());
    app.bottom_tab = BottomTab::PlateSolve;
    app.side_panel_open = false;
    app.bottom_panel_open = true;
    app.bottom_panel_height = 360.;
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1440., 960.),
        )),
        ..Default::default()
    };
    render(&ctx, &mut app, input);
    let mut output = render(&ctx, &mut app, Default::default());
    assert!(text_rect(&output, "PSF fitting").is_none());
    assert!(text_rect(&output, "Camera gain").is_none());
    assert!(!app.centroid_config.fit_psf);
    assert_eq!(app.centroid_config.gain_e_per_adu, None);
    let mut select = |app: &mut ViewerApp, label: &str| {
        let pos = text_rect(&output, label)
            .unwrap_or_else(|| panic!("missing {label}"))
            .center();
        output = click(&ctx, app, pos);
    };
    select(&mut app, "Advanced");
    select(&mut app, "PSF fitting");
    assert!(app.centroid_config.fit_psf);
    assert_eq!(app.centroid_config.gain_e_per_adu, None);
    select(&mut app, "Camera gain");
    assert_eq!(app.centroid_config.gain_e_per_adu, Some(1.));
    app.centroid_config.gain_e_per_adu = Some(0.42);
    select(&mut app, "Camera gain");
    assert_eq!(app.centroid_config.gain_e_per_adu, None);
    select(&mut app, "Camera gain");
    assert_eq!(app.centroid_config.gain_e_per_adu, Some(0.42));
    select(&mut app, "Reset");
    assert!(!app.centroid_config.fit_psf);
    assert_eq!(app.centroid_config.gain_e_per_adu, None);
}

/// Exercise the real FITS pump, solver and egui paint output without saving
/// preferences or connecting camera hardware. Set VIEWER_TEST_FITS to a short
/// recording and VIEWER_TEST_STAR to a name visible throughout playback.
#[cfg(feature = "starsolve")]
#[test]
#[ignore]
fn fits_startup_render() {
    let path = std::env::var("VIEWER_TEST_FITS").unwrap();
    let star = std::env::var("VIEWER_TEST_STAR").unwrap();
    let ctx = egui::Context::default();
    install_style(&ctx);
    let mut app = ViewerApp::idle(ctx.clone());
    app.camera_source = CameraSource::FitsFile(path.clone().into());
    app.load_config();
    let source = fits_source::FitsSource::from_file_with_preview(&path, |_, _, _, _| {}).unwrap();
    let n = source.num_frames();
    app.fits_frames = Some(source.frames());
    let (stop, rx) = bounded(1);
    start_fits_capture(
        app.frame_tx.clone(),
        rx,
        source,
        app.fits_fps.clone(),
        app.fits_playback.clone(),
    );
    app.capture_state = CaptureState::Fits { _stop_tx: stop };
    app.capture_running = true;
    let start = Instant::now();
    let mut first = None;
    let mut blanks = 0;
    let mut changes = 0;
    let mut previous = 0;
    let mut paints = 0;
    let mut image_rect = None;
    // Two passes alone can exceed 20 seconds. Allow for database loading
    // and a slower first pass while keeping a deadline for stalled playback.
    let fps = app.fits_fps.load(Ordering::Relaxed).max(1) as u64;
    let timeout = std::time::Duration::from_secs(20 + (4 * n as u64).div_ceil(fps));
    while start.elapsed() < timeout && changes < n * 2 {
        let output = render(
            &ctx,
            &mut app,
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1680., 1050.),
                )),
                ..Default::default()
            },
        );
        let named = text_rect(&output, &star).is_some();
        if named && first.is_none() {
            first = Some(start.elapsed());
        }
        if first.is_some() {
            let image = output
                .shapes
                .iter()
                .find(|s| {
                    s.shape.texture_id() != egui::TextureId::default() && s.clip_rect.width() > 500.
                })
                .expect("image missing during playback");
            let rect = image.shape.visual_bounding_rect();
            assert_eq!(
                *image_rect.get_or_insert(rect),
                rect,
                "image shifted during playback"
            );
            paints += 1;
            if !named {
                blanks += 1;
            }
            if app.frame_serial != previous {
                changes += 1;
                previous = app.frame_serial;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    eprintln!("First label {first:?}, {changes} frames, {paints} paints, {blanks} missing labels, elapsed {:?}, {:.1} fps", start.elapsed(), app.fps);
    app.stop_capture();
    assert_eq!(changes, n * 2);
    assert_eq!(blanks, 0);
}

#[test]
fn help_menu_opens_each_page_and_escape_closes_it() {
    let ctx = egui::Context::default();
    install_style(&ctx);
    let mut app = ViewerApp::idle(ctx.clone());
    render(
        &ctx,
        &mut app,
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1100., 800.),
            )),
            ..Default::default()
        },
    );
    for (title, content) in [
        ("Quick Guide", "Open a source"),
        ("Overlay Reference", "Inspection markers"),
        ("Keyboard Shortcuts", "Files and playback"),
        ("About AstroViewer", "Core dependencies"),
    ] {
        let output = render(&ctx, &mut app, Default::default());
        let menu = text_rect(&output, "Help").unwrap().center();
        click(&ctx, &mut app, menu);
        let output = render(&ctx, &mut app, Default::default());
        let button = text_rect(&output, title).unwrap_or_else(|| panic!("missing {title}"));
        click(&ctx, &mut app, button.center());
        let output = render(&ctx, &mut app, Default::default());
        assert!(text_rect(&output, content).is_some(), "opening {title}");
        render(
            &ctx,
            &mut app,
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }],
                ..Default::default()
            },
        );
        assert!(app.help_page.is_none(), "closing {title}");
    }
}
