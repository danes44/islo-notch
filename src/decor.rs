//! Winter decorations on the taskbar (Settings › Snow › Decorations): which
//! pieces stand where, how big they are, the fairy lights' string, and each
//! piece's outline so the snow can settle on it. The pieces are drawn by
//! ui/decor.slint; app.rs puts their window on the taskbar's top edge.

/// The pieces, in the order of `DecorPiece.kind` in decor.slint.
pub const KINDS: [&str; 5] = ["tree", "snowman", "gifts", "cane", "lantern"];

/// What a fresh install puts up: a tree with gifts and a lantern on the left,
/// a snowman on the right, lights along the whole edge.
pub const DEFAULT_ITEMS: &str = "tree@0.070,gifts@0.110,lantern@0.260,snowman@0.790,lights";

/// Each piece's view box (width, height): its drawing's proportions.
const BOX: [(f32, f32); 5] = [(40.0, 56.0), (36.0, 56.0), (48.0, 32.0), (20.0, 50.0), (26.0, 44.0)];

/// Each piece's height on the taskbar (logical px) at Small, Medium, Large.
const HEIGHTS: [[f32; 3]; 5] = [[30.0, 46.0, 58.0], [26.0, 41.0, 51.0], [12.0, 19.0, 24.0], [18.0, 28.0, 35.0], [19.0, 30.0, 37.0]];
const LIGHTS_H: [f32; 3] = [10.0, 15.0, 18.0];

/// The decorations window's height (logical px): the tallest piece at Large, and a little.
pub const BAR_H: f32 = 64.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// (kind, where its middle stands: 0 left end of the taskbar .. 1 right end)
    pub pieces: Vec<(usize, f32)>,
    pub lights: bool,
}

impl Layout {
    pub fn parse(s: &str) -> Layout {
        let mut pieces: Vec<(usize, f32)> = Vec::new();
        let mut lights = false;
        for part in s.split(',') {
            let part = part.trim();
            if part == "lights" {
                lights = true;
                continue;
            }
            let Some((name, at)) = part.split_once('@') else { continue };
            let Some(kind) = KINDS.iter().position(|k| *k == name) else { continue };
            let Ok(at) = at.parse::<f32>() else { continue };
            if at.is_finite() && !pieces.iter().any(|p| p.0 == kind) {
                pieces.push((kind, at.clamp(0.0, 1.0)));
            }
        }
        Layout { pieces, lights }
    }

    pub fn to_config(&self) -> String {
        let mut parts: Vec<String> = self.pieces.iter().map(|(k, at)| format!("{}@{:.3}", KINDS[*k], at)).collect();
        if self.lights {
            parts.push("lights".into());
        }
        parts.join(",")
    }

    /// Put a piece up (in the first free spot) or take it away; 5 is the lights.
    pub fn toggle(&mut self, kind: usize) {
        if kind == 5 {
            self.lights = !self.lights;
        } else if let Some(i) = self.pieces.iter().position(|p| p.0 == kind) {
            self.pieces.remove(i);
        } else if kind < KINDS.len() {
            let at = self.free_spot();
            self.pieces.push((kind, at));
        }
    }

    /// Move a piece that's up to a new spot (its middle: 0 left .. 1 right).
    pub fn place(&mut self, kind: usize, at: f32) {
        if let Some(p) = self.pieces.iter_mut().find(|p| p.0 == kind) {
            p.1 = at.clamp(0.0, 1.0);
        }
    }

    /// The spot farthest from every piece (and from the ends), so a new one
    /// doesn't land on another.
    fn free_spot(&self) -> f32 {
        (0..=40)
            .map(|i| 0.04 + 0.92 * i as f32 / 40.0)
            .max_by(|a, b| {
                let gap = |x: f32| self.pieces.iter().map(|p| (p.1 - x).abs()).fold(1.0f32, f32::min);
                gap(*a).total_cmp(&gap(*b))
            })
            .unwrap_or(0.5)
    }
}

/// A saved layout read back safely (only what `Layout` understands).
pub fn clean(s: &str) -> String {
    Layout::parse(s).to_config()
}

/// A piece's size on the taskbar (logical px) at a size setting.
pub fn size(kind: usize, setting: i32) -> (f32, f32) {
    let h = HEIGHTS[kind.min(4)][setting.clamp(0, 2) as usize];
    let (bw, bh) = BOX[kind.min(4)];
    (h * bw / bh, h)
}

pub fn heights(setting: i32) -> Vec<f32> {
    (0..5).map(|k| size(k, setting).1).collect()
}

pub fn lights_h(setting: i32) -> f32 {
    LIGHTS_H[setting.clamp(0, 2) as usize]
}

/// Each piece's left edge (logical px) on a taskbar `width` wide, kept
/// inside it.
pub fn lefts(layout: &Layout, width: f32, setting: i32) -> Vec<(usize, f32)> {
    layout
        .pieces
        .iter()
        .map(|&(k, at)| {
            let (w, _) = size(k, setting);
            (k, (at * width - w / 2.0).clamp(0.0, (width - w).max(0.0)))
        })
        .collect()
}

/// The fairy lights along `width` (logical px), `h` tall: the wire's path (in
/// px) and each bulb (its middle, its top, its color).
pub fn lights(width: f32, h: f32) -> (String, Vec<(f32, f32, u32)>) {
    let swag = h * 3.6;
    let n = (width / swag).ceil().max(1.0) as usize;
    let (top, dip) = (h * 0.08, h * 0.62);
    let ctrl = dip * 2.0 - top;
    let mut wire = format!("M0 {top:.1}");
    let mut bulbs = Vec::new();
    const COLORS: [u32; 5] = [0xf3cf4a, 0xfc90bc, 0x71bfff, 0x6fd087, 0xf99f55];
    let bw = h * 0.3;
    for i in 0..n {
        let x0 = i as f32 * swag;
        wire += &format!(" Q{:.1} {:.1} {:.1} {:.1}", x0 + swag / 2.0, ctrl, x0 + swag, top);
        for t in [0.25f32, 0.5, 0.75] {
            let x = x0 + swag * t;
            if x > width - bw {
                continue;
            }
            let y = (1.0 - t) * (1.0 - t) * top + 2.0 * (1.0 - t) * t * ctrl + t * t * top;
            bulbs.push((x, y - bw * 0.14, COLORS[bulbs.len() % COLORS.len()]));
        }
    }
    (wire, bulbs)
}

/// The top of a piece's outline, for each pixel column of its `w` x `h` box:
/// how far down from the box's top the first solid point is (None: nothing in
/// that column). Snow settles along it, like on a desktop icon.
pub fn edge(kind: usize, w: usize, h: usize) -> Vec<Option<f32>> {
    let k = h as f32 / BOX[kind.min(4)].1;
    (0..w)
        .map(|c| {
            let x = (c as f32 + 0.5) / k; // view-box x
            top_at(kind, x).map(|y| y * k)
        })
        .collect()
}

/// The highest point of a piece's drawing at view-box x (view-box units).
fn top_at(kind: usize, x: f32) -> Option<f32> {
    let circle = |cx: f32, cy: f32, r: f32| ((x - cx).abs() <= r).then(|| cy - (r * r - (x - cx) * (x - cx)).sqrt());
    let span = |x0: f32, x1: f32, y: f32| (x >= x0 && x <= x1).then_some(y);
    let tops: Vec<Option<f32>> = match kind {
        // three tiers, each a triangle from its peak (the star sits on top)
        0 => [(4.0, 20.0, 8.5), (11.0, 33.0, 13.0), (20.0, 47.0, 18.0)]
            .iter()
            .map(|&(peak, base, half): &(f32, f32, f32)| ((x - 20.0).abs() <= half).then(|| peak + (base - peak) * (x - 20.0).abs() / half))
            .collect(),
        // hat, head, body
        1 => vec![span(13.8, 22.2, 2.6), span(11.0, 25.0, 10.4), circle(18.0, 17.5, 6.5), circle(18.0, 31.0, 8.5), circle(18.0, 45.0, 10.5)],
        // the boxes' lids (the bows are too small to hold snow)
        2 => vec![span(2.0, 28.0, 12.0), span(29.0, 46.0, 18.0)],
        // the hook, then the shaft
        3 => vec![circle(13.0, 14.0, 8.5), span(4.5, 9.5, 14.0)],
        // the cap and the base (the ring is too thin)
        4 => vec![span(9.0, 17.0, 7.4), span(6.0, 20.0, 11.0), span(5.0, 21.0, 32.0)],
        _ => vec![],
    };
    tops.into_iter().flatten().reduce(f32::min)
}

/// Is it December right now (local time)?
pub fn december() -> bool {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    t.wMonth == 12
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_round_trip_and_ignore_junk() {
        let l = Layout::parse(DEFAULT_ITEMS);
        assert_eq!(l.pieces.len(), 4);
        assert!(l.lights);
        assert_eq!(l.to_config(), DEFAULT_ITEMS);
        // unknown names, bad numbers, repeats and out-of-range spots
        let l = Layout::parse("tree@0.5,tree@0.9,dragon@0.1,cane@x,snowman@4, lights ,");
        assert_eq!(l.pieces, vec![(0, 0.5), (1, 1.0)]);
        assert!(l.lights);
        assert_eq!(clean(""), "");
    }

    #[test]
    fn a_new_piece_lands_away_from_the_others() {
        let mut l = Layout::parse("tree@0.100,snowman@0.900");
        l.toggle(3);
        let at = l.pieces.iter().find(|p| p.0 == 3).unwrap().1;
        assert!((at - 0.5).abs() < 0.05, "{at}");
        l.toggle(3);
        assert!(!l.pieces.iter().any(|p| p.0 == 3));
        l.toggle(5);
        assert!(l.lights);
    }

    #[test]
    fn a_dragged_piece_stays_where_it_was_put() {
        let mut l = Layout::parse(DEFAULT_ITEMS);
        l.place(1, 0.42);
        assert_eq!(Layout::parse(&l.to_config()).pieces.iter().find(|p| p.0 == 1).map(|p| p.1), Some(0.42));
        // off either end: back at the end; a piece that isn't up stays down
        l.place(0, -3.0);
        assert_eq!(l.pieces[0], (0, 0.0));
        l.place(3, 0.5);
        assert!(!l.pieces.iter().any(|p| p.0 == 3));
    }

    #[test]
    fn pieces_stay_on_the_taskbar() {
        let l = Layout::parse("tree@0.000,snowman@1.000");
        for (k, x) in lefts(&l, 1000.0, 2) {
            let (w, _) = size(k, 2);
            assert!(x >= 0.0 && x + w <= 1000.0, "{k} at {x}");
        }
    }

    #[test]
    fn snow_lies_on_the_outline() {
        // the tree: highest in the middle, lower toward its sides, nothing past them
        let e = edge(0, 40, 56);
        let mid = e[20].unwrap();
        assert!(mid < 6.0, "{mid}");
        assert!(e[5].unwrap() > e[15].unwrap());
        assert!(e[0].is_none() || e[0].unwrap() > 40.0);
        // the gifts: the big box's lid is higher than the small one's
        let g = edge(2, 48, 32);
        assert_eq!(g[10], Some(12.0));
        assert_eq!(g[40], Some(18.0));
        // the snowman's hat is its top
        let s = edge(1, 36, 56);
        assert!((s[18].unwrap() - 2.6).abs() < 0.01);
    }

    #[test]
    fn the_lights_hang_along_the_whole_width() {
        let (wire, bulbs) = lights(400.0, 10.0);
        assert!(wire.starts_with("M0 "));
        assert!(bulbs.len() >= 30);
        assert!(bulbs.iter().all(|b| b.0 > 0.0 && b.0 < 400.0 && b.1 >= 0.0 && b.1 < 10.0));
    }
}
