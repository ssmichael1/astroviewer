//! Catalog identification of every extracted centroid, after a plate solve.
//!
//! tetra3 verifies a solution against only the brightest
//! `verification_stars_per_fov` centroids (150 for a default database), so on
//! a deep frame most detections are never compared with the catalog. That is
//! right for the solve — a few dozen bright stars over-determine the attitude
//! and faint ones only add noise — but it leaves the overlay unable to say
//! which detections are real catalog stars. This module does that comparison
//! afterwards: project the catalog through the finished solution and pair each
//! centroid with the nearest star. Nothing here feeds back into the solve.

/// What the catalog comparison found for one centroid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CentroidState {
    /// Matched by tetra3: one of the stars the solution was fitted to.
    Solved,
    /// A catalog star lies under it, but the solver did not use it.
    Identified,
    /// Bright enough that the solver tested it, yet no catalog star is there:
    /// a hot pixel, satellite, planet or blend.
    Unmatched,
    /// Too faint for the solver to test and no catalog star found; usually a
    /// star below the database's magnitude limit.
    Faint,
}

#[derive(Clone, Copy, Debug)]
pub struct Projection {
    pub id: i64,
    pub x: f32,
    pub y: f32,
    pub mag: f32,
}

/// Per-centroid states for one solved frame, index-aligned with the centroids
/// the solve ran on.
#[derive(Clone, Debug, Default)]
pub struct FieldMatch {
    pub projections: Vec<Option<Projection>>,
    pub states: Vec<CentroidState>,
    /// Centroids with a catalog star under them, solver matches included.
    pub identified: usize,
    /// Residual of those pairs, in pixels.
    pub rms_px: f32,
    /// Pairing radius used, in pixels.
    pub radius_px: f32,
}

/// Catalog stars considered per centroid. The catalog is far deeper than most
/// frames, and every extra star is another chance of a coincidental pairing;
/// the brightest few per detection cover the real counterparts with room for
/// the sensor's passband differing from the catalog's.
const CATALOG_PER_CENTROID: usize = 3;

/// Pair each centroid with the nearest unused catalog position within
/// `radius`, closest pairs first, so that no star serves two centroids.
/// Returns the catalog index and squared distance for each pair.
pub fn pair_nearest(
    centroids: &[(f32, f32)],
    catalog: &[(f32, f32)],
    radius: f32,
) -> Vec<Option<(usize, f32)>> {
    let mut out = vec![None; centroids.len()];
    if centroids.is_empty() || catalog.is_empty() || radius.is_nan() || radius <= 0.0 {
        return out;
    }

    // Bucket the catalog on a grid of `radius`-sized cells: a centroid's
    // candidates are then in its cell and the eight around it.
    let cell = radius.max(1.0);
    let key = |x: f32, y: f32| ((x / cell).floor() as i32, (y / cell).floor() as i32);
    let mut grid: std::collections::HashMap<(i32, i32), Vec<u32>> =
        std::collections::HashMap::new();
    for (i, &(x, y)) in catalog.iter().enumerate() {
        if x.is_finite() && y.is_finite() {
            grid.entry(key(x, y)).or_default().push(i as u32);
        }
    }

    let r2 = radius * radius;
    let mut pairs: Vec<(f32, u32, u32)> = Vec::new();
    for (ci, &(x, y)) in centroids.iter().enumerate() {
        if !(x.is_finite() && y.is_finite()) {
            continue;
        }
        let (kx, ky) = key(x, y);
        for dx in -1..=1 {
            for dy in -1..=1 {
                let Some(bucket) = grid.get(&(kx + dx, ky + dy)) else {
                    continue;
                };
                for &si in bucket {
                    let (sx, sy) = catalog[si as usize];
                    let d2 = (sx - x) * (sx - x) + (sy - y) * (sy - y);
                    if d2 <= r2 {
                        pairs.push((d2, ci as u32, si));
                    }
                }
            }
        }
    }

    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut star_used = vec![false; catalog.len()];
    for (d2, ci, si) in pairs {
        let (ci, si) = (ci as usize, si as usize);
        if out[ci].is_none() && !star_used[si] {
            out[ci] = Some((si, d2));
            star_used[si] = true;
        }
    }
    out
}

/// Indices of the centroids tetra3 tests against the catalog: the brightest
/// `limit` by mass. tetra3 does not report this set, so it is rebuilt with the
/// solver's own ordering; its preprocessing can drop a centroid or two first,
/// which moves the boundary by as much.
pub fn tested_set(masses: &[Option<f32>], limit: usize) -> Vec<bool> {
    let mut order: Vec<usize> = (0..masses.len()).collect();
    order.sort_by(|&a, &b| {
        let ma = masses[a].unwrap_or(f32::MIN);
        let mb = masses[b].unwrap_or(f32::MIN);
        mb.partial_cmp(&ma).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut tested = vec![false; masses.len()];
    for &i in order.iter().take(limit) {
        tested[i] = true;
    }
    tested
}

/// Combine the solver's matches, the tested set and the catalog pairing into
/// one state per centroid.
pub fn classify(solved: &[usize], tested: &[bool], paired: &[Option<f32>]) -> Vec<CentroidState> {
    let mut states: Vec<CentroidState> = paired
        .iter()
        .zip(tested)
        .map(|(p, &t)| match (p, t) {
            (Some(_), _) => CentroidState::Identified,
            (None, true) => CentroidState::Unmatched,
            (None, false) => CentroidState::Faint,
        })
        .collect();
    for &i in solved {
        if let Some(s) = states.get_mut(i) {
            *s = CentroidState::Solved;
        }
    }
    states
}

/// Pairing radius in pixels for a solution: wide enough for the worst residual
/// the solver itself accepted (uncorrected distortion shows up there), but
/// never so wide that the catalog's density makes chance pairings likely.
pub fn pairing_radius_px(max_err_px: f32) -> f32 {
    if max_err_px.is_finite() {
        (2.0 * max_err_px).clamp(1.5, 5.0)
    } else {
        1.5
    }
}

/// Identify every centroid against the catalog through a finished solution.
pub fn match_field(
    centroids: &[tetra3::Centroid],
    sol: &tetra3::Solution,
    db: &tetra3::SolverDatabase,
) -> FieldMatch {
    let cam = &sol.camera_model;
    let (w, h) = (
        cam.image_width.max(1) as f64,
        cam.image_height.max(1) as f64,
    );
    let px_scale = sol.fov_rad as f64 / w;
    let radius_px = pairing_radius_px((sol.max_err_rad as f64 / px_scale) as f32);

    // Catalog stars over the frame's circumscribed cone, brightest first
    // (catalog storage is brightness-sorted, so index order is brightness).
    let cone = (0.5 * px_scale * w.hypot(h) * 1.05) as f32;
    let mut inds =
        db.star_catalog
            .query_indices(sol.crval_rad[0] as f32, sol.crval_rad[1] as f32, cone);
    inds.sort_unstable();

    let stars = db.star_catalog.stars();
    let (hw, hh) = (w / 2.0 + radius_px as f64, h / 2.0 + radius_px as f64);
    let budget = centroids.len() * CATALOG_PER_CENTROID;
    // Reserve the actual solver associations before pairing other stars.
    // A nearest neighbour can be a different star in a crowded field.
    let mut references = std::collections::HashMap::new();
    for (&id, &ci) in sol
        .matched_catalog_ids
        .iter()
        .zip(&sol.matched_centroid_indices)
    {
        if ci < centroids.len() {
            references.insert(id, ci);
        }
    }
    let mut projections = vec![None; centroids.len()];
    let mut catalog = Vec::with_capacity(budget.min(inds.len()));
    for i in inds {
        let s = &stars[i];
        if catalog.len() >= budget && references.is_empty() {
            break;
        }
        let reference = references.remove(&s.id);
        if reference.is_none() && catalog.len() >= budget {
            continue;
        }
        let Some((x, y)) = sol.world_to_pixel(
            (s.ra_rad as f64).to_degrees(),
            (s.dec_rad as f64).to_degrees(),
        ) else {
            continue;
        };
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        let star = Projection {
            id: s.id,
            x: x as f32,
            y: y as f32,
            mag: s.mag,
        };
        if let Some(ci) = reference {
            projections[ci] = Some(star);
        } else if x.abs() <= hw && y.abs() <= hh {
            catalog.push(star);
        }
    }
    let mut xy: Vec<_> = centroids.iter().map(|c| (c.x, c.y)).collect();
    for &i in &sol.matched_centroid_indices {
        if let Some(p) = xy.get_mut(i) {
            *p = (f32::NAN, f32::NAN);
        }
    }
    let positions: Vec<_> = catalog.iter().map(|s| (s.x, s.y)).collect();
    for (slot, pair) in projections
        .iter_mut()
        .zip(pair_nearest(&xy, &positions, radius_px))
    {
        if let Some((i, _)) = pair {
            *slot = Some(catalog[i]);
        }
    }
    let paired: Vec<_> = projections
        .iter()
        .zip(centroids)
        .map(|(p, c)| p.map(|s| (s.x - c.x).powi(2) + (s.y - c.y).powi(2)))
        .collect();
    let masses: Vec<Option<f32>> = centroids.iter().map(|c| c.mass).collect();
    let tested = tested_set(&masses, db.props.verification_stars_per_fov as usize);
    let states = classify(&sol.matched_centroid_indices, &tested, &paired);

    let identified = states
        .iter()
        .filter(|s| matches!(s, CentroidState::Solved | CentroidState::Identified))
        .count();
    let (sum, n) = paired
        .iter()
        .flatten()
        .fold((0.0f64, 0usize), |(s, n), &d2| (s + d2 as f64, n + 1));
    let rms_px = if n > 0 {
        (sum / n as f64).sqrt() as f32
    } else {
        0.0
    };

    FieldMatch {
        projections,
        states,
        identified,
        rms_px,
        radius_px,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_each_centroid_with_its_own_star() {
        let centroids = [(0.0, 0.0), (100.0, 50.0), (-200.0, 300.0)];
        let catalog = [(100.4, 50.3), (0.2, -0.1), (500.0, 500.0)];
        let p = pair_nearest(&centroids, &catalog, 2.0);
        assert!(p[0].is_some() && p[1].is_some());
        assert!(p[2].is_none(), "no star within the radius");
        assert!((p[0].unwrap().1 - 0.05).abs() < 1e-4);
    }

    #[test]
    fn one_star_is_not_shared() {
        // Two centroids near one star: the closer one gets it.
        let centroids = [(0.0, 0.0), (1.0, 0.0)];
        let catalog = [(0.9, 0.0)];
        let p = pair_nearest(&centroids, &catalog, 2.0);
        assert!(p[0].is_none());
        assert!(p[1].is_some());
    }

    #[test]
    fn pairs_across_grid_cell_boundaries() {
        // Centroid and star sit either side of a cell edge, and of the origin.
        let p = pair_nearest(&[(1.9, -0.1)], &[(2.1, 0.1)], 2.0);
        assert!(p[0].is_some());
        let p = pair_nearest(&[(-0.2, -0.2)], &[(0.2, 0.2)], 2.0);
        assert!(p[0].is_some());
    }

    #[test]
    fn empty_and_degenerate_inputs_pair_nothing() {
        assert!(pair_nearest(&[], &[(0.0, 0.0)], 2.0).is_empty());
        assert_eq!(pair_nearest(&[(0.0, 0.0)], &[], 2.0), vec![None]);
        assert_eq!(
            pair_nearest(&[(0.0, 0.0)], &[(0.0, 0.0)], f32::NAN),
            vec![None]
        );
        assert_eq!(
            pair_nearest(&[(f32::NAN, 0.0)], &[(0.0, 0.0)], 2.0),
            vec![None]
        );
    }

    #[test]
    fn tested_set_is_the_brightest() {
        let masses = [Some(5.0), Some(50.0), None, Some(20.0)];
        assert_eq!(tested_set(&masses, 2), vec![false, true, false, true]);
        assert_eq!(tested_set(&masses, 10), vec![true; 4]);
    }

    #[test]
    fn states_follow_solver_then_catalog_then_brightness() {
        let paired = [Some(0.1), Some(0.2), None, None];
        let tested = [true, false, true, false];
        let states = classify(&[0, 99], &tested, &paired);
        assert_eq!(
            states,
            vec![
                CentroidState::Solved,
                CentroidState::Identified,
                CentroidState::Unmatched,
                CentroidState::Faint,
            ]
        );
    }

    #[test]
    fn solver_match_wins_without_a_pairing() {
        // The solver's radius can exceed ours; its match still stands.
        let states = classify(&[0], &[true], &[None]);
        assert_eq!(states, vec![CentroidState::Solved]);
    }

    #[test]
    fn pairing_radius_is_bounded() {
        assert_eq!(pairing_radius_px(0.1), 1.5);
        assert_eq!(pairing_radius_px(1.5), 3.0);
        assert_eq!(pairing_radius_px(40.0), 5.0);
        assert_eq!(pairing_radius_px(f32::NAN), 1.5);
    }
}
