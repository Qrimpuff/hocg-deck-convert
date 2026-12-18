//! Recovery of shingled (overlapping) card grids and rows.
//!
//! When players lay out all 50 cards in a tight overlapping grid (e.g. 5x10 with ~60-75% of each
//! card exposed), the ~30-40% overlap breaks full-card hashing while the exposed width exceeds
//! `stacks`'s narrow fanned-strip limit. Using the already-computed [`Edges`], we detect periodic
//! card-side edges ("comb") from the fully-visible end-of-row seed cards, walk each row from the
//! top-most card inward, mask pixels covered by cards on top, and recognize each cell via
//! [`Artworks::recognize_with_margin`].

use crate::edges::Edges;
use crate::grid::median_size;
use crate::integral::Integral;
use crate::matcher::{ACCEPT, Found, Matcher};
use crate::partial::Partial;
use crate::rect::{CARD_RATIO, Rect};
use hocg_fan_sim_assets_model::art_hash::{SAMPLES, WINDOW};

/// Minimum visible 8x6 artwork cells required to attempt partial recognition on a shingled card.
const MIN_CELLS: usize = 16;
/// Minimum edge-comb peak-to-baseline ratio to trigger shingled-row walking.
const MIN_COMB_RATIO: f32 = 2.5;
/// Minimum edge-comb teeth (periodic card edges) for horizontal shingling.
const MIN_X_TEETH: usize = 3;
/// Minimum edge-comb ratio and teeth for vertical row periodicity.
const MIN_Y_RATIO: f32 = 2.2;
const MIN_Y_TEETH: usize = 2;
/// Confident shingled card recognition thresholds (Fisher-z certainty and margin over 2nd card).
const STRONG_CERT: f32 = 8.0;
const STRONG_MARGIN: f32 = 2.0;
/// Borderline shingled card thresholds (accepted as `uncertain: true` only inside a valid row).
const WEAK_CERT: f32 = 6.5;
const WEAK_MARGIN: f32 = 1.2;
/// Minimum new cards across the whole shingled pass to commit (prevents isolated false hits).
const MIN_COMMIT: usize = 3;

/// Stepwise shingled-grid recovery state, run one row per `Search::step`.
pub(crate) struct Shingles {
    /// Horizontal walk direction from the exposed end (`-1.0` = right-to-left, `1.0` = left-to-right).
    dir_x: f32,
    /// Vertical walk direction from the exposed end (`-1.0` = bottom-to-top, `1.0` = top-to-bottom).
    dir_y: f32,
    /// Median upright seed card width and height.
    cw: f32,
    ch: f32,
    /// Global horizontal and vertical shingle pitch.
    dx: f32,
    dy: f32,
    /// Snapped outer x edge of the exposed end column (`x` if `dir_x < 0`, `x + w` if `dir_x > 0`).
    x_anchor: f32,
    /// Row outer y coordinates to walk in order (on-top row first).
    row_ys: Vec<f32>,
    next_row: usize,
    /// Placed card rects in the previous (on-top) row, used to mask the current row.
    prev_row: Vec<Rect>,
    /// Number of consecutive empty rows seen after at least one populated row.
    empty_rows: usize,
    /// Newly recognized shingled cards accumulated across validated rows.
    accepted: Vec<Found>,
}

/// Finds the smallest periodic step in `[lo, hi]` whose edge-comb strength is within 85% of the
/// best step, returning `(step, strength / baseline, teeth_count)`.
fn comb(prof: &[f32], from: f32, lo: f32, hi: f32, dir: f32) -> Option<(f32, f32, usize)> {
    if prof.len() < 8 || lo > hi {
        return None;
    }
    let at = |v: f32| -> Option<f32> {
        let i = v.round() as i64;
        if i < 2 || i as usize + 2 >= prof.len() {
            return None;
        }
        let i = i as usize;
        Some(prof[i - 2..=i + 2].iter().copied().fold(0.0f32, f32::max))
    };
    let mut best = 0.0f32;
    let mut results = Vec::new();
    let mut odd = [0.0f32; 5];
    let mut even = [0.0f32; 5];
    let mut d = lo;
    while d <= hi {
        let mut no = 0usize;
        let mut ne = 0usize;
        for k in 1..=9 {
            let Some(v) = at(from + dir * k as f32 * d) else {
                break;
            };
            if k % 2 == 1 {
                odd[no] = v;
                no += 1;
            } else {
                even[ne] = v;
                ne += 1;
            }
        }
        let n = no + ne;
        if no >= 1 && ne >= 1 {
            // Scoring the minimum of odd-tooth and even-tooth medians rejects half-step
            // subharmonics of a regular non-overlapping grid (where even teeth hit real card
            // edges while odd teeth fall in the empty interior).
            odd[..no].sort_by(f32::total_cmp);
            even[..ne].sort_by(f32::total_cmp);
            let med = odd[(no - 1) / 2].min(even[(ne - 1) / 2]);
            best = best.max(med);
            results.push((d, med, n));
        }
        d += 0.5;
    }
    if best <= 0.0 {
        return None;
    }
    let (a, b) = if dir < 0.0 {
        (
            (from - hi * 9.0).max(0.0) as usize,
            (from as usize).min(prof.len()),
        )
    } else {
        (
            (from as usize).min(prof.len()),
            ((from + hi * 9.0) as usize).min(prof.len()),
        )
    };
    if a >= b {
        return None;
    }
    let mut base = prof[a..b].to_vec();
    let mid = base.len() / 2;
    let baseline = (*base.select_nth_unstable_by(mid, f32::total_cmp).1).max(1.0);
    results
        .into_iter()
        .find(|&(_, s, _)| s >= best * 0.85)
        .map(|(step, s, n)| (step, s / baseline, n))
}

fn snap(prof: &[f32], at: f32, tol: f32) -> f32 {
    if prof.len() < 5 {
        return at;
    }
    let a = (at - tol).max(2.0) as usize;
    let b = ((at + tol) as usize).min(prof.len() - 3);
    if a >= b {
        return at;
    }
    (a..=b)
        .max_by(|&i, &j| prof[i].total_cmp(&prof[j]))
        .unwrap_or(a) as f32
}

fn median_f32(values: &mut [f32]) -> f32 {
    let mid = values.len() / 2;
    *values.select_nth_unstable_by(mid, f32::total_cmp).1
}

impl Shingles {
    /// Checks whether the edges near upright seed cards form a shingled grid/row pattern.
    /// Returns `None` quickly (~2-4 ms) on non-shingled photos.
    pub(crate) fn detect(edges: &Edges, found: &[Found], w: usize, h: usize) -> Option<Self> {
        let seeds: Vec<Rect> = found
            .iter()
            .map(|f| f.rect)
            .filter(|r| r.a.abs() < 4.0)
            .collect();
        if seeds.is_empty() {
            return None;
        }
        let (cw, _) = median_size(found);
        let ch = cw / CARD_RATIO;
        if cw < 40.0 || ch < 56.0 {
            return None;
        }

        // Probe both horizontal shingle directions across upright seeds (not just the single
        // outermost card, which may be an isolated Oshi off to the side).
        let probe_x = |dir_x: f32| -> Option<(f32, f32, f32, usize)> {
            let mut order = seeds.clone();
            if dir_x < 0.0 {
                order.sort_by(|a, b| b.x.total_cmp(&a.x));
            } else {
                order.sort_by(|a, b| a.x.total_cmp(&b.x));
            }
            let mut hits = Vec::new();
            for r in order.into_iter().take(12) {
                let edge_est = if dir_x < 0.0 { r.x } else { r.x + r.w };
                let ya = (r.y + 0.12 * ch).max(0.0) as usize;
                let yb = ((r.y + 0.50 * ch) as usize).min(h);
                if ya + 8 >= yb {
                    continue;
                }
                let colp = edges.vertical_profile(ya, yb);
                let x0 = snap(&colp, edge_est, 0.08 * cw);
                if let Some((dx, ratio, teeth)) = comb(&colp, x0, 0.38 * cw, 0.90 * cw, dir_x)
                    && teeth >= MIN_X_TEETH
                    && ratio >= MIN_COMB_RATIO
                {
                    hits.push((dx, ratio, x0));
                }
            }
            if hits.is_empty() {
                return None;
            }
            // Pick the anchor column with the most passing seeds (or highest ratio).
            let mut best_group: Vec<(f32, f32, f32)> = Vec::new();
            let mut best_score = 0.0f32;
            for &(_, _, ax) in &hits {
                let group: Vec<_> = hits
                    .iter()
                    .copied()
                    .filter(|&(_, _, x)| (x - ax).abs() <= cw * 0.45)
                    .collect();
                let score: f32 = group.iter().map(|h| h.1).sum();
                if group.len() > best_group.len()
                    || (group.len() == best_group.len() && score > best_score)
                {
                    best_group = group;
                    best_score = score;
                }
            }
            let mut dxs: Vec<f32> = best_group.iter().map(|h| h.0).collect();
            let mut ratios: Vec<f32> = best_group.iter().map(|h| h.1).collect();
            let mut anchors: Vec<f32> = best_group.iter().map(|h| h.2).collect();
            Some((
                median_f32(&mut dxs),
                median_f32(&mut ratios),
                median_f32(&mut anchors),
                best_group.len(),
            ))
        };

        let left_hit = probe_x(-1.0);
        let right_hit = probe_x(1.0);
        let (dir_x, dx, x_anchor) = match (left_hit, right_hit) {
            (Some((dx_l, r_l, a_l, n_l)), Some((dx_r, r_r, a_r, n_r))) => {
                if (n_l, r_l.to_bits()) >= (n_r, r_r.to_bits()) {
                    (-1.0, dx_l, a_l)
                } else {
                    (1.0, dx_r, a_r)
                }
            }
            (Some((dx_l, _, a_l, _)), None) => (-1.0, dx_l, a_l),
            (None, Some((dx_r, _, a_r, _))) => (1.0, dx_r, a_r),
            (None, None) => return None,
        };

        // Detect vertical row periodicity along the anchor column. Card artworks sit in the top
        // half, so lower rows overlap upper rows' text boxes (walking bottom-to-top, `dir_y = -1`,
        // tracking each row's exposed top edge).
        let (xa, xb) = if dir_x < 0.0 {
            (
                (x_anchor + 0.08 * cw).max(0.0) as usize,
                ((x_anchor + 0.45 * cw) as usize).min(w),
            )
        } else {
            (
                (x_anchor - 0.45 * cw).max(0.0) as usize,
                ((x_anchor - 0.08 * cw) as usize).min(w),
            )
        };
        let rowp = edges.horizontal_profile(xa, xb);

        let anchor_seeds: Vec<Rect> = seeds
            .iter()
            .copied()
            .filter(|r| {
                let edge_est = if dir_x < 0.0 { r.x } else { r.x + r.w };
                (edge_est - x_anchor).abs() <= cw * 0.6
            })
            .collect();
        let pool = if anchor_seeds.is_empty() {
            &seeds
        } else {
            &anchor_seeds
        };

        let bottom_seed = pool
            .iter()
            .copied()
            .max_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap();

        let y0_up = snap(&rowp, bottom_seed.y, 0.08 * ch);
        let up_comb = comb(&rowp, y0_up, 0.35 * ch, 1.05 * ch, -1.0)
            .filter(|&(_, r, n)| n >= MIN_Y_TEETH && r >= MIN_Y_RATIO);

        let dir_y = -1.0;
        let (dy, mut row_ys) = if let Some((dy_u, _, _)) = up_comb {
            let mut ys = Vec::new();
            let mut y = y0_up;
            while y > -0.05 * ch && ys.len() < 12 {
                ys.push(y);
                y -= dy_u;
            }
            (dy_u, ys)
        } else {
            let mut ys: Vec<f32> = Vec::new();
            let mut sorted = pool.to_vec();
            sorted.sort_by(|a, b| b.y.total_cmp(&a.y));
            for r in sorted {
                if !ys.iter().any(|&y| (y - r.y).abs() < 0.4 * ch) {
                    ys.push(r.y);
                }
            }
            (ch * 1.1, ys)
        };

        // Include any anchor seed row missed by the vertical lattice.
        for r in pool {
            if !row_ys.iter().any(|&y| (y - r.y).abs() < 0.35 * ch) {
                row_ys.push(r.y);
            }
        }
        row_ys.sort_by(|a, b| b.total_cmp(a));

        Some(Self {
            dir_x,
            dir_y,
            cw,
            ch,
            dx,
            dy,
            x_anchor,
            row_ys,
            next_row: 0,
            prev_row: vec![],
            empty_rows: 0,
            accepted: vec![],
        })
    }

    /// Processes one shingled row. Returns `true` when all rows are finished.
    pub(crate) fn step_row(
        &mut self,
        edges: &Edges,
        integral: &Integral,
        matcher: &Matcher,
        found: &[Found],
        w: usize,
        h: usize,
    ) -> bool {
        let Some(&y_est) = self.row_ys.get(self.next_row) else {
            return true;
        };
        self.next_row += 1;

        let (xa, xb) = if self.dir_x < 0.0 {
            (
                (self.x_anchor + 0.08 * self.cw).max(0.0) as usize,
                ((self.x_anchor + 0.45 * self.cw) as usize).min(w),
            )
        } else {
            (
                (self.x_anchor - 0.45 * self.cw).max(0.0) as usize,
                ((self.x_anchor - 0.08 * self.cw) as usize).min(w),
            )
        };
        let rowp = edges.horizontal_profile(xa, xb);
        let y_edge = snap(&rowp, y_est, 0.08 * self.ch);

        // Band for this row's vertical card edges (the exposed top or bottom strip).
        let (ba, bb) = if self.dir_y < 0.0 {
            let exposed_h = (0.50 * self.ch).min(self.dy * 0.9);
            (
                (y_edge + 0.10 * self.ch).max(0.0) as usize,
                ((y_edge + exposed_h) as usize).min(h),
            )
        } else {
            let exposed_h = (0.50 * self.ch).min(self.dy * 0.9);
            (
                (y_edge - exposed_h).max(0.0) as usize,
                ((y_edge - 0.10 * self.ch) as usize).min(h),
            )
        };
        if ba + 8 >= bb {
            return self.next_row >= self.row_ys.len();
        }
        let colp = edges.vertical_profile(ba, bb);

        let x_outer = snap(&colp, self.x_anchor, 0.10 * self.cw);
        let x_inner = snap(&colp, x_outer - self.dir_x * self.cw, 0.06 * self.cw);
        let rw = (x_inner - x_outer)
            .abs()
            .clamp(0.88 * self.cw, 1.12 * self.cw);
        let rh = rw / CARD_RATIO;

        // Re-fit this row's horizontal step tightly around the global step (±15%) to prevent
        // half-step harmonics.
        let step = comb(&colp, x_outer, self.dx * 0.85, self.dx * 1.15, self.dir_x)
            .map(|(s, _, _)| s)
            .unwrap_or(self.dx);

        let artworks = matcher.artworks();
        let mut row_rects: Vec<Rect> = Vec::new();
        let mut row_found: Vec<Found> = Vec::new();
        let mut existing = 0usize;
        let mut strong = 0usize;
        let mut weak = 0usize;
        let mut missed = 0usize;
        let mut missed_in_span = 0usize;
        let mut consec_miss = 0usize;

        let mut x_edge = x_outer;
        for col in 0..16usize {
            let rx = if self.dir_x < 0.0 {
                x_edge
            } else {
                x_edge - rw
            };
            let ry = if self.dir_y < 0.0 {
                y_edge
            } else {
                y_edge - rh
            };
            if rx < -0.15 * rw || rx + rw > w as f32 + 0.15 * rw {
                break;
            }
            let mut r = Rect::upright(rx, ry, rw, rh);

            // Refine this card's exposed horizontal edge.
            let (ca, cb) = if self.dir_x < 0.0 {
                (
                    (rx + 0.05 * rw).max(0.0) as usize,
                    ((rx + step * 0.9) as usize).min(w),
                )
            } else {
                (
                    (rx + rw - step * 0.9).max(0.0) as usize,
                    ((rx + rw - 0.05 * rw) as usize).min(w),
                )
            };
            if ca + 8 < cb {
                let rp = edges.horizontal_profile(ca, cb);
                let snapped_y = snap(&rp, y_edge, 0.04 * rh);
                r.y = if self.dir_y < 0.0 {
                    snapped_y
                } else {
                    snapped_y - rh
                };
            }

            let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
            if let Some(prev) = found.iter().find(|f| {
                let (fx, fy) = (f.rect.x + f.rect.w / 2.0, f.rect.y + f.rect.h / 2.0);
                (fx - cx).hypot(fy - cy) < rw * 0.30
            }) {
                row_rects.push(prev.rect);
                existing += 1;
                missed_in_span = missed;
                consec_miss = 0;
                let cur_edge = if self.dir_x < 0.0 {
                    prev.rect.x
                } else {
                    prev.rect.x + prev.rect.w
                };
                x_edge = snap(&colp, cur_edge + self.dir_x * step, 0.10 * step);
                continue;
            }

            // Mask out pixels covered by the adjacent on-top card and the on-top row.
            let mut parts = Vec::with_capacity(9);
            let mut rects = Vec::with_capacity(9);
            let occ_adj = row_rects.last().copied();
            for ox in [-3.0f32, 0.0, 3.0] {
                for oy in [-3.0f32, 0.0, 3.0] {
                    let rr = Rect::upright(r.x + ox, r.y + oy, r.w, r.h);
                    let light = integral.light(&rr, WINDOW, SAMPLES.0, SAMPLES.1);
                    let mut masked = [None; SAMPLES.0 * SAMPLES.1];
                    for (k, &l) in light.iter().enumerate() {
                        let (sx, sy) = (k % SAMPLES.0, k / SAMPLES.0);
                        let px = rr.x
                            + rr.w * (WINDOW[0] + WINDOW[2] * (sx as f32 + 0.5) / SAMPLES.0 as f32);
                        let py = rr.y
                            + rr.h * (WINDOW[1] + WINDOW[3] * (sy as f32 + 0.5) / SAMPLES.1 as f32);
                        let out = px < 0.0 || py < 0.0 || px >= w as f32 || py >= h as f32;
                        let covered = |o: &Rect| {
                            px >= o.x - 3.0
                                && py >= o.y - 3.0
                                && px < o.x + o.w + 3.0
                                && py < o.y + o.h + 3.0
                        };
                        let hidden = out
                            || occ_adj.as_ref().is_some_and(covered)
                            || self.prev_row.iter().any(covered);
                        if !hidden {
                            masked[k] = Some(l);
                        }
                    }
                    if let Some(part) = Partial::new_min(&masked, MIN_CELLS) {
                        parts.push(part);
                        rects.push(rr);
                    }
                }
            }

            let mut matched_here = false;
            if let Some((k, rec, margin)) = artworks.recognize_with_margin(&parts) {
                let best_r = rects[k];
                if rec.certainty >= STRONG_CERT && margin >= STRONG_MARGIN {
                    let (entry, color_ambig) =
                        matcher.disambiguate_entry(integral, &best_r, rec.entry);
                    row_found.push(Found {
                        rect: best_r,
                        dist: ACCEPT,
                        entry,
                        second: ACCEPT,
                        uncertain: color_ambig,
                        shingled: true,
                    });
                    r = best_r;
                    strong += 1;
                    missed_in_span = missed;
                    consec_miss = 0;
                    matched_here = true;
                } else if rec.certainty >= WEAK_CERT && margin >= WEAK_MARGIN {
                    let (entry, _) = matcher.disambiguate_entry(integral, &best_r, rec.entry);
                    row_found.push(Found {
                        rect: best_r,
                        dist: ACCEPT,
                        entry,
                        second: ACCEPT,
                        uncertain: true,
                        shingled: true,
                    });
                    r = best_r;
                    weak += 1;
                    missed_in_span = missed;
                    consec_miss = 0;
                    matched_here = true;
                }
            }
            if !matched_here {
                missed += 1;
                consec_miss += 1;
            }

            row_rects.push(r);
            if consec_miss >= 4 && (existing + strong + weak) > 0 {
                break;
            }
            // Anchor missed cells to the global lattice so a bad edge snap never compounds drift.
            let next_est = if matched_here {
                let cur_edge = if self.dir_x < 0.0 { r.x } else { r.x + r.w };
                cur_edge + self.dir_x * step
            } else {
                x_outer + self.dir_x * (col + 1) as f32 * step
            };
            x_edge = snap(&colp, next_est, 0.10 * step);
        }

        // All-or-nothing row gate over the matched span (excluding trailing empty space past the
        // row's end): at least 55% of the span must be strongly recognized or already known, and
        // the row must contain at least 3 recognized cards total.
        let span_cells = existing + strong + weak + missed_in_span;
        if !row_found.is_empty()
            && strong >= 2
            && existing + strong + weak >= 3
            && (existing + strong + weak) * 100 >= span_cells * 60
        {
            self.accepted.extend(row_found);
            self.prev_row = row_rects;
            self.empty_rows = 0;
        } else if existing + strong + weak >= 1 {
            // Even if this row didn't pass, keep its physical card footprint so upper rows stay
            // properly masked at the bottom.
            self.prev_row = row_rects;
            self.empty_rows = 0;
        } else {
            self.prev_row.clear();
            if !self.accepted.is_empty() || self.next_row >= 2 {
                self.empty_rows += 1;
                if self.empty_rows >= 2 {
                    return true;
                }
            }
        }

        self.next_row >= self.row_ys.len()
    }

    /// Returns the accepted shingled cards if enough were found to validate the grid.
    pub(crate) fn finish(self) -> Vec<Found> {
        if self.accepted.len() >= MIN_COMMIT {
            self.accepted
        } else {
            vec![]
        }
    }
}
