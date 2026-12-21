//! Pure geometry rules: directional scoring, placement of new windows, snapping, filling
//! free space, neighbouring screens.

use aleph_config::Direction;

use crate::geom::{Point, Rect, Size};

/// Score of `candidate` seen from `origin` when looking towards `dir`: lower is better.
/// `None` when it isn't in that direction. Distance along the direction counts once,
/// distance across it twice, so windows roughly in line win.
pub fn direction_score(origin: Point, candidate: Point, dir: Direction) -> Option<f64> {
    let (ux, uy) = dir.vector();
    let dx = candidate.x - origin.x;
    let dy = candidate.y - origin.y;
    let along = dx * ux + dy * uy;
    let across = (dx * uy - dy * ux).abs();
    (along > 1.0).then_some(along + 2.0 * across)
}

/// The rectangle covering all of `rects`.
pub fn bounding_box<'a>(rects: impl IntoIterator<Item = &'a Rect>) -> Option<Rect> {
    rects.into_iter().fold(None, |acc: Option<Rect>, r| Some(acc.map_or(*r, |a| a.union(r))))
}

fn is_free(candidate: &Rect, others: &[Rect], gap: f64) -> bool {
    let keep = (gap - 0.5).max(0.0);
    others.iter().all(|o| !candidate.overlaps(&o.expand(keep)))
}

fn beside(a: &Rect, size: Size, gap: f64) -> [Rect; 4] {
    [
        Rect::new(a.right() + gap, a.y, size.w, size.h),
        Rect::new(a.x, a.bottom() + gap, size.w, size.h),
        Rect::new(a.x - gap - size.w, a.y, size.w, size.h),
        Rect::new(a.x, a.y - gap - size.h, size.w, size.h),
    ]
}

/// The first `count` cells of a square spiral on a grid (y down): the centre, then right
/// 1, down 1, left 2, up 2, right 3, down 3, …
pub fn square_spiral(count: usize) -> Vec<(i32, i32)> {
    const STEPS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
    let mut cells = vec![(0, 0)];
    let (mut x, mut y, mut run, mut turn) = (0, 0, 1, 0);
    while cells.len() < count {
        for _ in 0..2 {
            let (dx, dy) = STEPS[turn % 4];
            for _ in 0..run {
                x += dx;
                y += dy;
                cells.push((x, y));
            }
            turn += 1;
        }
        run += 1;
    }
    cells.truncate(count);
    cells
}

/// Where a window of `size` goes in a square spiral, and its cell. `slots` are the windows
/// already in the spiral with their cells; `others` every window it must not cover.
///
/// The first window is centred on the canvas origin. Each next one takes the first free
/// cell: windows in a column share their left edge (right edge left of the centre), in a
/// row their top edge (bottom edge above the centre); a new column or row starts `gap`
/// past the ones before it. A free cell inside the spiral (its window closed) is reused
/// when the window fits there; past the spiral's end, a window that would cover another
/// moves on in the direction the spiral goes.
pub fn place_in_square_spiral(
    size: Size,
    slots: &[((i32, i32), Rect)],
    others: &[Rect],
    gap: f64,
) -> (Point, (i32, i32)) {
    if slots.is_empty() {
        return (Rect::centered(Point::new(0.0, 0.0), size).origin(), (0, 0));
    }
    let cells = square_spiral(4096);
    let used = |c: &(i32, i32)| slots.iter().any(|(s, _)| s == c);
    let last = cells.iter().rposition(used).unwrap_or(0);
    let covers = |r: &Rect| others.iter().find(|o| r.intersection(o).is_some_and(|i| i.area() > 0.5)).copied();
    for (n, &cell) in cells.iter().enumerate().filter(|(_, c)| !used(c)) {
        let mut r = Rect::from_origin_size(spiral_origin(cell, size, slots, gap), size);
        if n < last {
            if covers(&r).is_none() {
                return (r.origin(), cell);
            }
            continue;
        }
        let (px, py) = cells[n - 1];
        for _ in 0..=others.len() {
            let Some(o) = covers(&r) else { break };
            match (cell.0 - px, cell.1 - py) {
                (1, _) => r.x = o.right() + gap,
                (-1, _) => r.x = o.x - gap - r.w,
                (_, 1) => r.y = o.bottom() + gap,
                _ => r.y = o.y - gap - r.h,
            }
        }
        return (r.origin(), cell);
    }
    let b = bounding_box(others).unwrap_or_default();
    (Point::new(b.right() + gap, b.y), (i32::MAX, 0))
}

/// Where a window of `size` goes in `cell`, from the rows and columns around it.
fn spiral_origin(cell: (i32, i32), size: Size, slots: &[((i32, i32), Rect)], gap: f64) -> Point {
    // one axis at a time: (cell index, start, end) of each slot along it
    let place = |at: i32, length: f64, lines: &[(i32, f64, f64)]| -> f64 {
        let same: Vec<_> = lines.iter().filter(|l| l.0 == at).collect();
        if !same.is_empty() {
            return if at >= 0 {
                same.iter().map(|l| l.1).fold(f64::INFINITY, f64::min)
            } else {
                same.iter().map(|l| l.2).fold(f64::NEG_INFINITY, f64::max) - length
            };
        }
        let before = lines.iter().filter(|l| l.0 < at).map(|l| l.2).fold(f64::NEG_INFINITY, f64::max);
        let after = lines.iter().filter(|l| l.0 > at).map(|l| l.1).fold(f64::INFINITY, f64::min);
        match at.cmp(&0) {
            std::cmp::Ordering::Greater if before.is_finite() => before + gap,
            std::cmp::Ordering::Less if after.is_finite() => after - gap - length,
            _ => -length / 2.0,
        }
    };
    let columns: Vec<_> = slots.iter().map(|(c, r)| (c.0, r.x, r.right())).collect();
    let rows: Vec<_> = slots.iter().map(|(c, r)| (c.1, r.y, r.bottom())).collect();
    Point::new(place(cell.0, size.w, &columns), place(cell.1, size.h, &rows))
}

/// Where a new window of `size` goes, beside the focused window: next to it if there is
/// room in view, else next to the window nearest to it that has room, else beside it out
/// of view, else in the middle of the view. Returns the top-left corner.
pub fn place_near_focus(size: Size, focused: Option<&Rect>, others: &[Rect], usable: &Rect, gap: f64) -> Point {
    let middle = Rect::centered(usable.center(), size).origin();
    let Some(focused) =
        focused.filter(|f| f.intersection(usable).is_some_and(|i| i.area() >= 0.3 * f.area().min(usable.area())))
    else {
        return middle;
    };
    let mut anchors: Vec<&Rect> = others.iter().filter(|o| o.intersection(usable).is_some()).collect();
    anchors.sort_by(|a, b| {
        let fa = a.center().distance2(focused.center());
        let fb = b.center().distance2(focused.center());
        fa.total_cmp(&fb)
    });
    anchors.insert(0, focused);
    for anchor in &anchors {
        for c in beside(anchor, size, gap) {
            if usable.contains_rect(&c) && is_free(&c, others, gap) {
                return c.origin();
            }
        }
    }
    for c in beside(focused, size, gap) {
        if is_free(&c, others, gap) {
            return c.origin();
        }
    }
    middle
}

/// Which edges of a window a resize moves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Edges {
    pub const ALL: Edges = Edges { left: true, right: true, top: true, bottom: true };
}

fn best(current: Option<f64>, d: f64, threshold: f64) -> Option<f64> {
    if d.abs() > threshold {
        return current;
    }
    match current {
        Some(c) if c.abs() <= d.abs() => Some(c),
        _ => Some(d),
    }
}

/// Snaps the moving edges of `rect` to the edges of `others`: next to them with `gap`
/// between, or aligned with them, when within `threshold`. Moving all four edges moves
/// the window; moving some resizes it.
pub fn snap(rect: Rect, others: &[Rect], gap: f64, threshold: f64, edges: Edges) -> Rect {
    let moving = edges == Edges::ALL;
    let (mut dx, mut dy) = (None, None);
    for o in others {
        let near_v = rect.y < o.bottom() + threshold && o.y < rect.bottom() + threshold;
        let near_h = rect.x < o.right() + threshold && o.x < rect.right() + threshold;
        // side by side: edges next to each other with the gap, tops and bottoms aligned
        if near_v {
            if edges.left {
                dx = best(dx, o.right() + gap - rect.x, threshold);
            }
            if edges.right {
                dx = best(dx, o.x - gap - rect.right(), threshold);
            }
            if edges.top {
                dy = best(dy, o.y - rect.y, threshold);
            }
            if edges.bottom {
                dy = best(dy, o.bottom() - rect.bottom(), threshold);
            }
        }
        // stacked: edges next to each other with the gap, lefts and rights aligned
        if near_h {
            if edges.top {
                dy = best(dy, o.bottom() + gap - rect.y, threshold);
            }
            if edges.bottom {
                dy = best(dy, o.y - gap - rect.bottom(), threshold);
            }
            if edges.left {
                dx = best(dx, o.x - rect.x, threshold);
            }
            if edges.right {
                dx = best(dx, o.right() - rect.right(), threshold);
            }
        }
    }
    let (dx, dy) = (dx.unwrap_or(0.0), dy.unwrap_or(0.0));
    if moving {
        return rect.translate(Point::new(dx, dy));
    }
    let mut r = rect;
    if edges.left {
        r.x += dx;
        r.w -= dx;
    } else if edges.right {
        r.w += dx;
    }
    if edges.top {
        r.y += dy;
        r.h -= dy;
    } else if edges.bottom {
        r.h += dy;
    }
    r
}

/// The free space around `rect` inside `bounds`, up to the neighbours (with `gap`):
/// first sideways, then up and down.
pub fn fill(rect: Rect, others: &[Rect], bounds: &Rect, gap: f64) -> Rect {
    let others: Vec<&Rect> = others.iter().filter(|o| !o.overlaps(&rect)).collect();
    let mut left = bounds.x;
    let mut right = bounds.right();
    for o in &others {
        if o.y < rect.bottom() && rect.y < o.bottom() {
            if o.right() <= rect.x + 0.5 {
                left = left.max(o.right() + gap);
            } else if o.x >= rect.right() - 0.5 {
                right = right.min(o.x - gap);
            }
        }
    }
    let (x, w) = (left.min(rect.x), right.max(rect.right()) - left.min(rect.x));
    let mut top = bounds.y;
    let mut bottom = bounds.bottom();
    for o in &others {
        if o.x < x + w && x < o.right() {
            if o.bottom() <= rect.y + 0.5 {
                top = top.max(o.bottom() + gap);
            } else if o.y >= rect.bottom() - 0.5 {
                bottom = bottom.min(o.y - gap);
            }
        }
    }
    let (y, h) = (top.min(rect.y), bottom.max(rect.bottom()) - top.min(rect.y));
    Rect::new(x, y, w, h)
}

/// The screen next to `current` towards `dir`, in the screen layout: among those beyond
/// that edge and overlapping it sideways, the nearest; else the nearest centre that way.
pub fn neighbour<T: Copy>(current: &Rect, others: &[(T, Rect)], dir: Direction) -> Option<T> {
    let c = current.center();
    let beyond = |r: &Rect| match dir {
        Direction::Right => r.x >= current.right() - 1.0,
        Direction::Left => r.right() <= current.x + 1.0,
        Direction::Down => r.y >= current.bottom() - 1.0,
        Direction::Up => r.bottom() <= current.y + 1.0,
    };
    let overlap = |r: &Rect| match dir {
        Direction::Left | Direction::Right => r.y.max(current.y) < r.bottom().min(current.bottom()),
        Direction::Up | Direction::Down => r.x.max(current.x) < r.right().min(current.right()),
    };
    let gap = |r: &Rect| match dir {
        Direction::Right => r.x - current.right(),
        Direction::Left => current.x - r.right(),
        Direction::Down => r.y - current.bottom(),
        Direction::Up => current.y - r.bottom(),
    };
    let adjacent = others
        .iter()
        .filter(|(_, r)| beyond(r) && overlap(r))
        .min_by(|a, b| gap(&a.1).total_cmp(&gap(&b.1)))
        .map(|(id, _)| *id);
    adjacent.or_else(|| {
        others
            .iter()
            .filter(|(_, r)| direction_score(c, r.center(), dir).is_some())
            .min_by(|a, b| {
                let sa = direction_score(c, a.1.center(), dir).unwrap_or(f64::MAX);
                let sb = direction_score(c, b.1.center(), dir).unwrap_or(f64::MAX);
                sa.total_cmp(&sb)
            })
            .map(|(id, _)| *id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_windows_go_beside_the_focused_one() {
        let usable = Rect::new(0.0, 0.0, 2000.0, 1000.0);
        let focused = Rect::new(100.0, 100.0, 600.0, 400.0);
        let p = place_near_focus(Size::new(500.0, 300.0), Some(&focused), &[focused], &usable, 14.0);
        assert_eq!(p, Point::new(714.0, 100.0));
        // right taken: below it
        let right = Rect::new(714.0, 100.0, 600.0, 400.0);
        let others = [focused, right];
        let p = place_near_focus(Size::new(500.0, 300.0), Some(&focused), &others, &usable, 14.0);
        assert_eq!(p, Point::new(100.0, 514.0));
    }

    #[test]
    fn snapping_keeps_the_gap() {
        let other = Rect::new(0.0, 0.0, 500.0, 500.0);
        let moved = snap(Rect::new(520.0, 10.0, 300.0, 300.0), &[other], 14.0, 16.0, Edges::ALL);
        assert_eq!((moved.x, moved.y), (514.0, 0.0));
        let far = snap(Rect::new(600.0, 10.0, 300.0, 300.0), &[other], 14.0, 16.0, Edges::ALL);
        assert_eq!(far.x, 600.0);
    }

    #[test]
    fn fill_stops_at_neighbours() {
        let bounds = Rect::new(0.0, 0.0, 1000.0, 1000.0);
        let left = Rect::new(0.0, 0.0, 300.0, 1000.0);
        let filled = fill(Rect::new(400.0, 400.0, 100.0, 100.0), &[left], &bounds, 10.0);
        assert_eq!(filled, Rect::new(310.0, 0.0, 690.0, 1000.0));
    }

    #[test]
    fn neighbours_follow_the_layout() {
        let dp = Rect::new(0.0, 0.0, 2560.0, 1440.0);
        let hdmi = Rect::new(2560.0, 180.0, 1920.0, 1080.0);
        let edp = Rect::new(4480.0, 180.0, 1536.0, 864.0);
        let all = [(1, dp), (2, hdmi), (3, edp)];
        assert_eq!(neighbour(&dp, &all[1..], Direction::Right), Some(2));
        assert_eq!(neighbour(&hdmi, &[(1, dp), (3, edp)], Direction::Right), Some(3));
        assert_eq!(neighbour(&hdmi, &[(1, dp), (3, edp)], Direction::Left), Some(1));
        assert_eq!(neighbour(&dp, &all[1..], Direction::Left), None);
    }
}
