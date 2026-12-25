//! Times centroid extraction on a real FITS frame: memory-bandwidth floor,
//! then the extractor at several PSF widths, with and without 2×2 detection
//! binning.
//!
//! Usage: cargo run --release --features starsolve --example extract_bench <file.fits> [sigma]

use std::time::Instant;

fn time_ms(iters: usize, mut f: impl FnMut() -> usize) -> (f32, usize) {
    let mut best = f32::INFINITY;
    let mut out = 0;
    for _ in 0..iters {
        let t = Instant::now();
        out = f();
        best = best.min(t.elapsed().as_secs_f32() * 1000.0);
    }
    (best, out)
}

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).expect("usage: extract_bench <file.fits> [sigma]");
    let sigma: f32 = std::env::args().nth(2).map(|s| s.parse().unwrap()).unwrap_or(5.0);

    let fits = fitskit::FitsFile::from_file(&path)?;
    let hdu = fits
        .iter()
        .find(|h| matches!(&h.data, fitskit::HduData::Image(im) if im.axes.len() >= 2))
        .expect("no image HDU");
    let im = match &hdu.data {
        fitskit::HduData::Image(im) => im,
        _ => unreachable!(),
    };
    let (w, h) = (im.axes[0] as u32, im.axes[1] as u32);
    let bscale = hdu.header.get_float("BSCALE").unwrap_or(1.0);
    let bzero = hdu.header.get_float("BZERO").unwrap_or(0.0);
    let px: Vec<f32> = im.scaled_values(bscale, bzero)[..(w * h) as usize]
        .iter()
        .map(|&v| v as f32)
        .collect();
    println!("{w}x{h}, {} Mpix, sigma_threshold {sigma}", (w * h) as f32 / 1e6);

    // Memory-bandwidth floor: one sequential read of every pixel.
    let (ms, n) = time_ms(100, || {
        px.iter().fold(0.0f32, |a, &b| a.max(b)) as usize
    });
    println!("read-only pass          {ms:6.2} ms   (max={n})");

    // One extractor for every run, as the app's worker keeps one: the
    // full-frame working buffers are allocated once.
    let mut extractor = tetra3::CentroidExtractor::new();
    for psf_sigma in [1.0f32, 1.5, 2.5] {
        for binning in [1u32, 2] {
            let cfg = tetra3::CentroidExtractionConfig {
                psf_sigma,
                sigma_threshold: sigma,
                detection_binning: Some(binning),
                ..Default::default()
            };
            let mut measured = None;
            let (ms, n) = time_ms(30, || {
                let r = extractor.extract_from_raw(&px, w, h, &cfg).unwrap();
                measured = r.psf_sigma_estimate;
                r.centroids.len()
            });
            println!(
                "psf_sigma {psf_sigma:.1}, bin {binning}    {ms:6.2} ms   ({n} stars, measured psf σ {measured:.2?})"
            );
        }
    }

    Ok(())
}
