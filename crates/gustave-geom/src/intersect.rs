use crate::{Arc2, Circle2, Curve2, Line2};
use gustave_math::Point2;

const EPS: f64 = 1e-9;

/// Intersection of two segments (`None` if parallel or disjoint).
pub fn intersect_lines(a: &Line2, b: &Line2) -> Option<Point2> {
    let (r, s) = (a.end - a.start, b.end - b.start);
    let denom = r.cross(s);
    if denom.abs() < EPS * r.length() * s.length() {
        return None;
    }
    let qp = b.start - a.start;
    let t = qp.cross(s) / denom;
    let u = qp.cross(r) / denom;
    ((-EPS..=1.0 + EPS).contains(&t) && (-EPS..=1.0 + EPS).contains(&u)).then(|| a.start + r * t)
}

/// Intersections of a segment with a full circle.
pub fn intersect_line_circle(l: &Line2, c: &Circle2) -> Vec<Point2> {
    let d = l.end - l.start;
    let f = l.start - c.center;
    let a = d.dot(d);
    if a < EPS {
        return Vec::new();
    }
    let b = 2.0 * f.dot(d);
    let cc = f.dot(f) - c.radius * c.radius;
    let disc = b * b - 4.0 * a * cc;
    if disc < -EPS * a {
        return Vec::new();
    }
    let sq = disc.max(0.0).sqrt();
    let mut ts = vec![(-b - sq) / (2.0 * a), (-b + sq) / (2.0 * a)];
    if sq < EPS {
        ts.truncate(1);
    }
    ts.into_iter()
        .filter(|t| (-EPS..=1.0 + EPS).contains(t))
        .map(|t| l.start + d * t)
        .collect()
}

/// Intersections of two full circles.
pub fn intersect_circles(a: &Circle2, b: &Circle2) -> Vec<Point2> {
    let d = b.center - a.center;
    let dist = d.length();
    if dist < EPS || dist > a.radius + b.radius + EPS || dist < (a.radius - b.radius).abs() - EPS {
        return Vec::new();
    }
    let x = (dist * dist + a.radius * a.radius - b.radius * b.radius) / (2.0 * dist);
    let h2 = a.radius * a.radius - x * x;
    let u = d / dist;
    let base = a.center + u * x;
    if h2 <= EPS * a.radius {
        return vec![base];
    }
    let h = h2.sqrt();
    vec![base + u.perp() * h, base - u.perp() * h]
}

fn on_arc(a: &Arc2, p: Point2) -> bool {
    a.contains_angle((p - a.center).angle(), 1e-9)
}

fn circle_of(a: &Arc2) -> Circle2 {
    Circle2 {
        center: a.center,
        radius: a.radius,
    }
}

/// Intersection points between any two curves (NURBS and polylines are handled by
/// segment decomposition / tessellation at `1e-6`).
pub fn intersect(a: &Curve2, b: &Curve2) -> Vec<Point2> {
    use Curve2::*;
    // The direction of an arc does not change its geometry.
    if let ArcCw(x) = a {
        return intersect(&Arc(*x), b);
    }
    if let ArcCw(y) = b {
        return intersect(a, &Arc(*y));
    }
    let mut pts = match (a, b) {
        (Line(x), Line(y)) => intersect_lines(x, y).into_iter().collect(),
        (Line(l), Circle(c)) | (Circle(c), Line(l)) => intersect_line_circle(l, c),
        (Line(l), Arc(r)) | (Arc(r), Line(l)) => intersect_line_circle(l, &circle_of(r))
            .into_iter()
            .filter(|p| on_arc(r, *p))
            .collect(),
        (Circle(x), Circle(y)) => intersect_circles(x, y),
        (Circle(c), Arc(r)) | (Arc(r), Circle(c)) => intersect_circles(c, &circle_of(r))
            .into_iter()
            .filter(|p| on_arc(r, *p))
            .collect(),
        (Arc(x), Arc(y)) => intersect_circles(&circle_of(x), &circle_of(y))
            .into_iter()
            .filter(|p| on_arc(x, *p) && on_arc(y, *p))
            .collect(),
        // Handled above.
        (ArcCw(_), _) | (_, ArcCw(_)) => Vec::new(),
        (Polyline(p), other) | (other, Polyline(p)) => p
            .segments()
            .iter()
            .flat_map(|s| intersect(s, other))
            .collect(),
        (Nurbs(_), other) | (other, Nurbs(_)) => {
            let nurbs = if matches!(a, Nurbs(_)) { a } else { b };
            let pts = nurbs.tessellate(1e-6);
            pts.windows(2)
                .flat_map(|w| {
                    intersect(
                        &Line(Line2 {
                            start: w[0],
                            end: w[1],
                        }),
                        other,
                    )
                })
                .collect()
        }
    };
    dedup(&mut pts);
    pts
}

fn dedup(pts: &mut Vec<Point2>) {
    let mut out: Vec<Point2> = Vec::with_capacity(pts.len());
    for p in pts.drain(..) {
        if !out.iter().any(|q| q.distance(p) < 1e-7) {
            out.push(p);
        }
    }
    *pts = out;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Nurbs2, Polyline2};
    use approx::assert_relative_eq;
    use std::f64::consts::PI;

    fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> Line2 {
        Line2 {
            start: Point2::new(x0, y0),
            end: Point2::new(x1, y1),
        }
    }

    #[test]
    fn segment_intersections() {
        let p =
            intersect_lines(&line(0.0, 0.0, 2.0, 2.0), &line(0.0, 2.0, 2.0, 0.0)).expect("cross");
        assert_relative_eq!(p.x, 1.0);
        assert!(intersect_lines(&line(0.0, 0.0, 1.0, 0.0), &line(0.0, 1.0, 1.0, 1.0)).is_none());
        assert!(intersect_lines(&line(0.0, 0.0, 1.0, 0.0), &line(2.0, -1.0, 2.0, 1.0)).is_none());
    }

    #[test]
    fn circle_intersections() {
        let c = Circle2 {
            center: Point2::ORIGIN,
            radius: 1.0,
        };
        assert_eq!(
            intersect_line_circle(&line(-2.0, 0.0, 2.0, 0.0), &c).len(),
            2
        );
        assert_eq!(
            intersect_line_circle(&line(-2.0, 1.0, 2.0, 1.0), &c).len(),
            1
        );
        assert_eq!(
            intersect_line_circle(&line(-2.0, 2.0, 2.0, 2.0), &c).len(),
            0
        );
        let d = Circle2 {
            center: Point2::new(1.0, 0.0),
            radius: 1.0,
        };
        let pts = intersect_circles(&c, &d);
        assert_eq!(pts.len(), 2);
        assert_relative_eq!(pts[0].x, 0.5, epsilon = 1e-12);
    }

    #[test]
    fn arcs_filter_points() {
        let upper = Curve2::Arc(Arc2 {
            center: Point2::ORIGIN,
            radius: 1.0,
            start_angle: 0.0,
            end_angle: PI,
        });
        let horiz = Curve2::Line(line(-2.0, 0.5, 2.0, 0.5));
        assert_eq!(intersect(&upper, &horiz).len(), 2);
        let low = Curve2::Line(line(-2.0, -0.5, 2.0, -0.5));
        assert!(intersect(&upper, &low).is_empty());
    }

    #[test]
    fn polyline_and_nurbs() {
        let square = Curve2::Polyline(Polyline2::from_points(
            vec![
                Point2::new(0.0, 0.0),
                Point2::new(2.0, 0.0),
                Point2::new(2.0, 2.0),
                Point2::new(0.0, 2.0),
            ],
            true,
        ));
        let diag = Curve2::Line(line(-1.0, 1.0, 3.0, 1.0));
        assert_eq!(intersect(&square, &diag).len(), 2);
        let n = Curve2::Nurbs(
            Nurbs2::clamped_uniform(
                2,
                vec![
                    Point2::new(0.0, -1.0),
                    Point2::new(1.0, 3.0),
                    Point2::new(2.0, -1.0),
                ],
            )
            .expect("valid"),
        );
        let pts = intersect(&n, &Curve2::Line(line(-1.0, 0.0, 3.0, 0.0)));
        assert_eq!(pts.len(), 2);
    }
}
