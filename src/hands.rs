//! Islo's own grab pointers: an open hand (you can pick this up) and a closed
//! hand (you're holding it). Windows has neither, only the pointing hand for
//! links. Drawn here as shapes, so each is sharp at whatever size Windows
//! draws pointers on a display; platform.rs turns the pixels into a cursor.

/// A segment with round ends, `r` thick each side (grid units).
type Capsule = ((f32, f32), (f32, f32), f32);

struct Hand {
    /// the palm: left, top, right, bottom, corner radius
    palm: (f32, f32, f32, f32, f32),
    /// fingers and thumb, each a capsule; knuckles are capsules of no length
    parts: &'static [Capsule],
    /// the dark lines between fingers, drawn inside the hand
    creases: &'static [((f32, f32), (f32, f32))],
}

// Both on a 32 x 32 grid, the hand's middle at the grid's middle.
const OPEN: Hand = Hand {
    palm: (9.5, 15.0, 24.5, 28.5, 4.5),
    parts: &[
        ((11.9, 17.0), (11.3, 7.4), 2.05),  // index
        ((15.8, 16.0), (15.7, 5.4), 2.1),   // middle
        ((19.7, 16.0), (20.0, 6.6), 2.05),  // ring
        ((23.2, 17.5), (24.0, 10.0), 1.9),  // little
        ((11.0, 22.0), (5.8, 15.8), 2.0),   // thumb
    ],
    creases: &[((13.8, 10.8), (13.85, 14.6)), ((17.75, 10.0), (17.8, 14.6)), ((21.6, 11.8), (21.5, 15.2))],
};

const CLOSED: Hand = Hand {
    palm: (9.5, 13.6, 24.5, 27.5, 4.5),
    parts: &[
        ((12.2, 14.6), (12.2, 14.6), 2.4), // knuckles: just peeking over the fist
        ((16.0, 13.9), (16.0, 13.9), 2.4),
        ((19.8, 14.1), (19.8, 14.1), 2.4),
        ((23.0, 15.2), (23.0, 15.2), 2.25),
        ((11.0, 20.5), (7.0, 16.0), 2.0), // thumb
    ],
    creases: &[((14.1, 12.6), (14.1, 15.2)), ((17.9, 12.2), (17.9, 15.0)), ((21.5, 12.8), (21.5, 15.4))],
};

fn capsule(p: (f32, f32), a: (f32, f32), b: (f32, f32), r: f32) -> f32 {
    let (pa, ba) = ((p.0 - a.0, p.1 - a.1), (b.0 - a.0, b.1 - a.1));
    let len = ba.0 * ba.0 + ba.1 * ba.1;
    let t = if len > 0.0 { ((pa.0 * ba.0 + pa.1 * ba.1) / len).clamp(0.0, 1.0) } else { 0.0 };
    ((pa.0 - ba.0 * t).powi(2) + (pa.1 - ba.1 * t).powi(2)).sqrt() - r
}

fn round_rect(p: (f32, f32), (x0, y0, x1, y1, r): (f32, f32, f32, f32, f32)) -> f32 {
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let (hx, hy) = ((x1 - x0) / 2.0 - r, (y1 - y0) / 2.0 - r);
    let (qx, qy) = ((p.0 - cx).abs() - hx, (p.1 - cy).abs() - hy);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
}

/// A hand `n` x `n` pixels: straight-alpha BGRA rows, top to bottom. White,
/// with a black outline and creases, like Windows' own pointers.
pub fn hand(closed: bool, n: u32) -> Vec<u8> {
    let h = if closed { &CLOSED } else { &OPEN };
    let k = n as f32 / 32.0; // px per grid unit
    let outline = 1.15 * k.max(1.0); // px
    let crease = (0.6 * k).max(0.75);
    const SS: usize = 4; // samples per pixel, each way
    let mut out = vec![0u8; (n * n * 4) as usize];
    for py in 0..n {
        for px in 0..n {
            let (mut cover, mut white) = (0.0f32, 0.0f32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let p = ((px as f32 + (sx as f32 + 0.5) / SS as f32) / k, (py as f32 + (sy as f32 + 0.5) / SS as f32) / k);
                    // distance to the hand's edge, in px (below 0: inside)
                    let d = h.parts.iter().map(|&(a, b, r)| capsule(p, a, b, r)).fold(round_rect(p, h.palm), f32::min) * k;
                    if d >= 0.0 {
                        continue;
                    }
                    cover += 1.0;
                    let in_crease = h.creases.iter().any(|&(a, b)| capsule(p, a, b, 0.0) * k < crease / 2.0);
                    if d < -outline && !in_crease {
                        white += 1.0;
                    }
                }
            }
            if cover > 0.0 {
                let i = ((py * n + px) * 4) as usize;
                let g = (white / cover * 255.0).round() as u8;
                out[i..i + 4].copy_from_slice(&[g, g, g, (cover / (SS * SS) as f32 * 255.0).round() as u8]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(px: &[u8], n: u32, x: u32, y: u32) -> u8 {
        px[((y * n + x) * 4 + 3) as usize]
    }

    #[test]
    fn hands_are_white_with_a_black_edge_and_fit_their_box() {
        for closed in [false, true] {
            for n in [32, 48, 64] {
                let px = hand(closed, n);
                // the palm's middle is solid white
                let i = (((n * 22 / 32) * n + n / 2) * 4) as usize;
                assert_eq!(&px[i..i + 4], &[255, 255, 255, 255], "closed {closed}, {n} px");
                // the corners are empty, and nothing touches the box's edges
                for e in 0..n {
                    for (x, y) in [(e, 0), (e, n - 1), (0, e), (n - 1, e)] {
                        assert_eq!(alpha(&px, n, x, y), 0, "closed {closed}, {n} px at {x},{y}");
                    }
                }
            }
        }
        // the open hand reaches higher (its fingers) than the closed one
        let top = |px: &[u8], n: u32| (0..n).find(|&y| (0..n).any(|x| alpha(px, n, x, y) > 0)).unwrap();
        assert!(top(&hand(false, 32), 32) + 4 < top(&hand(true, 32), 32));
    }
}
