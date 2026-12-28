/// Bin count for every frame histogram. Fine enough that the histogram tab
/// can zoom to the data or the display range and still resolve structure
/// (16 ADU per bin for 16-bit data); the plot re-bins to the visible width.
pub const NUM_BINS: usize = 4096;

/// Histogram computation for mono image data.
#[derive(Clone)]
pub struct Histogram {
    pub edges: Vec<f32>,
    pub counts: Vec<u64>,
    pub data_min: f32,
    pub data_max: f32,
}

impl Histogram {
    #[allow(dead_code)]
    pub fn num_bins(&self) -> usize {
        self.counts.len()
    }

    /// Value at cumulative fraction `frac` in [0,1] (0.5 = median),
    /// linearly interpolated within the containing bin.
    pub fn percentile(&self, frac: f32) -> f32 {
        let total: u64 = self.counts.iter().sum();
        if total == 0 {
            return self.data_min;
        }
        let target = frac.clamp(0.0, 1.0) as f64 * total as f64;
        let mut cum = 0u64;
        for (i, &c) in self.counts.iter().enumerate() {
            if c > 0 && (cum + c) as f64 >= target {
                let within = ((target - cum as f64) / c as f64) as f32;
                return self.edges[i] + within * (self.edges[i + 1] - self.edges[i]);
            }
            cum += c;
        }
        self.data_max
    }
}

/// Display settings that show a frame's faint content: limits bracketing the
/// sky background and the bulk of the stars, and an asinh stretch pivoted on
/// the background.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoStretch {
    pub min: f32,
    pub max: f32,
    /// Asinh softening.
    pub alpha: f32,
    /// Asinh pivot: the sky background.
    pub offset: f32,
}

/// Where the black point sits, in background sigmas below the median: far
/// enough that the noise is not clipped to black.
const BLACK_SIGMAS: f32 = 2.8;
/// The white point is the 99.9th percentile, so all but the brightest star
/// cores spread across the range — but never closer than this many sigmas
/// above the median, or a frame with few stars would stretch pure noise.
const WHITE_PERCENTILE: f32 = 0.999;
const WHITE_MIN_SIGMAS: f32 = 5.0;
/// Display level the background is brought up to when the range is wide
/// enough for the asinh stretch to matter.
const BACKGROUND_LEVEL: f32 = 0.2;
/// Bounds of the alpha control.
const ALPHA_RANGE: (f32, f32) = (0.1, 1000.0);

impl Histogram {
    /// Robust background level and noise: the median, and half the spread
    /// between the 16th and 84th percentiles (one sigma for a Gaussian, and
    /// unmoved by the small fraction of pixels that are stars).
    pub fn background(&self) -> (f32, f32) {
        let median = self.percentile(0.5);
        let sigma = 0.5 * (self.percentile(0.8413) - self.percentile(0.1587));
        (median, sigma.max(0.0))
    }

    /// Limits and stretch that make the frame's faint content visible, or
    /// `None` for an empty or constant frame.
    pub fn auto_stretch(&self) -> Option<AutoStretch> {
        if self.counts.iter().all(|&c| c == 0) || self.data_max.partial_cmp(&self.data_min) != Some(std::cmp::Ordering::Greater) {
            return None;
        }
        let (median, sigma) = self.background();
        // A histogram bin is the finest noise it can resolve.
        let bin = (self.edges.last()? - self.edges.first()?) / self.counts.len().max(1) as f32;
        let sigma = sigma.max(0.25 * bin);

        let min = (median - BLACK_SIGMAS * sigma).max(self.data_min);
        let max = self
            .percentile(WHITE_PERCENTILE)
            .max(median + WHITE_MIN_SIGMAS * sigma)
            .min(self.data_max);
        if max.partial_cmp(&min) != Some(std::cmp::Ordering::Greater) {
            return None;
        }
        let pivot = ((median - min) / (max - min)).clamp(0.0, 1.0);
        Some(AutoStretch { min, max, alpha: asinh_alpha_for_level(pivot, BACKGROUND_LEVEL), offset: median })
    }
}

/// Asinh softening that displays the pivot (at normalized position `pivot`
/// in the display range) at `level`.
///
/// The stretch maps the pivot to `asinh(αo) / (asinh(α(1−o)) + asinh(αo))`,
/// which rises from `o` as α grows, toward one half. A pivot already at or
/// above `level` needs no lift and gets the gentlest setting.
pub fn asinh_alpha_for_level(pivot: f32, level: f32) -> f32 {
    let shown = |alpha: f32| {
        let a = (alpha * pivot).asinh();
        a / ((alpha * (1.0 - pivot)).asinh() + a)
    };
    let (lo, hi) = ALPHA_RANGE;
    if !(pivot > 0.0 && pivot < 1.0) || shown(lo) >= level {
        return lo;
    }
    if shown(hi) <= level {
        return hi;
    }
    // Bisect in log space: the control is logarithmic and so is the response.
    let (mut lo, mut hi) = (lo.ln(), hi.ln());
    for _ in 0..40 {
        let mid = 0.5 * (lo + hi);
        if shown(mid.exp()) < level { lo = mid } else { hi = mid }
    }
    (0.5 * (lo + hi)).exp()
}

/// A pixel type the histogram/stats routines can run over natively. Integer
/// (`u16`) frames run without a widening `f32` copy; the conversions used here
/// (`u16 as f32`, `u16 as f64`) are exact, so the `u16` path produces results
/// bit-for-bit identical to first converting the whole buffer to `f32`.
pub trait HistPixel: Copy {
    fn to_f32(self) -> f32;
    fn to_f64(self) -> f64;
}

impl HistPixel for f32 {
    #[inline]
    fn to_f32(self) -> f32 { self }
    #[inline]
    fn to_f64(self) -> f64 { self as f64 }
}

impl HistPixel for u16 {
    #[inline]
    fn to_f32(self) -> f32 { self as f32 }
    #[inline]
    fn to_f64(self) -> f64 { self as f64 }
}

/// Compute histogram over the given fixed range `[range_min, range_max]`.
/// Values outside the range are clamped into the first/last bin.
pub fn compute_histogram<T: HistPixel>(data: &[T], num_bins: usize, range_min: f32, range_max: f32) -> Histogram {
    let mut data_min = f32::INFINITY;
    let mut data_max = f32::NEG_INFINITY;
    for &raw in data {
        let v = raw.to_f32();
        if v < data_min { data_min = v; }
        if v > data_max { data_max = v; }
    }

    let lo = if range_min < range_max { range_min } else { data_min };
    let hi = if range_min < range_max { range_max } else { data_max };
    let (lo, hi) = if hi <= lo { (lo, lo + 1.0) } else { (lo, hi) };

    let bin_width = (hi - lo) / num_bins as f32;
    let mut edges = Vec::with_capacity(num_bins + 1);
    for i in 0..=num_bins {
        edges.push(lo + i as f32 * bin_width);
    }

    let mut counts = vec![0u64; num_bins];
    for &raw in data {
        let v = raw.to_f32();
        let idx = ((v - lo) / bin_width) as usize;
        let idx = idx.min(num_bins - 1);
        counts[idx] += 1;
    }

    Histogram { edges, counts, data_min, data_max }
}

pub fn compute_stats<T: HistPixel>(data: &[T]) -> (f32, f32) {
    if data.is_empty() {
        return (0.0, 0.0);
    }
    let n = data.len() as f32;
    let mean = data.iter().map(|&v| v.to_f32()).sum::<f32>() / n;
    let var = data.iter().map(|&raw| { let v = raw.to_f32(); (v - mean) * (v - mean) }).sum::<f32>() / n;
    (mean, var.sqrt())
}

/// Fused single-pass equivalent of `compute_histogram(data, num_bins,
/// range_min, range_max)` followed by `compute_stats(data)`.
///
/// The histogram range is fixed by the caller (not derived from the data), so
/// the bin edges are known up front and the min/max, sum, sum-of-squares, and
/// per-bin counts can all be accumulated in a single pass over the pixels
/// instead of the four passes the two functions make separately. At full sensor
/// resolution and high frame rates that is the difference between one and four
/// walks over ~10 MB of `f32` per frame.
///
/// Results match the separate functions: identical histogram (same edges, same
/// `data_min`/`data_max`, same bin clamp) and the same population-variance
/// definition for the standard deviation. The mean/variance are accumulated in
/// `f64` (sum and sum-of-squares) so the single pass stays numerically stable;
/// this can differ from the two-pass `f32` `compute_stats` only in the last few
/// ulps.
///
/// Only the common `range_min < range_max` case is fused; a degenerate or empty
/// range would make the edges depend on the data (forcing a min/max pass first),
/// so those fall back to the original functions to preserve their exact
/// behavior.
pub fn compute_histogram_and_stats<T: HistPixel>(
    data: &[T],
    num_bins: usize,
    range_min: f32,
    range_max: f32,
) -> (Histogram, f32, f32) {
    // Degenerate range or no data: defer to the originals so edge behavior is
    // byte-for-byte identical (and these paths are not the hot path). The
    // fast path needs a proper range so the bin edges don't depend on the data.
    let usable_range = range_min < range_max;
    if data.is_empty() || num_bins == 0 || !usable_range {
        let hist = compute_histogram(data, num_bins, range_min, range_max);
        let (mean, stddev) = compute_stats(data);
        return (hist, mean, stddev);
    }

    // range_min < range_max, so lo/hi are fixed and hi > lo (no degenerate
    // adjustment needed) — exactly what compute_histogram derives for this case.
    let lo = range_min;
    let hi = range_max;
    let bin_width = (hi - lo) / num_bins as f32;
    let mut edges = Vec::with_capacity(num_bins + 1);
    for i in 0..=num_bins {
        edges.push(lo + i as f32 * bin_width);
    }

    let mut counts = vec![0u64; num_bins];
    let mut data_min = f32::INFINITY;
    let mut data_max = f32::NEG_INFINITY;
    let mut sum = 0.0f64;
    let mut sum_sq = 0.0f64;
    for &raw in data {
        let v = raw.to_f32();
        if v < data_min {
            data_min = v;
        }
        if v > data_max {
            data_max = v;
        }
        // Same binning as compute_histogram: negative offsets saturate to 0 on
        // the `as usize` cast, large ones clamp to the last bin.
        let idx = ((v - lo) / bin_width) as usize;
        let idx = idx.min(num_bins - 1);
        counts[idx] += 1;
        let vd = raw.to_f64();
        sum += vd;
        sum_sq += vd * vd;
    }

    let n = data.len() as f64;
    let mean = sum / n;
    // Population variance via E[x^2] - E[x]^2; clamp tiny negative results from
    // floating-point cancellation to zero before the sqrt.
    let var = (sum_sq / n - mean * mean).max(0.0);
    let hist = Histogram { edges, counts, data_min, data_max };
    (hist, mean as f32, var.sqrt() as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sky-like frame: Gaussian-ish background plus a sprinkling of stars.
    fn sky(median: f32, sigma: f32, stars: usize) -> Vec<f32> {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut uniform = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f32 / (1u64 << 53) as f32
        };
        let mut px: Vec<f32> = (0..200_000)
            .map(|_| {
                // Sum of 12 uniforms: variance 1, close enough to Gaussian.
                let g: f32 = (0..12).map(|_| uniform()).sum::<f32>() - 6.0;
                median + sigma * g
            })
            .collect();
        for (i, p) in px.iter_mut().take(stars).enumerate() {
            *p = median + 50.0 * sigma + 400.0 * i as f32;
        }
        px
    }

    #[test]
    fn auto_stretch_brackets_the_background() {
        let (median, sigma) = (1400.0, 20.0);
        // 100 star pixels in 200k: 0.05%, as on a real frame.
        let data = sky(median, sigma, 100);
        let hist = compute_histogram(&data, NUM_BINS, 0.0, 65535.0);
        let (m, s) = hist.background();
        assert!((m - median).abs() < 4.0, "median {m}");
        assert!((s - sigma).abs() < 5.0, "sigma {s}");

        let st = hist.auto_stretch().expect("a stretch");
        // Black just under the noise, white well above it but far below the
        // star peaks, pivot on the background.
        assert!(st.min < median - 2.0 * sigma && st.min > median - 4.0 * sigma, "min {}", st.min);
        assert!(st.max > median + 4.0 * sigma && st.max < median + 200.0 * sigma, "max {}", st.max);
        assert!((st.offset - median).abs() < 4.0);
        assert!((0.1..=1000.0).contains(&st.alpha));
    }

    /// With no stars the white point must not collapse onto the noise.
    #[test]
    fn auto_stretch_without_stars_keeps_headroom() {
        let data = sky(1400.0, 20.0, 0);
        let hist = compute_histogram(&data, NUM_BINS, 0.0, 65535.0);
        let st = hist.auto_stretch().expect("a stretch");
        let (m, s) = hist.background();
        // Five sigmas up, or the brightest pixel if the frame ends sooner.
        assert!(st.max >= (m + 4.9 * s).min(hist.data_max), "max {}", st.max);
        assert!(st.max > 1400.0 + 3.5 * 20.0, "max {}", st.max);
    }

    #[test]
    fn auto_stretch_declines_a_constant_frame() {
        let hist = compute_histogram(&[500.0f32; 1000], NUM_BINS, 0.0, 65535.0);
        assert_eq!(hist.auto_stretch(), None);
        let empty: [f32; 0] = [];
        assert_eq!(compute_histogram(&empty, NUM_BINS, 0.0, 65535.0).auto_stretch(), None);
    }

    #[test]
    fn asinh_alpha_lifts_a_low_pivot_to_the_level() {
        let shown = |alpha: f32, o: f32| {
            let a = (alpha * o).asinh();
            a / ((alpha * (1.0 - o)).asinh() + a)
        };
        for o in [0.01f32, 0.05, 0.15] {
            let alpha = asinh_alpha_for_level(o, 0.2);
            assert!((shown(alpha, o) - 0.2).abs() < 1e-3, "pivot {o}: alpha {alpha}");
        }
        // Already bright enough, or unusable: the gentlest setting.
        assert_eq!(asinh_alpha_for_level(0.33, 0.2), 0.1);
        assert_eq!(asinh_alpha_for_level(0.0, 0.2), 0.1);
        assert_eq!(asinh_alpha_for_level(f32::NAN, 0.2), 0.1);
        // Too low to reach: pinned at the top of the control.
        assert_eq!(asinh_alpha_for_level(1e-6, 0.2), 1000.0);
    }

    /// The fused pass must reproduce the separate histogram/stats functions.
    fn assert_matches(data: &[f32], num_bins: usize, lo: f32, hi: f32) {
        let hist_ref = compute_histogram(data, num_bins, lo, hi);
        let (mean_ref, std_ref) = compute_stats(data);
        let (hist, mean, stddev) = compute_histogram_and_stats(data, num_bins, lo, hi);

        assert_eq!(hist.counts, hist_ref.counts, "bin counts differ");
        assert_eq!(hist.edges.len(), hist_ref.edges.len(), "edge count differs");
        for (a, b) in hist.edges.iter().zip(hist_ref.edges.iter()) {
            assert!((a - b).abs() <= 1e-3, "edge {a} vs {b}");
        }
        assert_eq!(hist.data_min, hist_ref.data_min, "data_min differs");
        assert_eq!(hist.data_max, hist_ref.data_max, "data_max differs");

        // f64 accumulation vs the two-pass f32 originals: allow a small
        // tolerance scaled to the magnitude of the values.
        let scale = 1.0 + mean_ref.abs() + std_ref.abs();
        assert!((mean - mean_ref).abs() <= 1e-3 * scale, "mean {mean} vs {mean_ref}");
        assert!((stddev - std_ref).abs() <= 1e-2 * scale, "stddev {stddev} vs {std_ref}");
    }

    #[test]
    fn fused_matches_gradient() {
        let data: Vec<f32> = (0..4096).map(|i| i as f32).collect();
        assert_matches(&data, 256, 0.0, 4095.0);
    }

    #[test]
    fn fused_matches_16bit_range() {
        // A noisy-ish pattern spanning a 16-bit range.
        let data: Vec<f32> = (0..10_000)
            .map(|i| ((i * 6151) % 65536) as f32)
            .collect();
        assert_matches(&data, 256, 0.0, 65535.0);
    }

    #[test]
    fn fused_matches_constant() {
        let data = vec![1234.0f32; 5000];
        assert_matches(&data, 256, 0.0, 4095.0);
    }

    #[test]
    fn fused_matches_out_of_range_values() {
        // Values below lo and above hi must clamp into the first/last bins,
        // exactly as compute_histogram does.
        let mut data: Vec<f32> = vec![-50.0, -1.0, 0.0, 2047.0, 4094.0, 4095.0, 9000.0];
        data.extend((0..1000).map(|i| (i % 4096) as f32));
        assert_matches(&data, 256, 0.0, 4095.0);
    }

    #[test]
    fn fused_empty_falls_back() {
        let data: [f32; 0] = [];
        let (_, mean, stddev) = compute_histogram_and_stats(&data, 256, 0.0, 4095.0);
        assert_eq!((mean, stddev), (0.0, 0.0));
    }

    #[test]
    fn fused_degenerate_range_falls_back() {
        // range_min >= range_max: must match the data-derived-range original.
        let data: Vec<f32> = (0..2000).map(|i| (i % 500) as f32).collect();
        assert_matches(&data, 256, 5.0, 5.0);
        assert_matches(&data, 256, 100.0, 10.0);
    }

    /// The native `u16` path must produce a Histogram and mean/stddev
    /// bit-for-bit identical to widening the buffer to `f32` first — the whole
    /// point of the dual-type frame is that integer sources skip that copy
    /// without changing a single displayed or recorded number.
    fn assert_u16_matches_f32(data_u16: &[u16], num_bins: usize, lo: f32, hi: f32) {
        let data_f32: Vec<f32> = data_u16.iter().map(|&v| v as f32).collect();

        // Fused path: u16 vs f32.
        let (h_u, mean_u, std_u) = compute_histogram_and_stats(data_u16, num_bins, lo, hi);
        let (h_f, mean_f, std_f) = compute_histogram_and_stats(&data_f32, num_bins, lo, hi);
        assert_eq!(h_u.counts, h_f.counts, "fused bin counts differ");
        assert_eq!(h_u.edges, h_f.edges, "fused edges differ");
        assert_eq!(h_u.data_min, h_f.data_min, "fused data_min differs");
        assert_eq!(h_u.data_max, h_f.data_max, "fused data_max differs");
        assert_eq!(mean_u.to_bits(), mean_f.to_bits(), "fused mean differs");
        assert_eq!(std_u.to_bits(), std_f.to_bits(), "fused stddev differs");

        // Standalone histogram + stats over the same data.
        let hh_u = compute_histogram(data_u16, num_bins, lo, hi);
        let hh_f = compute_histogram(&data_f32, num_bins, lo, hi);
        assert_eq!(hh_u.counts, hh_f.counts, "histogram bin counts differ");
        assert_eq!(hh_u.edges, hh_f.edges, "histogram edges differ");
        let (m_u, s_u) = compute_stats(data_u16);
        let (m_f, s_f) = compute_stats(&data_f32);
        assert_eq!(m_u.to_bits(), m_f.to_bits(), "stats mean differs");
        assert_eq!(s_u.to_bits(), s_f.to_bits(), "stats stddev differs");
    }

    #[test]
    fn u16_path_matches_f32_gradient() {
        let data: Vec<u16> = (0..4096).map(|i| i as u16).collect();
        assert_u16_matches_f32(&data, 256, 0.0, 4095.0);
    }

    #[test]
    fn u16_path_matches_f32_16bit() {
        let data: Vec<u16> = (0..20_000).map(|i| ((i * 6151) % 65536) as u16).collect();
        assert_u16_matches_f32(&data, 256, 0.0, 65535.0);
    }

    #[test]
    fn u16_path_matches_f32_constant() {
        let data = vec![1234u16; 5000];
        assert_u16_matches_f32(&data, 256, 0.0, 4095.0);
    }

    #[test]
    fn u16_path_matches_f32_out_of_range() {
        // Values above hi must clamp into the last bin, exactly as for f32.
        let mut data: Vec<u16> = vec![0, 1, 2047, 4094, 4095, 9000, 65535];
        data.extend((0..1000).map(|i| (i % 4096) as u16));
        assert_u16_matches_f32(&data, 256, 0.0, 4095.0);
    }
}
