//! WGS84 [latitude, longitude]. A position is a fractional index in the original OSM way.
pub type Point = [f64; 2];
pub const SCALE: f64 = 10_000_000.0;
pub const EARTH: f64 = 6_371_000.0;

pub fn degrees([lat, lon]: [i32; 2]) -> Point {
    [lat as f64 / SCALE, lon as f64 / SCALE]
}

pub fn distance(a: Point, b: Point) -> f64 {
    let (la, lb) = (a[0].to_radians(), b[0].to_radians());
    let h = ((lb - la) * 0.5).sin().powi(2)
        + la.cos() * lb.cos() * ((b[1] - a[1]).to_radians() * 0.5).sin().powi(2);
    2.0 * EARTH * h.sqrt().min(1.0).asin()
}

fn lerp(a: Point, b: Point, t: f64) -> Point {
    [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]
}
pub fn project(points: &[Point], p: Point) -> (f64, Point, f64) {
    let cos = p[0].to_radians().cos();
    let mut best = (f64::INFINITY, points[0], 0.0);
    for (i, pair) in points.windows(2).enumerate() {
        let (a, b) = (pair[0], pair[1]);
        let (x, y) = ((b[1] - a[1]) * cos, b[0] - a[0]);
        let len = x * x + y * y;
        if len == 0.0 {
            continue;
        }
        let t = (((p[1] - a[1]) * cos * x + (p[0] - a[0]) * y) / len).clamp(0., 1.);
        let q = lerp(a, b, t);
        let d = distance(p, q);
        if d < best.0 {
            best = (d, q, i as f64 + t)
        }
    }
    if !best.0.is_finite() {
        best.0 = distance(p, points[0]);
    }
    best
}
pub fn at(points: &[Point], pos: f64) -> Point {
    let i = pos as usize;
    if pos.fract() == 0.0 {
        points[i]
    } else {
        lerp(points[i], points[i + 1], pos.fract())
    }
}
pub fn slice(points: &[Point], start: f64, end: f64) -> Vec<Point> {
    let (a, b) = (start.min(end), start.max(end));
    let mut result = vec![at(points, a)];
    result.extend((a.floor() as usize + 1..b.ceil() as usize).map(|i| points[i]));
    result.push(at(points, b));
    if start > end {
        result.reverse()
    }
    result
}
pub fn length(line: &[Point]) -> f64 {
    line.windows(2).map(|s| distance(s[0], s[1])).sum()
}
