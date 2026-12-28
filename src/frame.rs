//! Session-local frame delivery. Recording precedes all lossy display queues.
use super::*;
#[derive(Clone)]
pub(super) struct FrameData {
    /// Shared so the plate-solve worker and the recorder can hold the pixels
    /// without copying them — at full sensor resolution this buffer is ~100 MB.
    /// Mutate via `Arc::make_mut`, which is free while the frame is still
    /// uniquely owned (i.e. before it is handed to either).
    pub(super) mono: Pixels,
    /// Playback position travels with the pixels through the display queue.
    pub(super) fits_index: Option<usize>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) hist: histogram::Histogram,
    /// Per-channel R/G/B histograms of the raw CFA mosaic, present only for
    /// color sensors streaming RAW with the pattern intact. Binned identically
    /// to `hist` so the curves overlay directly.
    pub(super) channel_hists: Option<[histogram::Histogram; 3]>,
    /// Bayer pattern name ("RGGB", …) when the pixel data itself still carries
    /// an intact mosaic — i.e. a color sensor with no hardware or superpixel
    /// binning applied. Recorded as the FITS BAYERPAT keyword so calibration
    /// software can auto-demosaic.
    pub(super) cfa: Option<&'static str>,
    pub(super) mean: f32,
    pub(super) stddev: f32,
    pub(super) bit_depth: u8,
}

impl FrameData {
    /// Build a frame from raw mono `f32` pixels, computing the histogram and
    /// stats. Used by float sources (float FITS, computed luma) and by anything
    /// that has been background-subtracted.
    #[cfg(any(feature = "svbony", feature = "toupcam"))] // RGB→luma frames from the USB SDKs
    pub(super) fn new(mono: Vec<f32>, width: u32, height: u32, bit_depth: u8) -> Self {
        let range_max = ((1u64 << bit_depth) - 1) as f32;
        // Single fused pass over the pixels for histogram + mean + stddev; the
        // range is fixed (0..bit-depth max), not data-derived.
        let (hist, mean, stddev) =
            compute_histogram_and_stats(&mono, histogram::NUM_BINS, 0.0, range_max);
        FrameData {
            fits_index: None,
            mono: Pixels::F32(Arc::new(mono)),
            width,
            height,
            hist,
            channel_hists: None,
            cfa: None,
            mean,
            stddev,
            bit_depth,
        }
    }

    /// Build a frame from native `u16` pixels — integer camera sources (GigE /
    /// INDI) stay `u16` through histogram, stats and colormap with no widening
    /// copy. The stats run directly on the `u16` slice and are identical to the
    /// f32 path (see `histogram::HistPixel`).
    #[allow(dead_code)] // only feature-gated integer sources build u16 frames
    pub(super) fn new_u16(mono: Vec<u16>, width: u32, height: u32, bit_depth: u8) -> Self {
        let range_max = ((1u64 << bit_depth) - 1) as f32;
        let (hist, mean, stddev) =
            compute_histogram_and_stats(&mono, histogram::NUM_BINS, 0.0, range_max);
        FrameData {
            fits_index: None,
            mono: Pixels::U16(Arc::new(mono)),
            width,
            height,
            hist,
            channel_hists: None,
            cfa: None,
            mean,
            stddev,
            bit_depth,
        }
    }

    /// Build a frame around an already-shared pixel buffer. FITS playback hands
    /// out the same `Arc` every loop, so a frame costs one stats pass and no copy.
    pub(super) fn from_pixels(mono: Pixels, width: u32, height: u32, bit_depth: u8) -> Self {
        let range_max = ((1u64 << bit_depth) - 1) as f32;
        let (hist, mean, stddev) = match &mono {
            Pixels::U16(v) => {
                compute_histogram_and_stats(v.as_slice(), histogram::NUM_BINS, 0.0, range_max)
            }
            Pixels::F32(v) => {
                compute_histogram_and_stats(v.as_slice(), histogram::NUM_BINS, 0.0, range_max)
            }
        };
        FrameData {
            fits_index: None,
            mono,
            width,
            height,
            hist,
            channel_hists: None,
            cfa: None,
            mean,
            stddev,
            bit_depth,
        }
    }
}

#[derive(Clone)]
pub(crate) struct FrameSender {
    display: Sender<FrameData>,
    pub(super) tap: recording::Tap,
    ctx: egui::Context,
}
impl FrameSender {
    pub(super) fn channel(ctx: egui::Context) -> (Self, Receiver<FrameData>, Arc<AtomicU64>) {
        let (frame_tx, pump_rx) = bounded::<FrameData>(2);
        let (pump_tx, frame_rx) = bounded::<FrameData>(2);
        let pump_ctx = ctx.clone();
        let pump_drops = Arc::new(AtomicU64::new(0));
        let pump_drops_thread = Arc::clone(&pump_drops);
        thread::spawn(move || {
            // Coalesce repaint requests to ~display rate: at 100+ fps a repaint
            // per frame renders far more often than the screen refreshes and
            // wastes CPU/GPU. We still repaint within one 16 ms window of a
            // frame landing (the drain keeps only the latest), so the newest
            // frame is on screen with imperceptible latency.
            const REPAINT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);
            let mut last_repaint = Instant::now() - REPAINT_INTERVAL;
            while let Ok(frame) = pump_rx.recv() {
                // Same drop-when-full semantics producers had sending directly.
                if pump_tx.try_send(frame).is_err() {
                    pump_drops_thread.fetch_add(1, Ordering::Relaxed);
                }
                let since = last_repaint.elapsed();
                if since >= REPAINT_INTERVAL {
                    pump_ctx.request_repaint();
                    last_repaint = Instant::now();
                } else {
                    // Guarantee a repaint by the end of the current window.
                    pump_ctx.request_repaint_after(REPAINT_INTERVAL - since);
                }
            }
        });

        (
            Self {
                display: frame_tx,
                tap: Default::default(),
                ctx,
            },
            frame_rx,
            pump_drops,
        )
    }
    pub(super) fn fresh(&self) -> (Self, Receiver<FrameData>, Arc<AtomicU64>) {
        Self::channel(self.ctx.clone())
    }
    #[cfg(feature = "gev")]
    pub(crate) fn can_skip_decode(&self) -> bool {
        self.display.is_full() && !self.tap.active()
    }
    /// Only display delivery is lossy. The returned status refers to display.
    pub(crate) fn deliver(
        &self,
        frame: FrameData,
    ) -> Result<(), crossbeam_channel::TrySendError<FrameData>> {
        self.tap.submit(&frame);
        self.display.try_send(frame)
    }
}
#[cfg(test)]
impl From<Sender<FrameData>> for FrameSender {
    fn from(display: Sender<FrameData>) -> Self {
        Self {
            display,
            tap: Default::default(),
            ctx: Default::default(),
        }
    }
}
