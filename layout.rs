//! The rules for what fits on the bar at a given width. No Windows calls here,
//! so every rule can be tested on its own. All sizes are at normal (100%) scaling.

/// Space between two tiles.
pub const TILE_GAP: f32 = 2.0;
/// Width of the "more" mark that stands for hidden tiles.
pub const MORE_W: f32 = 30.0;
/// The bar is never narrower than this: one small tile, the "more" mark,
/// and just enough room for the Yes/No question.
pub const MIN_W: f32 = 96.0;

/// The three widths of one tile: with its arrow, without it, and its smallest form.
pub type Widths = [f32; 3];

#[derive(Debug, PartialEq)]
pub struct BarLayout {
    /// 0: arrows shown. 1: no arrows. 2: smallest form.
    pub mode: usize,
    /// Tiles on the bar, as (tile number, left edge, width), left to right.
    pub shown: Vec<(usize, f32, f32)>,
    /// Tile numbers that did not fit.
    pub hidden: Vec<usize>,
    /// Left edge of the "more" mark, when some tiles are hidden.
    pub more_x: Option<f32>,
}

/// The width at which every tile shows in full. The bar never grows past this.
pub fn full_width(tiles: &[Widths]) -> f32 {
    tiles.iter().map(|w| w[0]).sum::<f32>() + TILE_GAP * tiles.len().saturating_sub(1) as f32
}

/// Decides what the bar shows at `width`.
///
/// Tiles first lose the arrow, then take their smallest form, and only then drop off,
/// one at a time, behind a "more" mark. `keep` lists the tile numbers from kept-longest
/// to dropped-first. A tile with a warning is always dropped last.
pub fn arrange(width: f32, tiles: &[Widths], keep: &[usize], warned: &[bool]) -> BarLayout {
    let place = |mode: usize, which: &[usize]| {
        let mut x = 0.0;
        let mut shown = Vec::with_capacity(which.len());
        for &i in which {
            shown.push((i, x, tiles[i][mode]));
            x += tiles[i][mode] + TILE_GAP;
        }
        (shown, x)
    };
    let all: Vec<usize> = (0..tiles.len()).collect();
    for mode in 0..3 {
        let total = tiles.iter().map(|w| w[mode]).sum::<f32>() + TILE_GAP * tiles.len().saturating_sub(1) as f32;
        if total <= width + 0.01 {
            return BarLayout { mode, shown: place(mode, &all).0, hidden: Vec::new(), more_x: None };
        }
    }
    // Not everything fits even at the smallest size: keep the most important tiles.
    let mut order: Vec<usize> = keep.to_vec();
    order.sort_by_key(|&i| !warned.get(i).copied().unwrap_or(false)); // stable: warned first, then `keep` order
    let mut used = MORE_W;
    let mut kept = Vec::new();
    for &i in &order {
        let add = tiles[i][2] + TILE_GAP;
        if used + add <= width + 0.01 || kept.is_empty() {
            kept.push(i);
            used += add;
        } else {
            break;
        }
    }
    let visible: Vec<usize> = all.iter().copied().filter(|i| kept.contains(i)).collect();
    let hidden: Vec<usize> = all.iter().copied().filter(|i| !kept.contains(i)).collect();
    let (shown, next_x) = place(2, &visible);
    BarLayout { mode: 2, shown, hidden, more_x: Some(next_x) }
}

/// How the "Keep this size?" question is written, by how much room there is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Form {
    /// "Keep this size?  Yes  No  8 s"
    Full,
    /// "Keep?  Yes  No  8 s"
    Short,
    /// "Keep?" with a tick and a cross
    Tiny,
}

/// Where each part of the question sits, as (left edge, width).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ask {
    pub form: Form,
    pub label: (f32, f32),
    pub yes: (f32, f32),
    pub no: (f32, f32),
    pub seconds: Option<(f32, f32)>,
}

/// Lays the question out, centred, over a bar of the given width.
pub fn ask(width: f32) -> Ask {
    // label, yes, no, seconds, space between parts
    let (form, label, yes, no, seconds, gap) = if width >= 226.0 {
        (Form::Full, 94.0, 40.0, 36.0, Some(24.0), 8.0)
    } else if width >= 152.0 {
        (Form::Short, 36.0, 36.0, 32.0, Some(24.0), 6.0)
    } else {
        (Form::Tiny, 36.0, 24.0, 24.0, None, 3.0)
    };
    let total = label + gap + yes + gap + no + seconds.map(|s| gap + s).unwrap_or(0.0);
    let mut x = ((width - total) / 2.0).max(0.0);
    let mut next = |w: f32| {
        let at = (x, w);
        x += w + gap;
        at
    };
    let label = next(label);
    let yes = next(yes);
    let no = next(no);
    let seconds = seconds.map(&mut next);
    Ask { form, label, yes, no, seconds }
}

/// The same question on an upright bar: its parts stacked, as (top edge, height). Fits in `MIN_W`.
pub fn ask_upright(length: f32) -> Ask {
    const GAP: f32 = 4.0;
    let mut y = ((length - (16.0 + 24.0 + 24.0 + 14.0 + 3.0 * GAP)) / 2.0).max(0.0);
    let mut next = |h: f32| {
        let at = (y, h);
        y += h + GAP;
        at
    };
    Ask { form: Form::Short, label: next(16.0), yes: next(24.0), no: next(24.0), seconds: Some(next(14.0)) }
}

/// How wide the tiles are on an upright taskbar of this thickness: a small margin at each side,
/// and never so wide that they look stretched.
pub fn upright_across(thick: f32) -> f32 {
    (thick - 8.0).max(40.0).min(72.0).min(thick)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Network, CPU, Memory: the three tiles of step 2.
    const TILES: [Widths; 3] = [[90.0, 76.0, 76.0], [64.0, 50.0, 50.0], [64.0, 50.0, 50.0]];
    const KEEP: [usize; 3] = [1, 0, 2]; // CPU kept longest, then Network, Memory dropped first
    const CALM: [bool; 3] = [false; 3];

    fn ids(l: &BarLayout) -> Vec<usize> {
        l.shown.iter().map(|t| t.0).collect()
    }

    #[test]
    fn everything_shows_in_full_at_full_width() {
        let l = arrange(full_width(&TILES), &TILES, &KEEP, &CALM);
        assert_eq!((l.mode, ids(&l), l.more_x), (0, vec![0, 1, 2], None));
        assert_eq!(full_width(&TILES), 222.0);
    }

    #[test]
    fn arrows_go_first() {
        let l = arrange(221.0, &TILES, &KEEP, &CALM);
        assert_eq!((l.mode, ids(&l)), (1, vec![0, 1, 2]));
        assert!(l.hidden.is_empty());
    }

    #[test]
    fn then_tiles_drop_behind_the_more_mark_least_important_first() {
        let l = arrange(179.0, &TILES, &KEEP, &CALM);
        assert_eq!((ids(&l), l.hidden.clone()), (vec![0, 1], vec![2])); // Memory dropped
        assert_eq!(l.more_x, Some(76.0 + 2.0 + 50.0 + 2.0));
        let l = arrange(120.0, &TILES, &KEEP, &CALM);
        assert_eq!((ids(&l), l.hidden.clone()), (vec![1], vec![0, 2])); // only CPU left
    }

    #[test]
    fn one_tile_always_stays() {
        let l = arrange(MIN_W, &TILES, &KEEP, &CALM);
        assert_eq!(ids(&l), vec![1]);
        let l = arrange(10.0, &TILES, &KEEP, &CALM);
        assert_eq!(ids(&l), vec![1]);
    }

    #[test]
    fn a_tile_with_a_warning_is_dropped_last() {
        let memory_warns = [false, false, true];
        let l = arrange(120.0, &TILES, &KEEP, &memory_warns);
        assert_eq!((ids(&l), l.hidden.clone()), (vec![2], vec![0, 1]));
    }

    #[test]
    fn what_is_shown_never_runs_past_the_width() {
        let mut w = MIN_W;
        while w <= 230.0 {
            let l = arrange(w, &TILES, &KEEP, &CALM);
            let tiles_end = l.shown.last().map(|t| t.1 + t.2).unwrap_or(0.0);
            let end = l.more_x.map(|x| x + MORE_W).unwrap_or(tiles_end);
            assert!(end <= w + 0.01, "at width {w} the bar ends at {end}");
            w += 1.0;
        }
    }

    #[test]
    fn the_question_fits_at_every_width() {
        let mut w = MIN_W;
        while w <= 700.0 {
            let a = ask(w);
            let end = a.seconds.map(|s| s.0 + s.1).unwrap_or(a.no.0 + a.no.1);
            assert!(a.label.0 >= 0.0 && end <= w + 0.01, "at width {w} the question runs from {} to {end}", a.label.0);
            assert!(a.yes.0 >= a.label.0 + a.label.1 && a.no.0 >= a.yes.0 + a.yes.1, "parts overlap at width {w}");
            w += 1.0;
        }
        for length in [MIN_W, 120.0, 270.0] {
            let a = ask_upright(length);
            let seconds = a.seconds.unwrap();
            assert!(a.label.0 >= 0.0 && a.yes.0 >= a.label.0 + a.label.1 && a.no.0 >= a.yes.0 + a.yes.1);
            assert!(seconds.0 >= a.no.0 + a.no.1 && seconds.0 + seconds.1 <= length);
        }
        assert_eq!([48.0, 36.0, 62.0, 200.0].map(upright_across), [40.0, 36.0, 54.0, 72.0]);
        assert_eq!(ask(MIN_W).form, Form::Tiny);
        assert_eq!(ask(160.0).form, Form::Short);
        assert_eq!(ask(300.0).form, Form::Full);
    }
}
