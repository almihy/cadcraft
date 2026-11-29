use super::common::Handle;
use super::{Color, Deserialize, PolyVertex, Serialize, Vec2, one};

/// A hatch boundary loop: closed polyline with bulges.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HatchLoop {
    pub vertices: Vec<PolyVertex>,
    #[serde(default)]
    pub outer: bool,
    /// The objects the loop was made from (DXF group 97 count, 330 handles): an associative
    /// hatch re-fills the loop from them when they change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Handle>,
    /// The boundary path's flags as a file has them (DXF group 92: 4 derived, 8 textbox, 16
    /// outermost, ...), written back as read, without the two the writer works out itself (1
    /// external, which is `outer`, and 2 polyline, how the loop is written); 0 for a loop made
    /// here. A textbox loop is the box island detection put round a text: it bounds nothing
    /// filled ([`HatchLoop::is_textbox`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub flags: u32,
}

fn is_zero(x: &u32) -> bool {
    *x == 0
}

impl Hatch {
    /// The loops that bound what the hatch fills ([`filling_loops`] under its style).
    pub fn filling(&self) -> Vec<&HatchLoop> {
        filling_loops(&self.loops, self.style).into_iter().filter_map(|i| self.loops.get(i)).collect()
    }
}

/// Boundary path flag (DXF 92) of a loop island detection put round a text or block.
pub const LOOP_TEXTBOX: u32 = 8;

impl HatchLoop {
    /// Whether the loop is a box round a text (flag 8): it is kept with the hatch, and bounds
    /// nothing that is filled.
    pub fn is_textbox(&self) -> bool {
        self.flags & LOOP_TEXTBOX != 0
    }
}

/// The loops of `loops` that bound what a hatch of island style `style` (DXF 75) fills:
/// textbox loops left out, then by nesting depth (how many of the other loops enclose a loop): 0
/// normal keeps them all (odd parity), 1 outer the outermost and their first islands, 2 ignore
/// only the outermost. Indices into `loops`, in order. Past a budget of work the nesting is not
/// worked out and every loop but the textboxes is kept.
pub fn filling_loops(loops: &[HatchLoop], style: u8) -> Vec<usize> {
    let kept: Vec<usize> = (0..loops.len()).filter(|&i| loops.get(i).is_some_and(|l| !l.is_textbox())).collect();
    let max_depth = match style {
        1 => 1,
        2 => 0,
        _ => return kept,
    };
    let rings: Vec<Vec<Vec2>> = kept
        .iter()
        .filter_map(|&i| loops.get(i))
        .map(|l| cadcraft_geom::Polyline { vertices: l.vertices.clone(), closed: true }.tessellate(1e-3))
        .collect();
    let work: usize = rings.iter().map(Vec::len).sum::<usize>().saturating_mul(rings.len());
    if work > 50_000_000 {
        return kept;
    }
    let probe = |r: &[Vec2]| {
        let n = r.len();
        (0..n).find_map(|k| {
            let (a, b) = (*r.get(k)?, *r.get((k + 1) % n)?);
            (a.dist(b) > 1e-12).then(|| (a + b) * 0.5)
        })
    };
    kept.iter()
        .enumerate()
        .filter(|(j, _)| {
            let Some(p) = rings.get(*j).and_then(|r| probe(r)) else { return true };
            let depth = rings.iter().enumerate().filter(|(k, o)| k != j && cadcraft_geom::point_in_polygon(o, p)).count();
            depth <= max_depth
        })
        .map(|(_, &i)| i)
        .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hatch {
    pub pattern: String,
    pub solid: bool,
    pub loops: Vec<HatchLoop>,
    #[serde(default = "one")]
    pub scale: f64,
    #[serde(default)]
    pub angle: f64,
    #[serde(default)]
    pub associative: bool,
    /// 0 normal (odd parity), 1 outer, 2 ignore.
    #[serde(default)]
    pub style: u8,
    #[serde(default)]
    pub elevation: f64,
    /// Gradient fill: name + second colour.
    #[serde(default)]
    pub gradient: Option<Gradient>,
    #[serde(default)]
    pub origin: Vec2,
    #[serde(default)]
    pub background: Option<Color>,
    /// The pattern's line families as a file defined them, for a pattern that isn't in the
    /// standard library (unit scale and angle, like the library's; empty otherwise).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pattern_lines: Vec<crate::library::PatternLine>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gradient {
    pub name: String,
    pub color1: Color,
    pub color2: Color,
    #[serde(default)]
    pub angle: f64,
    #[serde(default)]
    pub centered: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(c: f64, half: f64, flags: u32) -> HatchLoop {
        let v = |x: f64, y: f64| PolyVertex::new(Vec2::new(c + x * half, c + y * half));
        HatchLoop { vertices: vec![v(-1.0, -1.0), v(1.0, -1.0), v(1.0, 1.0), v(-1.0, 1.0)], outer: flags & 1 != 0, sources: Vec::new(), flags }
    }

    #[test]
    fn textboxes_bound_nothing_filled_and_the_style_picks_the_islands() {
        // Three nested squares (each in the one before), and a box round a text inside the first.
        let loops = vec![square(0.0, 30.0, 7), square(0.0, 20.0, 0), square(0.0, 10.0, 0), square(25.0, 2.0, 9)];
        assert!(loops[3].is_textbox() && !loops[0].is_textbox());
        assert_eq!(filling_loops(&loops, 0), [0, 1, 2], "normal: every loop but the textbox");
        assert_eq!(filling_loops(&loops, 1), [0, 1], "outer: the outermost and its first islands");
        assert_eq!(filling_loops(&loops, 2), [0], "ignore: the outermost only");
    }
}
