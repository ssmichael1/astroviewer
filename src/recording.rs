//! A capture-side recording tap and a bounded, streaming FITS writer.
use super::*;
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Default, Clone)]
struct Metadata {
    exptime_s: f64,
    gain: Option<f64>,
    offset: Option<f64>,
    ccd_temp: Option<f64>,
    set_temp: Option<f64>,
    wcs: Option<(u32, u32, wcs::WcsKeys)>,
    background: Option<Arc<Vec<f32>>>,
}

struct RecordedFrame {
    mono: Pixels,
    width: u32,
    height: u32,
    bit_depth: u8,
    cfa: Option<&'static str>,
    received: chrono::DateTime<chrono::Utc>,
    metadata: Metadata,
}

#[derive(Clone, Default)]
pub(super) struct Tap(Arc<Mutex<Option<(Sender<RecordedFrame>, Metadata)>>>);

impl Tap {
    #[cfg(feature = "gev")]
    pub(super) fn active(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    pub(super) fn submit(&self, frame: &FrameData) {
        // Release the lock before waiting for disk. Closing the tap prevents new
        // submissions while the writer drains all outstanding sender clones.
        let snapshot = self.0.lock().unwrap().clone();
        if let Some((tx, metadata)) = snapshot {
            // Disconnection means the writer failed. poll_recording reports it.
            let _ = tx.send(RecordedFrame {
                mono: frame.mono.clone(),
                width: frame.width,
                height: frame.height,
                bit_depth: frame.bit_depth,
                cfa: frame.cfa,
                received: chrono::Utc::now(),
                metadata,
            });
        }
    }
    fn close(&self) {
        self.0.lock().unwrap().take();
    }
}

pub(super) struct Recording {
    pub(super) started: std::time::Instant,
    pub(super) path: PathBuf,
    pub(super) written: Arc<AtomicU64>,
    writer: thread::JoinHandle<Result<()>>,
}

fn reserve(dir: &Path, stem: &str) -> std::io::Result<(PathBuf, File)> {
    for index in 0u64.. {
        let suffix = if index == 0 {
            String::new()
        } else {
            format!("-{index}")
        };
        let path = dir.join(format!("{stem}{suffix}.fits"));
        match File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

fn write_frames(
    file: File,
    instrume: Option<String>,
    rx: Receiver<RecordedFrame>,
    written: &AtomicU64,
) -> Result<()> {
    use fitskit::{FitsFile, Hdu, HeaderValue, ImageData, PixelData};
    let mut writer = std::io::BufWriter::new(file);

    let mut primary = FitsFile::with_empty_primary();
    primary
        .primary_mut()
        .header
        .set("OBJECT", HeaderValue::String("Recording".into()), None);
    if let Some(name) = instrume {
        primary
            .primary_mut()
            .header
            .set("INSTRUME", HeaderValue::String(name), Some("camera"));
    }

    primary.primary().write_to(&mut writer)?;
    for RecordedFrame {
        mut mono,
        width,
        height,
        cfa,
        bit_depth,
        received,
        metadata,
    } in rx
    {
        let Metadata {
            exptime_s,
            gain,
            offset,
            ccd_temp,
            set_temp,
            wcs,
            background,
        } = metadata;
        let wcs = wcs
            .filter(|(w, h, _)| (*w, *h) == (width, height))
            .map(|(_, _, keys)| keys);
        let mid = received - chrono::Duration::microseconds((exptime_s * 500_000.0) as i64);
        let date_obs = mid.format("%Y-%m-%dT%H:%M:%S%.3f").to_string();
        if let Some(bg) = background.filter(|bg| bg.len() == mono.len()) {
            for (px, b) in mono.make_f32_mut().iter_mut().zip(bg.iter()) {
                *px -= b;
            }
        }
        // Store as unsigned 16-bit via BZERO=32768. A U16 frame
        // converts straight from its native buffer (bit-for-bit
        // identical to the old f32 path for integer sources); an
        // F32 frame (float FITS / background-subtracted) keeps
        // the clamp(0,65535) semantics.
        let pixels_i16: Vec<i16> = match &mono {
            Pixels::U16(v) => v.iter().map(|&px| (px as i32 - 32768) as i16).collect(),
            Pixels::F32(v) => v
                .iter()
                .map(|&val| {
                    let clamped = val.clamp(0.0, 65535.0) as u16;
                    (clamped as i32 - 32768) as i16
                })
                .collect(),
        };

        let img = ImageData::new(
            vec![width as usize, height as usize],
            PixelData::I16(pixels_i16),
        );
        let mut hdu = Hdu::image_extension(img);
        hdu.header.set(
            "BZERO",
            HeaderValue::Float(32768.0),
            Some("unsigned 16-bit offset"),
        );
        hdu.header
            .set("BSCALE", HeaderValue::Float(1.0), Some("default scaling"));
        hdu.header.set(
            "DATE-OBS",
            HeaderValue::String(date_obs),
            Some("estimated mid-exposure UTC"),
        );
        hdu.header.set(
            "EXPTIME",
            HeaderValue::Float(exptime_s),
            Some("exposure time in seconds"),
        );
        hdu.header.set(
            "BITDEPTH",
            HeaderValue::Integer(bit_depth as i64),
            Some("sensor ADC bit depth"),
        );
        // Only written when the pixels still carry an intact
        // mosaic (no hardware or superpixel binning) so
        // calibration software never demosaics mono data.
        if let Some(pat) = cfa {
            hdu.header.set(
                "BAYERPAT",
                HeaderValue::String(pat.into()),
                Some("CFA order of pixel (0,0)"),
            );
            hdu.header.set(
                "XBAYROFF",
                HeaderValue::Integer(0),
                Some("CFA X phase offset"),
            );
            hdu.header.set(
                "YBAYROFF",
                HeaderValue::Integer(0),
                Some("CFA Y phase offset"),
            );
        }
        if let Some(g) = gain {
            hdu.header
                .set("GAIN", HeaderValue::Float(g), Some("camera gain setting"));
        }
        if let Some(o) = offset {
            hdu.header.set(
                "OFFSET",
                HeaderValue::Float(o),
                Some("black level / bias offset (ADU)"),
            );
        }
        if let Some(t) = ccd_temp {
            hdu.header.set(
                "CCD-TEMP",
                HeaderValue::Float(t),
                Some("sensor temperature (C)"),
            );
        }
        if let Some(t) = set_temp {
            hdu.header.set(
                "SET-TEMP",
                HeaderValue::Float(t),
                Some("cooler setpoint (C)"),
            );
        }
        if let Some(w) = wcs {
            w.write(&mut hdu.header);
        }

        hdu.write_to(&mut writer)?;
        written.fetch_add(1, Ordering::Relaxed);
    }
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(())
}

impl ViewerApp {
    /// Absolute, writable directory for recordings. Using an absolute path under
    /// the user's Documents folder (with fallbacks) matters for bundled apps:
    /// a double-clicked macOS `.app` runs with the working directory set to `/`,
    /// so a relative `data/` path is not creatable and recording silently fails.
    pub(super) fn recordings_dir() -> std::path::PathBuf {
        dirs::document_dir()
            .or_else(dirs::data_dir)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("AstroViewer")
    }

    pub(super) fn start_recording(&mut self) {
        if self.recording.is_some() {
            return;
        }
        let dir = Self::recordings_dir();
        let stem = format!(
            "astroviewer-{}",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        );
        let (path, file) = match std::fs::create_dir_all(&dir).and_then(|_| reserve(&dir, &stem)) {
            Ok(pair) => pair,
            Err(e) => {
                self.add_log(LogEntry::error(format!(
                    "Cannot start recording in {}: {e}",
                    dir.display()
                )));
                return;
            }
        };
        // Camera name for INSTRUME; file playback isn't an instrument.
        let instrume = match &self.camera_source {
            CameraSource::None | CameraSource::FitsFile(_) => None,
            #[allow(unreachable_patterns)]
            _ => Some(self.source_label()),
        };

        let (tx, rx) = bounded(16);
        let written = Arc::new(AtomicU64::new(0));
        let count = written.clone();
        let writer = thread::spawn(move || write_frames(file, instrume, rx, &count));
        *self.frame_tx.tap.0.lock().unwrap() = Some((tx, self.record_metadata()));
        self.add_log(LogEntry::info(format!(
            "Recording started: {}",
            path.display()
        )));
        self.recording = Some(Recording {
            started: std::time::Instant::now(),
            path,
            written,
            writer,
        });
    }

    pub(super) fn stop_recording(&mut self) {
        let Some(Recording {
            path,
            written,
            writer,
            ..
        }) = self.recording.take()
        else {
            return;
        };
        self.frame_tx.tap.close();
        let result = writer
            .join()
            .unwrap_or_else(|_| Err(anyhow::anyhow!("writer panicked")));
        let count = written.load(Ordering::Relaxed);
        self.add_log(match result {
            Err(e) => LogEntry::error(format!(
                "Recording failed: {} ({count} frames written): {e}",
                path.display()
            )),
            Ok(()) if count == 0 => match std::fs::remove_file(&path) {
                Ok(()) => LogEntry::info("Recording cancelled (no frames)".into()),
                Err(e) => LogEntry::error(format!(
                    "Cannot remove empty recording {}: {e}",
                    path.display()
                )),
            },
            Ok(()) => LogEntry::info(format!(
                "Recording saved: {} ({count} frames)",
                path.display()
            )),
        });
    }

    pub(super) fn poll_recording(&mut self) {
        if let Some(rec) = &self.recording {
            if rec.writer.is_finished() {
                self.stop_recording();
                return;
            }
            let snapshot = self.record_metadata();
            if let Some((_, meta)) = self.frame_tx.tap.0.lock().unwrap().as_mut() {
                *meta = snapshot;
            }
        }
    }

    fn record_metadata(&self) -> Metadata {
        // Exposure, gain, and temperatures from the active camera's controls.
        #[cfg_attr(
            not(any(feature = "svbony", feature = "gev", feature = "toupcam")),
            allow(unused_mut)
        )]
        let mut gain: Option<f64> = None;
        #[cfg_attr(
            not(any(feature = "svbony", feature = "gev", feature = "toupcam")),
            allow(unused_mut)
        )]
        let mut offset: Option<f64> = None;
        #[cfg_attr(not(feature = "toupcam"), allow(unused_mut))]
        let mut ccd_temp: Option<f64> = None;
        #[cfg_attr(not(feature = "toupcam"), allow(unused_mut))]
        let mut set_temp: Option<f64> = None;
        #[cfg(feature = "svbony")]
        if let CaptureState::SVBony {
            ref control_values, ..
        } = self.capture_state
        {
            gain = control_values
                .iter()
                .find(|(ct, _, _)| *ct == svbony::ControlType::Gain)
                .map(|(_, v, _)| *v as f64);
            offset = control_values
                .iter()
                .find(|(ct, _, _)| *ct == svbony::ControlType::BlackLevel)
                .map(|(_, v, _)| *v as f64);
        }
        #[cfg(feature = "gev")]
        if let CaptureState::Gev { ref controls, .. } = self.capture_state {
            gain = controls.iter().find(|c| c.name == "Gain").map(|c| c.fvalue);
            offset = controls
                .iter()
                .find(|c| c.name == "BlackLevel")
                .map(|c| c.fvalue);
        }
        #[cfg(feature = "toupcam")]
        if let CaptureState::Toupcam { ref controls, .. } = self.capture_state {
            gain = Some(controls.gain as f64);
            // The pedestal lives in the probe-gated Advanced table.
            offset = controls
                .advanced
                .iter()
                .find(|c| c.opt.0 == toupcam::sys::TOUPCAM_OPTION_BLACKLEVEL)
                .map(|c| c.value as f64);
            ccd_temp = controls.temperature_c.map(|t| t as f64);
            set_temp = controls.tec_on.then_some(controls.tec_target_c as f64);
        }
        #[cfg(feature = "starsolve")]
        let wcs = self
            .last_solve
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(|sol| {
                let (w, h) = (sol.camera_model.image_width, sol.camera_model.image_height);
                wcs::WcsKeys::from_solution(sol, w, h).map(|k| (w, h, k))
            });
        #[cfg(not(feature = "starsolve"))]
        let wcs = None;
        Metadata {
            exptime_s: self.capture_state.exposure_seconds(),
            gain,
            offset,
            ccd_temp,
            set_temp,
            wcs,
            background: self.bg_image.clone().filter(|_| self.bg_subtract_enabled),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collision_preserves_existing_recording() {
        let dir = std::env::temp_dir();
        let stem = format!("astroviewer-collision-{}", std::process::id());
        let (first, mut file) = reserve(&dir, &stem).unwrap();
        file.write_all(b"previous capture").unwrap();
        drop(file);
        let (second, file) = reserve(&dir, &stem).unwrap();
        drop(file);
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"previous capture");
        std::fs::remove_file(first).unwrap();
        std::fs::remove_file(second).unwrap();
    }

    #[test]
    fn saturated_display_and_slow_writer_preserve_frame_order() {
        let (display, _rx) = bounded(1);
        let sender = FrameSender::from(display);
        let (tx, rx) = bounded(1);
        *sender.tap.0.lock().unwrap() = Some((tx, Metadata::default()));
        let (path, file) = reserve(&std::env::temp_dir(), "astroviewer-writer-test").unwrap();
        let writer = thread::spawn(move || {
            let count = AtomicU64::new(0);
            write_frames(file, None, rx, &count).unwrap();
            count.load(Ordering::Relaxed)
        });
        for i in 0..40 {
            let result = sender.deliver(FrameData::new_u16(vec![i; 4], 2, 2, 12));
            assert_eq!(result.is_ok(), i == 0);
            #[cfg(feature = "gev")]
            assert!(!sender.can_skip_decode());
        }
        sender.tap.close();
        #[cfg(feature = "gev")]
        assert!(sender.can_skip_decode());
        assert_eq!(writer.join().unwrap(), 40);
        let mut preview = None;
        let mut source = fits_source::FitsSource::from_file_with_preview(
            path.to_str().unwrap(),
            |pixels, _, _, _| preview = Some(pixels),
        )
        .unwrap();
        assert!(preview.unwrap().same_storage(&source.frames().frame(0)));
        assert_eq!(source.num_frames(), 40);
        assert_eq!(source.bit_depth, 12);
        for i in 0..40 {
            assert_eq!(&*source.next_frame().as_f32(), &[i as f32; 4]);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn switching_source_detaches_old_frames_and_background() {
        let mut app = ViewerApp::idle(Default::default());
        app.bg_subtract_enabled = true;
        app.bg_image = Some(Arc::new(vec![10.; 4]));
        app.bg_hist_range = Some((-10., 20.));
        app.bg_computed_pct = Some(50.);
        let old = app.frame_tx.clone();
        app.stop_capture();
        assert!(app.record_metadata().background.is_none());
        assert!(!app.bg_subtract_enabled);
        assert!(
            app.bg_image.is_none() && app.bg_hist_range.is_none() && app.bg_computed_pct.is_none()
        );
        let (tx, rx) = bounded(2);
        *app.frame_tx.tap.0.lock().unwrap() = Some((tx, app.record_metadata()));
        let _ = old.deliver(FrameData::new_u16(vec![12; 4], 2, 2, 12));
        let _ = app
            .frame_tx
            .deliver(FrameData::new_u16(vec![25; 4], 2, 2, 12));
        assert_eq!(&*rx.try_recv().unwrap().mono.as_f32(), &[25.; 4]);
        assert!(rx.is_empty());
        let frame = app
            .frame_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        assert_eq!(&*frame.mono.as_f32(), &[25.; 4]);
    }
}
