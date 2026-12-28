//! UI settings, plate-solver configuration and solver database provisioning.
use super::*;

impl ViewerApp {
    /// Restore remembered display and layout settings. Window geometry is
    /// applied in `main` before the window exists; here only the in-app state.
    pub(super) fn apply_ui_config(&mut self, cfg: &UiConfig) {
        if let Some(t) = cfg.theme.as_deref().and_then(|n| widgets::UiTheme::ALL.iter().find(|(_, l)| *l == n)) {
            self.ui_theme = t.0;
        }
        if let Some(k) = cfg.colormap.as_deref().and_then(|n| ColormapKind::ALL.iter().find(|k| k.name() == n)) {
            self.colormap = Colormap::new(*k);
        }
        if let Some(m) = cfg.scale_mode.as_deref().and_then(|n| ScaleMode::ALL.iter().find(|(_, l)| *l == n)) {
            self.scale_mode = m.0;
        }
        if let Some(t) = cfg.transfer.as_deref().and_then(|n| imageview::TransferFn::ALL.iter().find(|(_, l)| *l == n)) {
            self.display_params.transfer = t.0;
        }
        if let Some(g) = cfg.gamma.filter(|g| g.is_finite() && *g > 0.0) {
            self.display_params.gamma = g;
        }
        if let Some(v) = cfg.show_axes { self.display_params.show_axes = v; }
        if let Some(v) = cfg.show_colorbar { self.display_params.show_colorbar = v; }
        if let Some(v) = cfg.side_panel_open { self.side_panel_open = v; }
        if let Some(w) = cfg.side_panel_width.filter(|w| (120.0..=800.0).contains(w)) {
            self.side_panel_width = w;
        }
        if let Some(t) = cfg.bottom_tab.as_deref().and_then(BottomTab::from_name) {
            self.bottom_tab = t;
        }
        if let Some(v) = cfg.bottom_panel_open { self.bottom_panel_open = v; }
        if let Some(h) = cfg.bottom_panel_height.filter(|h| (120.0..=900.0).contains(h)) {
            self.bottom_panel_height = h;
        }
        #[cfg(all(feature = "focus", has_focuser))]
        {
            if let Some(v) = cfg.af_step.filter(|v| *v > 0) { self.af_cfg.step = v; }
            if let Some(v) = cfg.af_points_per_side.filter(|v| (1..=20).contains(v)) { self.af_cfg.points_per_side = v; }
            if let Some(v) = cfg.af_frames_per_point.filter(|v| (1..=20).contains(v)) { self.af_cfg.frames_per_point = v; }
            if let Some(v) = cfg.af_settle_frames.filter(|v| *v <= 10) { self.af_cfg.settle_frames = v; }
            if let Some(v) = cfg.af_overshoot.filter(|v| *v >= 0) { self.af_cfg.overshoot = v; }
        }
    }

    pub(super) fn ui_config(&self) -> UiConfig {
        let label = |theme: widgets::UiTheme| widgets::UiTheme::ALL.iter().find(|(t, _)| *t == theme).map(|(_, l)| l.to_string());
        UiConfig {
            theme: label(self.ui_theme),
            colormap: Some(self.colormap.kind.name().to_string()),
            scale_mode: ScaleMode::ALL.iter().find(|(m, _)| *m == self.scale_mode).map(|(_, l)| l.to_string()),
            transfer: imageview::TransferFn::ALL.iter().find(|(t, _)| *t == self.display_params.transfer).map(|(_, l)| l.to_string()),
            gamma: Some(self.display_params.gamma),
            show_axes: Some(self.display_params.show_axes),
            show_colorbar: Some(self.display_params.show_colorbar),
            side_panel_open: Some(self.side_panel_open),
            side_panel_width: Some(self.side_panel_width),
            bottom_tab: Some(self.bottom_tab.name().to_string()),
            bottom_panel_open: Some(self.bottom_panel_open),
            bottom_panel_height: Some(self.bottom_panel_height),
            window_size: self.window_geometry.map(|(size, _)| size),
            window_pos: self.window_geometry.map(|(_, pos)| pos),
            #[cfg(feature = "eaf")]
            eaf_connect: Some(self.focuser.as_ref().is_some_and(|f| !f.is_camera_bound())),
            #[cfg(not(feature = "eaf"))]
            eaf_connect: None,
            #[cfg(all(feature = "focus", has_focuser))]
            af_step: Some(self.af_cfg.step),
            #[cfg(all(feature = "focus", has_focuser))]
            af_points_per_side: Some(self.af_cfg.points_per_side),
            #[cfg(all(feature = "focus", has_focuser))]
            af_frames_per_point: Some(self.af_cfg.frames_per_point),
            #[cfg(all(feature = "focus", has_focuser))]
            af_settle_frames: Some(self.af_cfg.settle_frames),
            #[cfg(all(feature = "focus", has_focuser))]
            af_overshoot: Some(self.af_cfg.overshoot),
            #[cfg(not(all(feature = "focus", has_focuser)))]
            af_step: None,
            #[cfg(not(all(feature = "focus", has_focuser)))]
            af_points_per_side: None,
            #[cfg(not(all(feature = "focus", has_focuser)))]
            af_frames_per_point: None,
            #[cfg(not(all(feature = "focus", has_focuser)))]
            af_settle_frames: None,
            #[cfg(not(all(feature = "focus", has_focuser)))]
            af_overshoot: None,
        }
    }

    #[cfg(feature = "starsolve")]
    fn config_path() -> std::path::PathBuf {
        let dir = dirs::config_dir().unwrap_or_else(|| std::path::PathBuf::from(".")).join("astroviewer");
        let _ = std::fs::create_dir_all(&dir);
        dir.join("config.json")
    }

    #[cfg(feature = "starsolve")]
    pub(super) fn save_config(&self) {
        let cfg = SavedConfig {
            solver_db_path: self.solver_db_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            fov_estimate_deg: self.fov_estimate_deg,
            snr_threshold: self.centroid_config.sigma_threshold,
            psf_sigma: self.centroid_config.psf_sigma,
            max_pixels: self.centroid_config.max_pixels,
            max_centroids: self.centroid_config.max_centroids,
            bg_block_size: self.centroid_config.bg_block_size,
            max_elongation: self.centroid_config.max_elongation,
            reject_hot_pixels: self.centroid_config.reject_hot_pixels,
            camera_model_path: self.camera_model_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            solve_enabled: self.solve_enabled,
        };
        if let Ok(json) = serde_json::to_string_pretty(&cfg) {
            let _ = std::fs::write(Self::config_path(), json);
        }
    }

    /// Gaia catalog bundled with packaged builds; the default database is
    /// generated from it on first run.
    #[cfg(feature = "starsolve")]
    const GAIA_CATALOG_FILENAME: &'static str = "gaia_merged.bin";

    /// Cached generated database filename. Encodes the generation parameters so
    /// that changing them produces a new file (old one is simply ignored).
    #[cfg(feature = "starsolve")]
    const GENERATED_SOLVER_FILENAME: &'static str = "solver_fov5-50_mag85.bin";

    /// Parameters used to generate the default database from the Gaia catalog.
    #[cfg(feature = "starsolve")]
    fn solver_gen_config() -> tetra3::GenerateDatabaseConfig {
        tetra3::GenerateDatabaseConfig {
            min_fov_deg: Some(5.0),
            max_fov_deg: 50.0,
            star_max_magnitude: Some(8.5),
            epoch_proper_motion_year: Some(2026.0),
            verification_stars_per_fov: 250,
            patterns_per_lattice_field: 100,
            ..Default::default()
        }
    }

    #[cfg(feature = "starsolve")]
    pub(super) fn load_config(&mut self) {
        let config_path = Self::config_path();
        if let Ok(data) = std::fs::read_to_string(&config_path) {
            if let Ok(cfg) = serde_json::from_str::<SavedConfig>(&data) {
                if (1.0..=60.0).contains(&cfg.fov_estimate_deg) {
                    self.fov_estimate_deg = cfg.fov_estimate_deg;
                }
                self.centroid_config.sigma_threshold = cfg.snr_threshold;
                self.centroid_config.psf_sigma = cfg.psf_sigma;
                self.centroid_config.max_pixels = cfg.max_pixels;
                self.centroid_config.max_centroids = cfg.max_centroids;
                self.centroid_config.bg_block_size = cfg.bg_block_size;
                self.centroid_config.max_elongation = cfg.max_elongation;
                self.centroid_config.reject_hot_pixels = cfg.reject_hot_pixels;
                // A hand-edited or older file may hold values the sliders
                // can no longer produce.
                sanitize_centroid_config(&mut self.centroid_config);
                self.solve_enabled = cfg.solve_enabled;

                if !cfg.solver_db_path.is_empty() && std::path::Path::new(&cfg.solver_db_path).exists() {
                    self.load_solver_db(std::path::Path::new(&cfg.solver_db_path), true);
                }

                if !cfg.camera_model_path.is_empty() && std::path::Path::new(&cfg.camera_model_path).exists() {
                    match tetra3::CameraModel::load_from_file(&cfg.camera_model_path) {
                        Ok(cam) => {
                            self.add_log(LogEntry::info(format!(
                                "Camera model loaded: f={:.1}px, {}x{}, FOV {:.2}°",
                                cam.focal_length_px, cam.image_width, cam.image_height, cam.fov_deg(),
                            )));
                            self.fov_estimate_deg = cam.fov_deg() as f32;
                            self.camera_model = Some(cam);
                            self.camera_model_path = Some(std::path::PathBuf::from(&cfg.camera_model_path));
                        }
                        Err(e) => {
                            self.add_log(LogEntry::error(format!("Camera model load failed: {}", e)));
                        }
                    }
                }
            }
        }

        if self.db_load.is_none() {
            self.provision_default_solver_db(None);
        }
    }

    /// Provision a plate-solver database when the saved config didn't load
    /// one (first run, a missing/relocated file, or one that failed to load).
    /// Prefer a previously generated cache; otherwise offer to build it from
    /// the bundled Gaia catalog. This keeps plate solving working fully
    /// offline. `failed` is a path that just failed to load, not retried.
    #[cfg(feature = "starsolve")]
    fn provision_default_solver_db(&mut self, failed: Option<&std::path::Path>) {
        let cache = Self::generated_solver_path();
        if cache.exists() && failed != Some(cache.as_path()) {
            self.load_solver_db(&cache, true);
        } else if let Some(catalog) = Self::default_catalog_path() {
            self.solver_catalog_path = Some(catalog);
            self.show_build_prompt = true;
        }
    }

    /// Start loading a solver database from `path` on a worker thread;
    /// [`Self::poll_solver_load`] installs it. With `fallback`, a failed
    /// load falls back to [`Self::provision_default_solver_db`].
    #[cfg(feature = "starsolve")]
    pub(super) fn load_solver_db(&mut self, path: &std::path::Path, fallback: bool) {
        if self.db_load.is_some() {
            return;
        }
        self.add_log(LogEntry::info(format!("Loading database: {}", path.display())));
        let (tx, rx) = bounded(1);
        let thread_path = path.to_path_buf();
        thread::spawn(move || {
            let result = tetra3::SolverDatabase::load_from_file(thread_path.to_str().unwrap_or(""))
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
        });
        self.db_load = Some(SolverDbLoad {
            rx,
            path: path.to_path_buf(),
            started: Instant::now(),
            fallback,
        });
    }

    /// Install a finished background database load. No-op while none is in
    /// flight or it is still running.
    #[cfg(feature = "starsolve")]
    pub(super) fn poll_solver_load(&mut self) {
        let Some(load) = self.db_load.as_ref() else {
            return;
        };
        let result = match load.rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("load thread stopped unexpectedly".to_string()),
        };
        let load = self.db_load.take().expect("checked above");
        match result {
            Ok(db) => {
                self.add_log(LogEntry::info(format!(
                    "Database loaded in {:.1}s: {} patterns, {} stars, {:.1}°–{:.1}°",
                    load.started.elapsed().as_secs_f32(),
                    db.props.num_patterns,
                    db.star_vectors.len(),
                    db.props.min_fov_rad.to_degrees(),
                    db.props.max_fov_rad.to_degrees(),
                )));
                self.solver_db_path = Some(load.path);
                self.solver_db = Some(std::sync::Arc::new(db));
            }
            Err(e) => {
                self.add_log(LogEntry::error(format!("Database load failed ({}): {}", load.path.display(), e)));
                if load.fallback {
                    self.provision_default_solver_db(Some(&load.path));
                }
            }
        }
    }

    /// Locates the Gaia catalog bundled alongside the executable, if present.
    /// Checks next to the binary (Windows/Linux packages) and the macOS app
    /// bundle's `Resources` directory.
    #[cfg(feature = "starsolve")]
    fn default_catalog_path() -> Option<std::path::PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        [
            dir.join(Self::GAIA_CATALOG_FILENAME),
            dir.join("../Resources").join(Self::GAIA_CATALOG_FILENAME),
        ]
        .into_iter()
        .find(|p| p.exists())
    }

    /// Path of the generated-and-cached default database in the app data dir.
    #[cfg(feature = "starsolve")]
    fn generated_solver_path() -> std::path::PathBuf {
        let dir = dirs::data_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("astroviewer");
        let _ = std::fs::create_dir_all(&dir);
        dir.join(Self::GENERATED_SOLVER_FILENAME)
    }

    /// Kicks off background generation of the default database from the bundled
    /// catalog. Result is polled by [`Self::poll_solver_generation`].
    #[cfg(feature = "starsolve")]
    pub(super) fn start_solver_generation(&mut self) {
        if self.gen_rx.is_some() {
            return; // already running
        }
        let Some(catalog) = self.solver_catalog_path.clone() else {
            return;
        };
        self.show_build_prompt = false;
        let cache = Self::generated_solver_path();
        let (tx, rx) = bounded(1);
        self.gen_rx = Some(rx);
        self.gen_started = Some(Instant::now());
        self.add_log(LogEntry::info("Building star database from catalog…".to_string()));
        thread::spawn(move || {
            let config = Self::solver_gen_config();
            let result = tetra3::SolverDatabase::generate_from_gaia(
                catalog.to_str().unwrap_or(""),
                &config,
            )
            .map_err(|e| e.to_string());
            // Cache to disk so subsequent launches load instantly.
            if let Ok(db) = &result {
                let _ = db.save_to_file(cache.to_str().unwrap_or(""));
            }
            let _ = tx.send(result);
        });
    }

    /// Polls the background generation thread and installs the database on
    /// completion. No-op when no generation is in flight.
    #[cfg(feature = "starsolve")]
    pub(super) fn poll_solver_generation(&mut self) {
        let Some(rx) = self.gen_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.gen_rx = None;
                let elapsed = self.gen_started.take().map_or(0.0, |t| t.elapsed().as_secs_f32());
                match result {
                    Ok(db) => {
                        self.add_log(LogEntry::info(format!(
                            "Star database built in {:.1}s: {} patterns, {} stars",
                            elapsed,
                            db.props.num_patterns,
                            db.star_vectors.len(),
                        )));
                        self.solver_db_path = Some(Self::generated_solver_path());
                        self.solver_db = Some(std::sync::Arc::new(db));
                    }
                    Err(e) => self.add_log(LogEntry::error(format!("Database build failed: {}", e))),
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                // Worker died without sending (shouldn't happen) — reset state.
                self.gen_rx = None;
                self.gen_started = None;
                self.add_log(LogEntry::error("Database build thread stopped unexpectedly".to_string()));
            }
        }
    }
}
