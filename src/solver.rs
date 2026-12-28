//! Single-job extraction, focus measurement and plate solving.
use super::*;

/// Wall-clock budget for a single live plate-solve attempt.
///
/// Measured against real captures: a solve that is going to succeed lands well
/// under this (0.5–6 ms), while one with no possible match runs until stopped —
/// pattern combinations grow as C(n,4), so a few thousand read-noise centroids
/// never terminate on their own. tetra3 honors this to the millisecond.
const SOLVE_TIMEOUT_MS: u64 = 10;

/// How far the previous solution may be off when it seeds the next solve, as a
/// cone radius in radians.
///
/// tetra3 gathers every catalog star within the field plus this margin, so on
/// a deep database a generous margin is the whole cost of a locked solve: on a
/// 3.3° field with a magnitude-14 database, 2° took 8 ms where 0.5° took 2 ms
/// and a blind solve 2.5 ms. What the hint has to cover is the drift between
/// two frames, which is a small part of a field unless the mount is slewing;
/// a tenth of the field does that at any focal length, and a hint that misses
/// costs only the blind solve tetra3 falls back to.
pub(super) fn hint_uncertainty_rad(fov_rad: f32) -> f32 {
    const FRACTION_OF_FOV: f32 = 0.1;
    let (min, max) = (0.05_f32.to_radians(), 2.0_f32.to_radians());
    if fov_rad.is_finite() {
        (fov_rad * FRACTION_OF_FOV).clamp(min, max)
    } else {
        max
    }
}

/// One frame's work for the plate-solve worker: extract centroids, then solve
/// them if a database is loaded.
pub(super) struct SolveJob {
    generation: u64,
    mono: Arc<Vec<f32>>,
    width: u32,
    height: u32,
    centroid_config: tetra3::CentroidExtractionConfig,
    /// `None` when no database is loaded — the worker still extracts, so the
    /// centroid overlay and star count keep working without a solver.
    solve: Option<SolveParams>,
    /// Focus measurement to run on this frame's centroids.
    #[cfg(feature = "focus")]
    focus: Option<focus::FocusConfig>,
    /// Focuser `(position, moving)` when this frame was dispatched, so the
    /// measurement comes back tagged with where the focuser was.
    #[cfg(feature = "focus")]
    focuser: Option<(i32, bool)>,
}

/// Solver inputs, snapshotted on the UI thread at dispatch time.
struct SolveParams {
    db: Arc<tetra3::SolverDatabase>,
    fov_rad: f32,
    fov_max_error: Option<f32>,
    attitude_hint: Option<tetra3::Quaternion>,
    camera_model: Option<tetra3::CameraModel>,
}

/// One frame's results. Centroids travel with their solve so
/// `matched_centroid_indices` always indexes the centroids it was solved from.
pub(super) struct SolveOutput {
    generation: u64,
    centroids: Vec<tetra3::Centroid>,
    /// tetra3's reason when extraction failed (`centroids` is then empty).
    extract_error: Option<String>,
    /// PSF width tetra3 measured from the frame's bright stars.
    psf_sigma_estimate: Option<f32>,
    extract_ms: f32,
    solve: Option<tetra3::SolveResult>,
    /// Every centroid identified against the catalog, when the frame solved.
    field_match: Option<starmatch::FieldMatch>,
    #[cfg(feature = "focus")]
    focus: Option<focus::FocusSample>,
    #[cfg(feature = "focus")]
    focuser: Option<(i32, bool)>,
}

/// Bring extraction settings into the range tetra3 accepts. The sliders
/// already stay inside it; this covers settings read from a file. Limits that
/// cannot be met are switched off rather than guessed at.
pub(super) fn sanitize_centroid_config(cfg: &mut tetra3::CentroidExtractionConfig) {
    let def = tetra3::CentroidExtractionConfig::default();
    if !cfg.sigma_threshold.is_finite() || cfg.sigma_threshold <= 0.0 {
        cfg.sigma_threshold = def.sigma_threshold;
    }
    if !cfg.psf_sigma.is_finite() || cfg.psf_sigma <= 0.0 || cfg.psf_sigma > 10.0 {
        cfg.psf_sigma = def.psf_sigma;
    }
    cfg.bg_block_size = cfg.bg_block_size.max(1);
    if cfg.max_elongation.is_some_and(|v| v.is_nan() || v < 1.0) {
        cfg.max_elongation = None;
    }
}

/// Long-lived worker running extraction and solving off the UI thread. One
/// thread for the life of the app rather than one per frame: at full sensor
/// resolution a single job is ~100 ms of work, and the UI must stay responsive
/// throughout.
pub(super) fn spawn_solve_worker() -> (Sender<SolveJob>, Receiver<SolveOutput>) {
    let (job_tx, job_rx) = bounded::<SolveJob>(1);
    let (out_tx, out_rx) = bounded::<SolveOutput>(1);
    thread::spawn(move || {
        // Keeps the extractor's full-frame working buffers between frames
        // instead of allocating and first-touching them per job.
        let mut extractor = tetra3::CentroidExtractor::new();
        // Ends when the app drops the job sender.
        while let Ok(job) = job_rx.recv() {
            let t0 = Instant::now();
            // `detection_binning` stays at tetra3's automatic choice: detect on
            // the 2×2-binned frame once the PSF is wide enough to lose nothing.
            let (centroids, extract_error, psf_sigma_estimate) = match extractor.extract_from_raw(
                &job.mono,
                job.width,
                job.height,
                &job.centroid_config,
            ) {
                Ok(r) => (r.centroids, None, r.psf_sigma_estimate),
                Err(e) => (Vec::new(), Some(e.to_string()), None),
            };
            let extract_ms = t0.elapsed().as_secs_f32() * 1000.0;

            // Focus figures ride on the same frame and centroids. A few
            // thousand pixels of arithmetic; nothing next to extraction.
            #[cfg(feature = "focus")]
            let focus = job.focus.as_ref().map(|cfg| {
                let stars: Vec<focus::Star> = centroids
                    .iter()
                    .map(|c| focus::Star {
                        x: c.x,
                        y: c.y,
                        mass: c.mass.unwrap_or(0.0),
                        // The overlay ellipse axes are 3σ; undo that for the
                        // window size. The ratio is scale-free.
                        sigma: c.shape.map(|m| overlays::cov_to_ellipse(m).0 / 3.0),
                        elongation: c.shape.map(|m| {
                            let (a, b, _) = overlays::cov_to_ellipse(m);
                            if b > 0.0 {
                                a / b
                            } else {
                                f32::INFINITY
                            }
                        }),
                    })
                    .collect();
                focus::measure(&job.mono, job.width, job.height, &stars, cfg)
            });

            let solve = job.solve.map(|p| {
                let mut cfg = tetra3::SolveConfig::new(p.fov_rad, job.width, job.height);
                cfg.fov_max_error_rad = p.fov_max_error;
                // Live tracking: a solve that cannot finish in a few ms is not
                // worth finishing — the next frame is along shortly. Bounds the
                // pathological case (thousands of read-noise centroids never
                // matching, which otherwise burns a full core on every frame)
                // without capping the centroid count real solves depend on.
                cfg.solve_timeout_ms = Some(SOLVE_TIMEOUT_MS);
                if let Some(cam) = p.camera_model {
                    cfg.camera_model = cam;
                }
                if let Some(q) = p.attitude_hint {
                    cfg.attitude_hint = Some(q);
                    cfg.hint_uncertainty_rad = hint_uncertainty_rad(p.fov_rad);
                }
                let result = p.db.solve_from_centroids(&centroids, &cfg);
                // The solver only compares its brightest few centroids with
                // the catalog; identify the rest through the solution.
                let field = result
                    .as_ref()
                    .ok()
                    .map(|sol| starmatch::match_field(&centroids, sol, &p.db));
                (result, field)
            });
            let (solve, field_match) = match solve {
                Some((result, field)) => (Some(result), field),
                None => (None, None),
            };

            let out = SolveOutput {
                generation: job.generation,
                centroids,
                extract_error,
                psf_sigma_estimate,
                extract_ms,
                solve,
                field_match,
                #[cfg(feature = "focus")]
                focus,
                #[cfg(feature = "focus")]
                focuser: job.focuser,
            };
            if out_tx.send(out).is_err() {
                break;
            }
        }
    });
    (job_tx, out_rx)
}

impl ViewerApp {
    pub(super) fn reset_solve(&mut self) {
        #[cfg(all(feature = "focus", has_focuser))]
        self.abort_autofocus();
        self.solve_generation = self.solve_generation.wrapping_add(1);
        self.psf_sigma_estimate = None;
        self.centroid_time_ms = 0.0;
        #[cfg(feature = "focus")]
        self.focus_history.reset();
        self.last_solve = None;
        self.last_field_match = None;
        self.extract_error = None;
        self.last_centroids.clear();
        self.centroid_count = 0;
        self.overlay_items.clear();
        #[cfg(feature = "focus")]
        {
            self.focus_last = None;
        }

        self.poll_recording();
    }
    pub(super) fn poll_solve(&mut self) {
        // Collect the solve worker's last completed frame. Done on every UI
        // update rather than only when a camera frame arrives, so `solve_busy`
        // (and the "Solving…" indicator) reflects the worker, not the frame rate.
        // Centroids and solve arrive together, so matched indices stay aligned.
        if let Ok(out) = self.solve_rx.try_recv() {
            self.solve_busy = false;
            // An earlier session can finish after a switch or a rapid off/on.
            if self.solve_enabled && out.generation == self.solve_generation {
                self.centroid_time_ms = out.extract_ms;
                self.extract_error = out.extract_error;
                self.psf_sigma_estimate = out.psf_sigma_estimate;
                self.centroid_count = out.centroids.len();
                self.last_centroids = out.centroids;
                // Index-aligned with the centroids, so it is replaced with
                // them even when this frame brought no solution.
                self.last_field_match = out.field_match;
                #[cfg(feature = "focus")]
                if let Some(sample) = out.focus {
                    self.focus_history
                        .push(&sample, out.focuser.map(|(p, _)| p));
                    #[cfg(has_focuser)]
                    self.autofocus_sample(out.focuser, sample.hfr_px);
                    self.focus_last = Some(sample);
                }
                if let Some(result) = out.solve {
                    // Update FOV estimate from successful solve
                    if let Ok(ref sol) = result {
                        self.fov_estimate_deg = sol.fov_rad.to_degrees();
                    }
                    self.last_solve = Some(result);
                }
            }
        }
    }
    /// Hand this frame to the solve worker, unless it is still busy with the
    /// previous one — in which case this frame is skipped rather than queued, so
    /// the pipeline always works on recent data instead of falling behind.
    pub(super) fn maybe_dispatch_solve(&mut self, mono: &Pixels, w: u32, h: u32, bit_depth: u8) {
        if self.solve_busy {
            return;
        }
        // The worker needs owned `f32`. A U16 frame is widened here, after the
        // busy check so a skipped frame costs nothing, and gets its own Arc so
        // it never pins the pooled u16 buffer.
        let mono = mono.to_f32_arc();

        // Solver inputs, if a database is loaded. Without one the worker still
        // extracts, so centroid overlays keep working.
        let solve = self.solver_db.as_ref().map(|db| {
            // Use previous solve's FOV if available, otherwise user estimate
            let prev_solution = self.last_solve.as_ref().and_then(|s| s.as_ref().ok());
            let prev_locked = prev_solution.is_some();
            SolveParams {
                db: db.clone(),
                fov_rad: prev_solution
                    .map(|s| s.fov_rad)
                    .unwrap_or_else(|| self.fov_estimate_deg.to_radians()),
                // Wide FOV tolerance for initial solve, tight once we have a lock
                fov_max_error: Some(if prev_locked { 2.0_f32 } else { 10.0_f32 }.to_radians()),
                // Seed tracking-mode solve with previous attitude when locked.
                attitude_hint: prev_solution.map(|s| s.qicrs2cam),
                camera_model: self.camera_model.clone(),
            }
        });

        // Focus: stars whose peak reaches ~95% of full scale are treated as
        // clipped. Judged on the frame the worker sees, so a background-
        // subtracted frame is slightly lenient; the cores it lets through
        // are already flat and drop out on the elongation cut or read wide.
        #[cfg(feature = "focus")]
        let focus_cfg = focus::FocusConfig {
            saturation: Some(0.95 * ((1u64 << bit_depth) - 1) as f32),
            roi: if self.focus_use_roi {
                self.image_viewer.roi_rect
            } else {
                None
            },
            ..Default::default()
        };
        #[cfg(not(feature = "focus"))]
        let _ = bit_depth;

        let job = SolveJob {
            generation: self.solve_generation,
            mono,
            width: w,
            height: h,
            centroid_config: self.centroid_config.clone(),
            solve,
            #[cfg(feature = "focus")]
            focus: Some(focus_cfg),
            #[cfg(feature = "focus")]
            focuser: self.focuser_snapshot(),
        };
        if self.solve_tx.try_send(job).is_ok() {
            self.solve_busy = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_success_cannot_restore_lock_after_switch() {
        let mut app = ViewerApp::idle(Default::default());
        app.solve_enabled = true;
        let solution = || {
            Ok(wcs::tests::synthetic_solution(
                640,
                480,
                false,
                0.,
                [0., 0.],
            ))
        };
        app.last_solve = Some(solution());
        let (tx, rx) = bounded(1);
        app.solve_rx = rx;
        app.solve_busy = true;
        let generation = app.solve_generation;
        app.stop_capture();
        assert!(app.last_solve.is_none());
        let result = |generation| SolveOutput {
            generation,
            centroids: Vec::new(),
            extract_error: None,
            psf_sigma_estimate: None,
            extract_ms: 1.,
            solve: Some(solution()),
            field_match: None,
            #[cfg(feature = "focus")]
            focus: None,
            #[cfg(feature = "focus")]
            focuser: None,
        };
        tx.send(result(generation)).unwrap();
        app.poll_solve();
        assert!(!app.solve_busy);
        assert!(app.last_solve.is_none());
        tx.send(result(app.solve_generation)).unwrap();
        app.poll_solve();
        assert!(matches!(app.last_solve, Some(Ok(_))));
    }
}
