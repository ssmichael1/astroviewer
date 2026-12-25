//! Times the plate-solve worker's steps on one frame of a recording:
//! extraction (auto and forced detection binning), a blind solve, a hinted
//! solve as live tracking does it, and the catalog identification of every
//! centroid. Mirrors the worker's settings.
//!
//! Usage: cargo run --release --features starsolve --example solve_bench \
//!            <recording.fits> <database.bin> [frame] [fov_deg] [snr] [psf_sigma]

use std::io::{Read, Seek, SeekFrom};
use std::time::Instant;

#[path = "../src/starmatch.rs"]
mod starmatch;

/// One image HDU of a multi-HDU recording, read without loading the file.
fn read_frame(path: &str, index: usize) -> anyhow::Result<(Vec<f32>, u32, u32)> {
    let mut f = std::fs::File::open(path)?;
    let mut seen = 0usize;
    loop {
        // Header: 2880-byte blocks of 80-character cards, up to END.
        let (mut bitpix, mut naxis, mut bzero, mut bscale) = (0i64, Vec::<u64>::new(), 0.0f64, 1.0f64);
        'header: loop {
            let mut block = [0u8; 2880];
            f.read_exact(&mut block)?;
            for card in block.chunks(80) {
                let card = std::str::from_utf8(card).unwrap_or("");
                let key = card[..8.min(card.len())].trim();
                let val = card.get(10..).unwrap_or("").split('/').next().unwrap_or("").trim();
                match key {
                    "END" => break 'header,
                    "BITPIX" => bitpix = val.parse()?,
                    "BZERO" => bzero = val.parse()?,
                    "BSCALE" => bscale = val.parse()?,
                    k if k.starts_with("NAXIS") && k.len() > 5 => naxis.push(val.parse()?),
                    _ => {}
                }
            }
        }
        let bytes = naxis.iter().product::<u64>() * (bitpix.unsigned_abs() / 8);
        let bytes = if naxis.is_empty() { 0 } else { bytes };
        let padded = bytes.div_ceil(2880) * 2880;
        if naxis.len() >= 2 && bytes > 0 {
            if seen == index {
                anyhow::ensure!(bitpix == 16, "only 16-bit recordings are handled (BITPIX {bitpix})");
                let mut raw = vec![0u8; bytes as usize];
                f.read_exact(&mut raw)?;
                let px = raw
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| (i16::from_be_bytes(*b) as f64 * bscale + bzero) as f32)
                    .collect();
                return Ok((px, naxis[0] as u32, naxis[1] as u32));
            }
            seen += 1;
        }
        f.seek(SeekFrom::Current(padded as i64))?;
    }
}

fn best_ms<T>(iters: usize, mut f: impl FnMut() -> T) -> (f32, T) {
    let mut best = f32::INFINITY;
    let mut out = None;
    for _ in 0..iters {
        let t = Instant::now();
        let r = f();
        best = best.min(t.elapsed().as_secs_f32() * 1000.0);
        out = Some(r);
    }
    (best, out.unwrap())
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    anyhow::ensure!(args.len() >= 3, "usage: solve_bench <recording.fits> <database.bin> [frame] [fov_deg] [snr] [psf_sigma]");
    let num = |i: usize, d: f32| args.get(i).map_or(d, |s| s.parse().expect("number"));
    let (frame, fov_deg, snr, psf_sigma) = (num(3, 0.0) as usize, num(4, 3.33), num(5, 5.0), num(6, 1.5));

    let (px, w, h) = read_frame(&args[1], frame)?;
    println!("frame {frame}: {w}x{h}, {:.1} Mpix; SNR {snr}, PSF sigma {psf_sigma}", (w * h) as f32 / 1e6);

    let t = Instant::now();
    let db = tetra3::SolverDatabase::load_from_file(&args[2]).map_err(|e| anyhow::anyhow!("{e}"))?;
    println!(
        "database: {} stars, verify {}/FOV, loaded in {:.1} s",
        db.star_catalog.len(),
        db.props.verification_stars_per_fov,
        t.elapsed().as_secs_f32()
    );

    let mut extractor = tetra3::CentroidExtractor::new();
    let mut centroids = Vec::new();
    for (label, binning) in [("auto", None), ("1", Some(1)), ("2", Some(2))] {
        let cfg = tetra3::CentroidExtractionConfig {
            psf_sigma,
            sigma_threshold: snr,
            detection_binning: binning,
            ..Default::default()
        };
        let (ms, c) = best_ms(20, || extractor.extract_from_raw(&px, w, h, &cfg).map(|r| r.centroids));
        let c = c.map_err(|e| anyhow::anyhow!("{e}"))?;
        println!("extract, binning {label:<4} {ms:6.2} ms   {} centroids", c.len());
        if binning.is_none() {
            centroids = c;
        }
    }

    let mut cfg = tetra3::SolveConfig::new(fov_deg.to_radians(), w, h);
    let (ms, blind) = best_ms(5, || db.solve_from_centroids(&centroids, &cfg));
    let Ok(sol) = blind else {
        println!("blind solve failed after {ms:.2} ms");
        return Ok(());
    };
    println!(
        "solve, blind          {ms:6.2} ms   {} matched, RMSE {:.2}\"",
        sol.num_matches,
        sol.rmse_rad.to_degrees() * 3600.0
    );

    // As live tracking does it: the previous solution as a hint. The app sets
    // the uncertainty to a tenth of the field; the others show what a wider or
    // narrower cone costs.
    cfg.attitude_hint = Some(sol.qicrs2cam);
    cfg.fov_max_error_rad = Some(2.0_f32.to_radians());
    let app_unc = (sol.fov_rad * 0.1).to_degrees();
    for unc_deg in [2.0f32, 0.5, app_unc, 0.1] {
        cfg.hint_uncertainty_rad = unc_deg.to_radians();
        let (ms, hinted) = best_ms(20, || db.solve_from_centroids(&centroids, &cfg));
        match &hinted {
            Ok(s) => println!("solve, hint ±{unc_deg:<5.2}°   {ms:6.2} ms   {} matched", s.num_matches),
            Err(e) => println!("solve, hint ±{unc_deg:<5.2}°   {ms:6.2} ms   failed: {:?}", e.status),
        }
    }

    // The real case: the following frames of the recording, each hinted by
    // the solution before it, with the app's FOV handling and timeout.
    let ecfg = tetra3::CentroidExtractionConfig { psf_sigma, sigma_threshold: snr, ..Default::default() };
    for unc_deg in [2.0f32, app_unc] {
        let mut prev = sol.clone();
        print!("  next frames ±{unc_deg:<4.2}° ");
        for i in 1..=8 {
            let Ok((next_px, _, _)) = read_frame(&args[1], frame + i) else { break };
            let next = extractor
                .extract_from_raw(&next_px, w, h, &ecfg)
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .centroids;
            let mut c = tetra3::SolveConfig::new(prev.fov_rad, w, h);
            c.fov_max_error_rad = Some(2.0_f32.to_radians());
            c.solve_timeout_ms = Some(10);
            c.attitude_hint = Some(prev.qicrs2cam);
            c.hint_uncertainty_rad = unc_deg.to_radians();
            let (ms, r) = best_ms(5, || db.solve_from_centroids(&next, &c));
            match r {
                Ok(s) => {
                    print!(" {ms:.1}ms/{}", s.num_matches);
                    prev = s;
                }
                Err(e) => print!(" {ms:.1}ms/{:?}", e.status),
            }
        }
        println!();
    }

    // The sky moving between frames, at the app's uncertainty: a shift inside
    // the cone still solves from the hint, one outside falls back to blind.
    cfg.hint_uncertainty_rad = app_unc.to_radians();
    let px_per_deg = w as f32 / sol.fov_rad.to_degrees();
    for shift_deg in [0.5 * app_unc, 2.0 * app_unc] {
        let moved: Vec<tetra3::Centroid> = centroids
            .iter()
            .cloned()
            .map(|mut c| {
                c.x += shift_deg * px_per_deg;
                c
            })
            .filter(|c| c.x < w as f32 / 2.0)
            .collect();
        let (ms, r) = best_ms(20, || db.solve_from_centroids(&moved, &cfg));
        match &r {
            Ok(s) => println!("  frame moved {shift_deg:4.2}°   {ms:6.2} ms   {} matched", s.num_matches),
            Err(e) => println!("  frame moved {shift_deg:4.2}°   {ms:6.2} ms   failed: {:?}", e.status),
        }
    }

    let (ms, field) = best_ms(20, || starmatch::match_field(&centroids, &sol, &db));
    let count = |s: starmatch::CentroidState| field.states.iter().filter(|&&x| x == s).count();
    use starmatch::CentroidState as S;
    println!(
        "identify all          {ms:6.2} ms   {}/{} identified within {:.1} px (rms {:.2} px)",
        field.identified,
        field.states.len(),
        field.radius_px,
        field.rms_px
    );
    println!(
        "  solved {}, identified only {}, bright unmatched {}, faint unmatched {}",
        count(S::Solved),
        count(S::Identified),
        count(S::Unmatched),
        count(S::Faint)
    );
    Ok(())
}
