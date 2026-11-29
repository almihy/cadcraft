//! The outline of a region's ACIS geometry: the loops of its planar faces as lines and arcs (and
//! elliptical arcs and splines as chords), read from its SAT text or SAB bytes with acadrust's
//! ACIS reader. A REGION is a body of planar faces: each face's loops are rings of coedges, each
//! running along an edge (forward or reversed), each edge along a straight line, an ellipse (a
//! circle when its ratio is 1) or a spline between two vertices. The body's transform places it.

use acadrust::entities::acis::{
    SabReader, SatCoedge, SatDocument, SatEdge, SatEllipseCurve, SatFace, SatIntCurve, SatLoop, SatPoint, SatPointer, SatVertex, Sense,
};
use cadcraft_doc::{HatchLoop, MAX_REGION_LOOPS, Region};
use cadcraft_geom::{PolyVertex, Vec2};

/// Most records of one body read (hostile files).
const MAX_RECORDS: usize = 4_000_000;
/// Most vertices of one region's loops.
const MAX_VERTICES: usize = 1_000_000;
/// Chords per quarter turn of an ellipse that is not a circle, and per spline edge.
const ELLIPSE_CHORDS: usize = 16;
const SPLINE_CHORDS: usize = 32;
/// How far (relative to the body's size) a curve's end may be from its vertex.
const MATCH_TOL: f64 = 1e-6;

type P3 = [f64; 3];

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn dist(a: P3, b: P3) -> f64 {
    len(sub(a, b))
}

/// A region's loops from its SAB bytes (the binary ACIS of a 2013 or later file).
pub fn region_from_sab(bytes: &[u8]) -> Option<Region> {
    let doc = SabReader::read(bytes).ok()?;
    region_from_doc(&doc)
}

/// A region's loops from its SAT text (decoded: not the DXF cipher).
pub fn region_from_sat(text: &str) -> Option<Region> {
    let doc = SatDocument::parse(text).ok()?;
    region_from_doc(&doc)
}

/// The loops of an ACIS body's planar faces, placed by its transform, as a region; `None` when the
/// body holds no face, a face is not flat in the drawing's XY plane, or an edge can't be followed.
pub fn region_from_doc(doc: &SatDocument) -> Option<Region> {
    if doc.records.len() > MAX_RECORDS {
        return None;
    }
    let body = Body::of(doc);
    let mut loops = Vec::new();
    let mut total = 0usize;
    for face in doc.faces() {
        if !body.flat(doc, &face) {
            return None;
        }
        let mut lp = face.first_loop();
        let mut steps = 0usize;
        while !lp.is_null() {
            steps += 1;
            if steps > doc.records.len() || loops.len() >= MAX_REGION_LOOPS {
                return None;
            }
            let l = SatLoop::from_record(doc.resolve(lp)?)?;
            let vertices = body.ring(doc, &l, &mut total)?;
            if vertices.len() >= 2 {
                loops.push(HatchLoop { flags: 0, vertices, outer: true, sources: Vec::new() });
            }
            lp = l.next_loop();
        }
    }
    if loops.is_empty() {
        return None;
    }
    let mut r = Region { loops, ..Default::default() };
    // Which loops are islands: ACIS keeps no order of a face's loops.
    let _ = r.renest();
    Some(r)
}

/// The body's placement and size.
struct Body {
    m: [[f64; 3]; 3],
    t: P3,
    s: f64,
    tol: f64,
}

impl Body {
    fn of(doc: &SatDocument) -> Body {
        let (m, t, s) = doc.placement();
        let ok = m.iter().flatten().all(|v| v.is_finite()) && t.iter().all(|v| v.is_finite()) && s.is_finite() && s != 0.0;
        let (m, t, s) = if ok { (m, t, s) } else { ([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [0.0; 3], 1.0) };
        // The size of the body, from its points, for tolerances.
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for r in doc.records.iter().filter(|r| r.entity_type == "point") {
            if let Some(p) = SatPoint::from_record(r).map(|p| p.position()) {
                for (k, v) in [p.0, p.1, p.2].into_iter().enumerate() {
                    if v.is_finite() {
                        lo[k] = lo[k].min(v);
                        hi[k] = hi[k].max(v);
                    }
                }
            }
        }
        let size = (0..3).map(|k| (hi[k] - lo[k]).max(0.0)).fold(0.0, f64::max);
        let tol = if size.is_finite() && size > 0.0 { size * MATCH_TOL } else { MATCH_TOL };
        Body { m, t, s, tol }
    }

    /// A point of the body where the drawing has it: `s·(p·M) + T`.
    fn place(&self, p: P3) -> P3 {
        let m = &self.m;
        let row = |k: usize| p[0] * m[0][k] + p[1] * m[1][k] + p[2] * m[2][k];
        [self.s * row(0) + self.t[0], self.s * row(1) + self.t[1], self.s * row(2) + self.t[2]]
    }

    /// A direction of the body as the drawing has it.
    fn turn(&self, v: P3) -> P3 {
        let m = &self.m;
        [0, 1, 2].map(|k| v[0] * m[0][k] + v[1] * m[1][k] + v[2] * m[2][k])
    }

    /// Whether the face lies flat in the drawing's XY plane (a plane whose normal is Z).
    fn flat(&self, doc: &SatDocument, face: &SatFace) -> bool {
        let Some(s) = doc.resolve(face.surface()) else { return false };
        if s.entity_type != "plane-surface" {
            return false;
        }
        let n = [s.token_float(4), s.token_float(5), s.token_float(6)];
        let [Some(x), Some(y), Some(z)] = n else { return false };
        let n = self.turn([x, y, z]);
        let l = len(n);
        l.is_finite() && l > 0.0 && (n[2].abs() / l) > 1.0 - 1e-9
    }

    /// One loop's ring of coedges as polyline vertices (with bulges), in the drawing.
    fn ring(&self, doc: &SatDocument, l: &SatLoop, total: &mut usize) -> Option<Vec<PolyVertex>> {
        let first = l.first_coedge();
        let mut out: Vec<PolyVertex> = Vec::new();
        let mut c = first;
        let mut steps = 0usize;
        loop {
            steps += 1;
            if steps > doc.records.len() {
                return None;
            }
            let ce = SatCoedge::from_record(doc.resolve(c)?)?;
            let edge = SatEdge::from_record(doc.resolve(ce.edge())?)?;
            let mut pts = self.edge_points(doc, &edge)?;
            if ce.sense() == Sense::Reversed {
                pts = flip(pts);
            }
            // Each piece from its start to the next's: the piece's last point is the next one's first.
            let n = pts.len().saturating_sub(1);
            for (p, bulge) in pts.into_iter().take(n) {
                *total += 1;
                if *total > MAX_VERTICES {
                    return None;
                }
                out.push(PolyVertex { bulge, ..PolyVertex::new(p) });
            }
            c = ce.next();
            if c.is_null() || c == first {
                break;
            }
        }
        Some(out)
    }

    /// The edge's points in its own direction, each with the bulge of the piece it starts (the
    /// last point's is unused).
    fn edge_points(&self, doc: &SatDocument, e: &SatEdge) -> Option<Vec<(Vec2, f64)>> {
        let sv = self.vertex(doc, e.start_vertex())?;
        let ev = self.vertex(doc, e.end_vertex())?;
        let curve = doc.resolve(e.curve());
        let local: Vec<P3> = match curve {
            Some(r) if r.entity_type == "ellipse-curve" => {
                let el = SatEllipseCurve::from_record(r)?;
                return self.ellipse(&el, sv, ev, e.sense() == Sense::Reversed);
            }
            Some(r) if SatIntCurve::from_record(r).is_some() => {
                let ic = SatIntCurve::from_record(r)?;
                spline_points(doc, &ic, e, sv, ev, self.tol).unwrap_or_else(|| vec![sv, ev])
            }
            _ => vec![sv, ev],
        };
        Some(local.into_iter().map(|p| (self.xy(p), 0.0)).collect())
    }

    fn xy(&self, p: P3) -> Vec2 {
        let w = self.place(p);
        Vec2::new(w[0], w[1])
    }

    fn vertex(&self, doc: &SatDocument, v: SatPointer) -> Option<P3> {
        let v = SatVertex::from_record(doc.resolve(v)?)?;
        let p = SatPoint::from_record(doc.resolve(v.point())?)?.position();
        let p = [p.0, p.1, p.2];
        p.iter().all(|x| x.is_finite()).then_some(p)
    }

    /// An elliptical edge from `sv` to `ev`: arcs (with bulges) of at most a quarter turn for a
    /// circle, chords otherwise. The curve's parameter runs counter-clockwise about its normal;
    /// a reversed edge runs against it.
    fn ellipse(&self, el: &SatEllipseCurve, sv: P3, ev: P3, reversed: bool) -> Option<Vec<(Vec2, f64)>> {
        let c = el.center();
        let c = [c.0, c.1, c.2];
        let n = el.normal();
        let n = [n.0, n.1, n.2];
        let maj = el.major_axis();
        let maj = [maj.0, maj.1, maj.2];
        let ratio = el.ratio();
        let a = len(maj);
        let nl = len(n);
        if !(a.is_finite() && a > 0.0 && nl.is_finite() && nl > 0.0 && ratio.is_finite() && ratio > 0.0) {
            return None;
        }
        let u = [maj[0] / a, maj[1] / a, maj[2] / a];
        let n = [n[0] / nl, n[1] / nl, n[2] / nl];
        let v = cross(n, u);
        let b = a * ratio;
        let at = |t: f64| -> P3 {
            let (s, co) = t.sin_cos();
            [c[0] + u[0] * a * co + v[0] * b * s, c[1] + u[1] * a * co + v[1] * b * s, c[2] + u[2] * a * co + v[2] * b * s]
        };
        let param = |p: P3| {
            let q = sub(p, c);
            (dot(q, v) / b).atan2(dot(q, u) / a)
        };
        let t0 = param(sv);
        let t1 = param(ev);
        let tau = std::f64::consts::TAU;
        // The sweep in the curve's direction from t0 to t1 (a whole turn for a closed edge).
        let closed = dist(sv, ev) <= self.tol;
        let mut sweep = if closed { tau } else { (t1 - t0).rem_euclid(tau) };
        if reversed && !closed {
            sweep = -(t0 - t1).rem_euclid(tau);
        } else if reversed {
            sweep = -tau;
        }
        if !sweep.is_finite() || sweep == 0.0 {
            return Some(vec![(self.xy(sv), 0.0), (self.xy(ev), 0.0)]);
        }
        let circle = (ratio - 1.0).abs() <= 1e-9;
        let quarter = std::f64::consts::FRAC_PI_2;
        let pieces = ((sweep.abs() / quarter).ceil() as usize).max(1);
        let pieces = if circle { pieces } else { pieces * ELLIPSE_CHORDS };
        let mut out = Vec::with_capacity(pieces + 1);
        for k in 0..=pieces {
            let ta = t0 + sweep * k as f64 / pieces as f64;
            let p = if k == 0 {
                sv
            } else if k == pieces {
                ev
            } else {
                at(ta)
            };
            let bulge = if circle && k < pieces {
                let tb = t0 + sweep * (k + 1) as f64 / pieces as f64;
                let q = if k + 1 == pieces { ev } else { at(tb) };
                bulge_of(self.xy(p), self.xy(at((ta + tb) / 2.0)), self.xy(q))
            } else {
                0.0
            };
            out.push((self.xy(p), bulge));
        }
        Some(out)
    }
}

/// Points with the bulges of the pieces they start, run the other way.
fn flip(pts: Vec<(Vec2, f64)>) -> Vec<(Vec2, f64)> {
    let n = pts.len();
    let bulges: Vec<f64> = pts.iter().map(|p| p.1).collect();
    pts.into_iter().rev().enumerate().map(|(i, (p, _))| (p, if i + 1 < n { -bulges.get(n - 2 - i).copied().unwrap_or(0.0) } else { 0.0 })).collect()
}

/// The bulge of the arc from `s` through `m` to `e`: the tangent of a quarter of its included
/// angle, positive counter-clockwise.
fn bulge_of(s: Vec2, m: Vec2, e: Vec2) -> f64 {
    let c = e - s;
    let chord = c.len();
    if chord.is_nan() || chord <= 0.0 {
        return 0.0;
    }
    // The sagitta: how far the arc's middle is to the right of the chord (counter-clockwise arcs
    // bulge to the right of their chord).
    let right = -c.cross(m - s) / chord;
    let b = right / (chord / 2.0);
    if b.is_finite() { b } else { 0.0 }
}

/// A spline edge's points from `sv` to `ev` (curve coordinates): its own span of the curve,
/// sampled; `None` when the spline can't be read or doesn't run between the vertices.
fn spline_points(doc: &SatDocument, ic: &SatIntCurve, e: &SatEdge, sv: P3, ev: P3, tol: f64) -> Option<Vec<P3>> {
    let (degree, knots, ctrl) = ic.bspline_in(doc)?;
    if knots.len() < degree + 2 || ctrl.len() <= degree || ctrl.len() + degree + 1 != knots.len() {
        return None;
    }
    let lo = *knots.get(degree)?;
    let hi = *knots.get(knots.len() - degree - 1)?;
    let (ts, te) = (e.start_param(), e.end_param());
    // The edge's own span when it has one, else the whole curve; a reversed edge's parameters are
    // the curve's negated.
    let spans: Vec<(f64, f64)> = if (te - ts).abs() > 0.0 { vec![(ts, te), (-ts, -te)] } else { vec![(lo, hi), (hi, lo)] };
    let tol = tol.max(1e-9) * 1e3;
    for (a, b) in spans {
        if a.min(b) < lo - 1e-9 || a.max(b) > hi + 1e-9 {
            continue;
        }
        let pts: Vec<P3> =
            (0..=SPLINE_CHORDS).filter_map(|k| de_boor(degree, &knots, &ctrl, a + (b - a) * k as f64 / SPLINE_CHORDS as f64)).collect();
        let (Some(f), Some(l)) = (pts.first(), pts.last()) else { continue };
        if pts.len() == SPLINE_CHORDS + 1 && dist(*f, sv) <= tol && dist(*l, ev) <= tol {
            let mut pts = pts;
            if let Some(x) = pts.first_mut() {
                *x = sv;
            }
            if let Some(x) = pts.last_mut() {
                *x = ev;
            }
            return Some(pts);
        }
    }
    None
}

/// A point of a (rational) B-spline at `t`, by de Boor's algorithm over homogeneous points.
fn de_boor(degree: usize, knots: &[f64], ctrl: &[[f64; 4]], t: f64) -> Option<P3> {
    let n = ctrl.len();
    let t = t.clamp(*knots.get(degree)?, *knots.get(n)?);
    // The knot span: the last k with knots[k] <= t < knots[k+1], within degree..n-1.
    let mut k = degree;
    while k + 1 < n && *knots.get(k + 1)? <= t {
        k += 1;
    }
    let mut d: Vec<[f64; 4]> = (0..=degree).map(|j| ctrl.get(j + k - degree).copied()).collect::<Option<_>>()?;
    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let i = j + k - degree;
            let (ki, kd) = (*knots.get(i)?, *knots.get(i + degree + 1 - r)?);
            let den = kd - ki;
            let alpha = if den.abs() > 1e-300 { (t - ki) / den } else { 0.0 };
            let (p, q) = (*d.get(j - 1)?, *d.get(j)?);
            *d.get_mut(j)? = [0, 1, 2, 3].map(|x| (1.0 - alpha) * p[x] + alpha * q[x]);
        }
    }
    let p = *d.get(degree)?;
    let w = if p[3].abs() > 1e-12 { p[3] } else { 1.0 };
    let out = [p[0] / w, p[1] / w, p[2] / w];
    out.iter().all(|x| x.is_finite()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 10 × 10 square under a half circle of radius 5 (its arc on a reversed edge and coedge, its
    /// bottom on a reversed coedge), with a round hole of radius 2: the test file's own.
    pub(crate) const SAT: &str = include_str!("../tests/region.sat");

    fn expected_area() -> f64 {
        100.0 + std::f64::consts::PI * 25.0 / 2.0 - std::f64::consts::PI * 4.0
    }

    fn check(r: &Region) {
        assert_eq!(r.loops.len(), 2);
        assert_eq!(r.loops.iter().filter(|l| l.outer).count(), 1, "one outer loop, one hole");
        let p = r.props();
        assert!((p.area - expected_area()).abs() < 1e-6, "area {}", p.area);
        assert!(p.bounds.min.dist(Vec2::new(0.0, 0.0)) < 1e-9 && p.bounds.max.dist(Vec2::new(10.0, 15.0)) < 1e-9, "{:?}", p.bounds);
        // The arc and the circle are arcs (bulges), not chords.
        assert!(r.loops.iter().flat_map(|l| &l.vertices).filter(|v| v.bulge != 0.0).count() >= 6);
    }

    #[test]
    fn sat_region_is_its_loops_hole_and_arcs() {
        check(&region_from_sat(SAT).expect("decoded"));
    }

    #[test]
    fn sab_region_is_its_loops_too() {
        let doc = SatDocument::parse(SAT).expect("parsed");
        let sab = acadrust::entities::acis::SabWriter::write(&doc);
        check(&region_from_sab(&sab).expect("decoded"));
    }

    #[test]
    fn a_placed_body_is_where_its_transform_puts_it() {
        let mut doc = SatDocument::parse(SAT).expect("parsed");
        doc.set_placement([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], [100.0, 200.0, 0.0], 1.0);
        let r = region_from_doc(&doc).expect("decoded");
        let b = r.bounds();
        assert!(b.min.dist(Vec2::new(100.0, 200.0)) < 1e-9 && b.max.dist(Vec2::new(110.0, 215.0)) < 1e-9, "{b:?}");
    }

    /// A damaged body (cut short anywhere, or a byte changed) is no region, and never a crash: on WebAssembly a panic
    /// would end the whole read of the drawing.
    #[test]
    fn a_damaged_body_does_not_panic() {
        let doc = SatDocument::parse(SAT).expect("parsed");
        let sab = acadrust::entities::acis::SabWriter::write(&doc);
        let mut panicked = Vec::new();
        let mut try_one = |what: String, bytes: Vec<u8>| {
            if std::panic::catch_unwind(|| region_from_sab(&bytes)).is_err() {
                panicked.push(what);
            }
        };
        for n in 0..sab.len() {
            try_one(format!("cut at {n}"), sab[..n].to_vec());
        }
        for i in (0..sab.len()).step_by(3) {
            for x in [0x00, 0xFF, 0x7F, 0x13] {
                let mut b = sab.clone();
                b[i] = x;
                try_one(format!("byte {i} = {x:#x}"), b);
            }
        }
        for n in (0..SAT.len()).step_by(7) {
            if SAT.is_char_boundary(n) && std::panic::catch_unwind(|| region_from_sat(&SAT[..n])).is_err() {
                panicked.push(format!("SAT cut at {n}"));
            }
        }
        assert!(panicked.is_empty(), "{} panics, first {:?}", panicked.len(), panicked.first());
    }

    #[test]
    fn a_face_off_the_plane_is_not_read() {
        let tilted = SAT.replace("0 0 0 0 0 1 1 0 0 forward_v", "0 0 0 0 1 0 1 0 0 forward_v");
        assert!(region_from_sat(&tilted).is_none());
        assert!(region_from_sat("not acis").is_none());
        assert!(region_from_sab(&[0, 1, 2, 3]).is_none());
    }
}
