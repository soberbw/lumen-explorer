/// Squarified treemap layout for disk usage visualization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TreemapRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl TreemapRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn area(&self) -> f32 {
        self.w * self.h
    }
}

fn worst_aspect(row: &[f64], sum: f64, side: f64) -> f64 {
    if sum <= 0.0 || side <= 0.0 {
        return f64::MAX;
    }
    let mut min_a = f64::MAX;
    let mut max_a = 0.0f64;
    for &a in row {
        min_a = min_a.min(a);
        max_a = max_a.max(a);
    }
    let s2 = side * side;
    ((s2 * max_a) / (sum * sum)).max((sum * sum) / (s2 * min_a))
}

/// Computes non-overlapping proportional rectangles for weights sorted descending.
pub fn squarify(weights: &[u64], bounds: TreemapRect) -> Vec<TreemapRect> {
    let mut out = vec![TreemapRect::new(bounds.x, bounds.y, 0.0, 0.0); weights.len()];
    let total: f64 = weights.iter().map(|&w| w as f64).sum();
    if total <= 0.0 || bounds.w <= 0.0 || bounds.h <= 0.0 {
        return out;
    }
    let scale = bounds.area() as f64 / total;
    let (mut x, mut y, mut w, mut h) = (
        bounds.x as f64,
        bounds.y as f64,
        bounds.w as f64,
        bounds.h as f64,
    );
    let areas: Vec<f64> = weights.iter().map(|&v| v as f64 * scale).collect();
    let n = areas.iter().position(|&a| a <= 0.0).unwrap_or(areas.len());

    let mut i = 0;
    while i < n {
        let side = w.min(h);
        let mut j = i + 1;
        let mut sum = areas[i];
        while j < n {
            let next = sum + areas[j];
            if worst_aspect(&areas[i..=j], next, side) <= worst_aspect(&areas[i..j], sum, side) {
                sum = next;
                j += 1;
            } else {
                break;
            }
        }
        let last = j == n;
        if w >= h {
            let cw = if last { w } else { (sum / h).min(w) };
            let mut cy = y;
            for k in i..j {
                let ch = if k == j - 1 { y + h - cy } else { areas[k] / cw };
                out[k] = TreemapRect::new(x as f32, cy as f32, cw as f32, ch as f32);
                cy += ch;
            }
            x += cw;
            w -= cw;
        } else {
            let rh = if last { h } else { (sum / w).min(h) };
            let mut cx = x;
            for k in i..j {
                let cw = if k == j - 1 { x + w - cx } else { areas[k] / rh };
                out[k] = TreemapRect::new(cx as f32, y as f32, cw as f32, rh as f32);
                cx += cw;
            }
            y += rh;
            h -= rh;
        }
        i = j;
    }

    out
}
