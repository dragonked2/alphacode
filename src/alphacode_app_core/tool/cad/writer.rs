//! Deterministic ASCII DXF writer (R12 / AC1009 dialect).
//!
//! R12 is the simplest DXF dialect every CAD reader still accepts: no handle
//! bookkeeping, no subclass markers. The writer emits a HEADER with units, a
//! LAYER table, anonymous blocks holding dimension geometry, and ENTITIES for
//! lines, circles, arcs, polylines, text and linear dimensions. Output is a
//! pure function of the input spec — same spec, same bytes.
//!
//! Nothing in the spec is executed: layer names and text are data, written
//! literally (newlines in text are rejected, since a newline would break the
//! group-code framing and could smuggle structure into the file).

use anyhow::{Result, bail};
use serde::Deserialize;

use super::common::fmt_num;

pub const MAX_ENTITIES: usize = 10_000;
pub const MAX_POINTS_PER_POLYLINE: usize = 10_000;

#[derive(Debug, Deserialize)]
pub struct LayerSpec {
    pub name: String,
    /// AutoCAD Color Index, 1-255. Defaults to 7 (white/black).
    #[serde(default = "default_color")]
    pub color: i64,
}

fn default_color() -> i64 {
    7
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EntitySpec {
    Line {
        layer: String,
        from: [f64; 2],
        to: [f64; 2],
    },
    Circle {
        layer: String,
        center: [f64; 2],
        radius: f64,
    },
    Arc {
        layer: String,
        center: [f64; 2],
        radius: f64,
        start_angle: f64,
        end_angle: f64,
    },
    Polyline {
        layer: String,
        points: Vec<[f64; 2]>,
        #[serde(default)]
        closed: bool,
    },
    Rect {
        layer: String,
        corner: [f64; 2],
        width: f64,
        height: f64,
    },
    Text {
        layer: String,
        at: [f64; 2],
        height: f64,
        value: String,
        #[serde(default)]
        rotation: f64,
    },
    /// Linear dimension parallel to the from->to segment, placed at the
    /// signed perpendicular `offset` (positive = left of the direction).
    Dimension {
        layer: String,
        from: [f64; 2],
        to: [f64; 2],
        offset: f64,
        #[serde(default)]
        text: Option<String>,
        #[serde(default = "default_text_height")]
        text_height: f64,
    },
}

fn default_text_height() -> f64 {
    2.5
}

#[derive(Debug, Deserialize)]
pub struct DxfSpec {
    /// Unit label: m, mm, cm, in, ft or unitless. Written as $INSUNITS.
    #[serde(default = "default_units")]
    pub units: String,
    #[serde(default)]
    pub layers: Vec<LayerSpec>,
    pub entities: Vec<EntitySpec>,
}

fn default_units() -> String {
    "unitless".to_string()
}

fn insunits_code(units: &str) -> Result<i64> {
    Ok(match units.to_ascii_lowercase().as_str() {
        "unitless" | "none" => 0,
        "in" | "inch" | "inches" => 1,
        "ft" | "foot" | "feet" => 2,
        "mm" | "millimeter" | "millimeters" | "millimetre" | "millimetres" => 4,
        "cm" | "centimeter" | "centimeters" | "centimetre" | "centimetres" => 5,
        "m" | "meter" | "meters" | "metre" | "metres" => 6,
        other => bail!("unsupported units '{other}'; use m, mm, cm, in, ft or unitless"),
    })
}

fn check_finite(v: f64, what: &str) -> Result<()> {
    if !v.is_finite() {
        bail!("{what} must be a finite number, got {v}");
    }
    Ok(())
}

fn check_layer_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 255
        || name.contains([
            '\n', '\r', '<', '>', '/', '\\', '"', ';', ':', '*', '?', '|', '=', '`',
        ])
    {
        bail!("invalid layer name '{name}': must be 1-255 chars without DXF-reserved characters");
    }
    Ok(())
}

fn check_text(value: &str) -> Result<()> {
    if value.contains(['\n', '\r']) {
        bail!("text values must not contain newlines");
    }
    if value.chars().count() > 250 {
        bail!("text values are limited to 250 characters in R12 DXF");
    }
    Ok(())
}

struct W {
    out: String,
}

impl W {
    fn pair(&mut self, code: i64, value: &str) {
        self.out.push_str(&code.to_string());
        self.out.push('\n');
        self.out.push_str(value);
        self.out.push('\n');
    }
    fn num(&mut self, code: i64, v: f64) {
        self.pair(code, &fmt_num(v));
    }
    fn pt(&mut self, x_code: i64, p: [f64; 2]) {
        self.num(x_code, p[0]);
        self.num(x_code + 10, p[1]);
        self.num(x_code + 20, 0.0);
    }
}

/// Geometry of one dimension, precomputed so the block and the DIMENSION
/// entity agree.
struct DimGeom {
    block: String,
    ext1_from: [f64; 2],
    ext1_to: [f64; 2],
    ext2_from: [f64; 2],
    ext2_to: [f64; 2],
    line_from: [f64; 2],
    line_to: [f64; 2],
    text_at: [f64; 2],
    label: String,
    measurement: f64,
    aligned: bool,
}

fn dim_geom(
    index: usize,
    from: [f64; 2],
    to: [f64; 2],
    offset: f64,
    text: &Option<String>,
) -> DimGeom {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let len = (dx * dx + dy * dy).sqrt();
    let (ux, uy) = if len > 0.0 {
        (dx / len, dy / len)
    } else {
        (1.0, 0.0)
    };
    // Left-hand normal.
    let (nx, ny) = (-uy, ux);
    // Extension lines live on the same side of the segment as the dimension
    // line: from a small gap off the measured point to just past the line.
    let side = if offset < 0.0 { -1.0 } else { 1.0 };
    let gap = (len * 0.02 + 0.05).min(offset.abs() * 0.5) * side;
    let over = (len * 0.03 + 0.05) * side;
    let shift = |p: [f64; 2], d: f64| [p[0] + nx * d, p[1] + ny * d];
    let line_from = shift(from, offset);
    let line_to = shift(to, offset);
    DimGeom {
        block: format!("*D{}", index + 1),
        ext1_from: shift(from, gap),
        ext1_to: shift(from, offset + over),
        ext2_from: shift(to, gap),
        ext2_to: shift(to, offset + over),
        line_from,
        line_to,
        // Text sits just beyond the dimension line, away from the segment:
        // the segment midpoint shifted by the offset plus a small margin on
        // the same side.
        text_at: shift(
            [(from[0] + to[0]) / 2.0, (from[1] + to[1]) / 2.0],
            offset + 0.4 * side,
        ),
        label: text.clone().unwrap_or_else(|| fmt_num(len)),
        measurement: len,
        aligned: dx.abs() > f64::EPSILON && dy.abs() > f64::EPSILON,
    }
}

fn write_arrow(w: &mut W, tip: [f64; 2], dir: [f64; 2], normal: [f64; 2], size: f64) {
    // SOLID triangle: tip, then two base corners (4th point repeats the 3rd).
    let base = [tip[0] + dir[0] * size, tip[1] + dir[1] * size];
    let c1 = [
        base[0] + normal[0] * size * 0.18,
        base[1] + normal[1] * size * 0.18,
    ];
    let c2 = [
        base[0] - normal[0] * size * 0.18,
        base[1] - normal[1] * size * 0.18,
    ];
    w.pair(0, "SOLID");
    w.pair(8, "0");
    w.pt(10, tip);
    w.pt(11, c1);
    w.pt(12, c2);
    w.pt(13, c2);
}

fn write_line(w: &mut W, layer: &str, from: [f64; 2], to: [f64; 2]) {
    w.pair(0, "LINE");
    w.pair(8, layer);
    w.pt(10, from);
    w.pt(11, to);
}

pub fn write_dxf(spec: &DxfSpec) -> Result<String> {
    let units = insunits_code(&spec.units)?;
    if spec.entities.is_empty() {
        bail!("entities must not be empty: a DXF with no geometry is not useful");
    }
    if spec.entities.len() > MAX_ENTITIES {
        bail!(
            "too many entities: {} (limit {MAX_ENTITIES})",
            spec.entities.len()
        );
    }
    for layer in &spec.layers {
        check_layer_name(&layer.name)?;
        if !(1..=255).contains(&layer.color) {
            bail!("layer '{}' color must be an ACI index 1-255", layer.name);
        }
    }

    // Validate everything and precompute dimensions before writing a byte,
    // so a bad spec never yields a partial file.
    let mut dims: Vec<DimGeom> = Vec::new();
    for e in &spec.entities {
        match e {
            EntitySpec::Line { from, to, .. } => {
                for p in [from, to] {
                    check_finite(p[0], "line coordinate")?;
                    check_finite(p[1], "line coordinate")?;
                }
            }
            EntitySpec::Circle { center, radius, .. } | EntitySpec::Arc { center, radius, .. } => {
                check_finite(center[0], "center")?;
                check_finite(center[1], "center")?;
                if *radius <= 0.0 || !radius.is_finite() {
                    bail!("radius must be a positive finite number");
                }
            }
            EntitySpec::Polyline { points, .. } => {
                if points.len() < 2 {
                    bail!("a polyline needs at least 2 points");
                }
                if points.len() > MAX_POINTS_PER_POLYLINE {
                    bail!("polyline has too many points (limit {MAX_POINTS_PER_POLYLINE})");
                }
                for p in points {
                    check_finite(p[0], "polyline point")?;
                    check_finite(p[1], "polyline point")?;
                }
            }
            EntitySpec::Rect {
                corner,
                width,
                height,
                ..
            } => {
                check_finite(corner[0], "rect corner")?;
                check_finite(corner[1], "rect corner")?;
                if *width <= 0.0 || *height <= 0.0 {
                    bail!("rect width and height must be positive");
                }
            }
            EntitySpec::Text {
                at, height, value, ..
            } => {
                check_finite(at[0], "text position")?;
                check_finite(at[1], "text position")?;
                if *height <= 0.0 {
                    bail!("text height must be positive");
                }
                check_text(value)?;
            }
            EntitySpec::Dimension {
                from,
                to,
                offset,
                text,
                text_height,
                ..
            } => {
                for p in [from, to] {
                    check_finite(p[0], "dimension point")?;
                    check_finite(p[1], "dimension point")?;
                }
                check_finite(*offset, "dimension offset")?;
                if *text_height <= 0.0 {
                    bail!("dimension text_height must be positive");
                }
                if let Some(t) = text {
                    check_text(t)?;
                }
                dims.push(dim_geom(dims.len(), *from, *to, *offset, text));
            }
        }
    }

    let mut w = W { out: String::new() };

    // HEADER
    w.pair(0, "SECTION");
    w.pair(2, "HEADER");
    w.pair(9, "$ACADVER");
    w.pair(1, "AC1009");
    w.pair(9, "$INSUNITS");
    w.pair(70, &units.to_string());
    w.pair(0, "ENDSEC");

    // TABLES: LAYER + STYLE
    w.pair(0, "SECTION");
    w.pair(2, "TABLES");
    w.pair(0, "TABLE");
    w.pair(2, "LAYER");
    w.pair(70, &(spec.layers.len() + 1).to_string());
    // Layer 0 always exists in DXF.
    w.pair(0, "LAYER");
    w.pair(2, "0");
    w.pair(70, "0");
    w.pair(62, "7");
    w.pair(6, "Continuous");
    for layer in &spec.layers {
        if layer.name == "0" {
            continue;
        }
        w.pair(0, "LAYER");
        w.pair(2, &layer.name);
        w.pair(70, "0");
        w.pair(62, &layer.color.to_string());
        w.pair(6, "Continuous");
    }
    w.pair(0, "ENDTAB");
    w.pair(0, "TABLE");
    w.pair(2, "STYLE");
    w.pair(70, "1");
    w.pair(0, "STYLE");
    w.pair(2, "Standard");
    w.pair(70, "0");
    w.pair(40, "0");
    w.pair(41, "1");
    w.pair(50, "0");
    w.pair(71, "0");
    w.pair(42, "2.5");
    w.pair(3, "txt");
    w.pair(4, "");
    w.pair(0, "ENDTAB");
    w.pair(0, "ENDSEC");

    // BLOCKS: one anonymous block per dimension, holding its geometry.
    w.pair(0, "SECTION");
    w.pair(2, "BLOCKS");
    // `dims` is built in the same pass and the same order as the dimension
    // entities below, so the k-th dimension entity owns `dims[k]`. An index
    // (rather than an iterator `.next()`) keeps a mis-ordered future caller
    // from panicking: it resolves to nothing to draw instead.
    let mut dim_index = 0usize;
    for e in &spec.entities {
        let EntitySpec::Dimension { text_height, .. } = e else {
            continue;
        };
        let Some(d) = dims.get(dim_index) else {
            continue;
        };
        dim_index += 1;
        w.pair(0, "BLOCK");
        w.pair(8, "0");
        w.pair(2, &d.block);
        w.pair(70, "1"); // anonymous block
        w.pt(10, [0.0, 0.0]);
        write_line(&mut w, "0", d.ext1_from, d.ext1_to);
        write_line(&mut w, "0", d.ext2_from, d.ext2_to);
        write_line(&mut w, "0", d.line_from, d.line_to);
        let dx = d.line_to[0] - d.line_from[0];
        let dy = d.line_to[1] - d.line_from[1];
        let len = (dx * dx + dy * dy).sqrt().max(f64::EPSILON);
        let dir = [dx / len, dy / len];
        let nrm = [-dir[1], dir[0]];
        let arrow = (len * 0.04).clamp(0.1, 1.0);
        write_arrow(&mut w, d.line_from, dir, nrm, arrow);
        write_arrow(&mut w, d.line_to, [-dir[0], -dir[1]], nrm, arrow);
        w.pair(0, "TEXT");
        w.pair(8, "0");
        w.pt(10, d.text_at);
        w.num(40, *text_height);
        w.pair(1, &d.label);
        w.pair(7, "Standard");
        w.pair(0, "ENDBLK");
        w.pair(8, "0");
    }
    w.pair(0, "ENDSEC");

    // ENTITIES
    w.pair(0, "SECTION");
    w.pair(2, "ENTITIES");
    let mut dim_index = 0usize;
    for e in &spec.entities {
        match e {
            EntitySpec::Line { layer, from, to } => write_line(&mut w, layer, *from, *to),
            EntitySpec::Circle {
                layer,
                center,
                radius,
            } => {
                w.pair(0, "CIRCLE");
                w.pair(8, layer);
                w.pt(10, *center);
                w.num(40, *radius);
            }
            EntitySpec::Arc {
                layer,
                center,
                radius,
                start_angle,
                end_angle,
            } => {
                w.pair(0, "ARC");
                w.pair(8, layer);
                w.pt(10, *center);
                w.num(40, *radius);
                w.num(50, *start_angle);
                w.num(51, *end_angle);
            }
            EntitySpec::Polyline {
                layer,
                points,
                closed,
            } => {
                write_polyline(&mut w, layer, points, *closed);
            }
            EntitySpec::Rect {
                layer,
                corner,
                width,
                height,
            } => {
                let [x, y] = *corner;
                let pts = [
                    [x, y],
                    [x + width, y],
                    [x + width, y + height],
                    [x, y + height],
                ];
                write_polyline(&mut w, layer, &pts, true);
            }
            EntitySpec::Text {
                layer,
                at,
                height,
                value,
                rotation,
            } => {
                w.pair(0, "TEXT");
                w.pair(8, layer);
                w.pt(10, *at);
                w.num(40, *height);
                w.pair(1, value);
                if *rotation != 0.0 {
                    w.num(50, *rotation);
                }
                w.pair(7, "Standard");
            }
            EntitySpec::Dimension {
                layer,
                from,
                to,
                text,
                ..
            } => {
                let Some(d) = dims.get(dim_index) else {
                    continue;
                };
                dim_index += 1;
                w.pair(0, "DIMENSION");
                w.pair(8, layer);
                w.pair(2, &d.block);
                w.pt(10, d.line_from);
                w.pt(11, d.text_at);
                w.pt(13, *from);
                w.pt(14, *to);
                w.pair(70, if d.aligned { "1" } else { "0" });
                if text.is_some() {
                    w.pair(1, &d.label);
                }
                w.num(42, d.measurement);
            }
        }
    }
    w.pair(0, "ENDSEC");
    w.pair(0, "EOF");
    Ok(w.out)
}

fn write_polyline(w: &mut W, layer: &str, points: &[[f64; 2]], closed: bool) {
    w.pair(0, "POLYLINE");
    w.pair(8, layer);
    w.pair(66, "1");
    w.num(10, 0.0);
    w.num(20, 0.0);
    w.num(30, 0.0);
    w.pair(70, if closed { "1" } else { "0" });
    for p in points {
        w.pair(0, "VERTEX");
        w.pair(8, layer);
        w.pt(10, *p);
    }
    w.pair(0, "SEQEND");
    w.pair(8, layer);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floor_plan_spec() -> DxfSpec {
        DxfSpec {
            units: "m".to_string(),
            layers: vec![
                LayerSpec {
                    name: "WALLS".into(),
                    color: 7,
                },
                LayerSpec {
                    name: "DOORS".into(),
                    color: 3,
                },
                LayerSpec {
                    name: "WINDOWS".into(),
                    color: 5,
                },
                LayerSpec {
                    name: "DIMS".into(),
                    color: 2,
                },
            ],
            entities: vec![
                EntitySpec::Rect {
                    layer: "WALLS".into(),
                    corner: [0.0, 0.0],
                    width: 10.0,
                    height: 8.0,
                },
                EntitySpec::Rect {
                    layer: "WALLS".into(),
                    corner: [0.2, 0.2],
                    width: 9.6,
                    height: 7.6,
                },
                // Door opening on the south wall: two jamb lines + swing arc.
                EntitySpec::Line {
                    layer: "DOORS".into(),
                    from: [2.0, 0.0],
                    to: [2.0, 0.2],
                },
                EntitySpec::Arc {
                    layer: "DOORS".into(),
                    center: [2.0, 0.0],
                    radius: 0.9,
                    start_angle: 0.0,
                    end_angle: 90.0,
                },
                // Window on the north wall: three parallel lines.
                EntitySpec::Line {
                    layer: "WINDOWS".into(),
                    from: [5.0, 7.8],
                    to: [6.5, 7.8],
                },
                EntitySpec::Line {
                    layer: "WINDOWS".into(),
                    from: [5.0, 8.0],
                    to: [6.5, 8.0],
                },
                EntitySpec::Text {
                    layer: "DIMS".into(),
                    at: [4.0, 3.8],
                    height: 0.3,
                    value: "LIVING".into(),
                    rotation: 0.0,
                },
                EntitySpec::Dimension {
                    layer: "DIMS".into(),
                    from: [0.0, 0.0],
                    to: [10.0, 0.0],
                    offset: -1.0,
                    text: None,
                    text_height: 0.3,
                },
                // Bottom->top direction: left of direction is -x, outside.
                EntitySpec::Dimension {
                    layer: "DIMS".into(),
                    from: [0.0, 0.0],
                    to: [0.0, 8.0],
                    offset: 1.0,
                    text: None,
                    text_height: 0.3,
                },
            ],
        }
    }

    #[test]
    fn floor_plan_round_trips_through_the_parser() {
        let spec = floor_plan_spec();
        let dxf = write_dxf(&spec).unwrap();
        let report = crate::alphacode_app_core::tool::cad::dxf::parse_dxf(dxf.as_bytes()).unwrap();
        let names: Vec<&str> = report.layers.iter().map(|l| l.name.as_str()).collect();
        assert!(names.contains(&"WALLS"), "{names:?}");
        assert!(names.contains(&"DOORS"), "{names:?}");
        assert!(names.contains(&"WINDOWS"), "{names:?}");
        assert!(names.contains(&"DIMS"), "{names:?}");
        assert_eq!(report.entity_counts.get("POLYLINE"), Some(&2));
        assert_eq!(report.entity_counts.get("DIMENSION"), Some(&2));
        assert_eq!(report.entity_counts.get("ARC"), Some(&1));
        assert!(report.texts.iter().any(|t| t == "LIVING"));
        let measures: Vec<f64> = report
            .dimensions
            .iter()
            .filter_map(|d| d.measurement)
            .collect();
        assert!(measures.contains(&10.0), "{measures:?}");
        assert!(measures.contains(&8.0), "{measures:?}");
        let b = report.bounds.expect("bounds");
        // Geometry spans the plan; dimension text sits 1.4 units outside it
        // (1.0 offset + 0.4 text margin) on the two dimensioned sides.
        assert_eq!(b.min[0], -1.4);
        assert_eq!(b.max[0], 10.0);
        assert_eq!(b.max[1], 8.0);
        assert_eq!(b.min[1], -1.4);
        assert_eq!(report.insunits, Some(6));
    }

    #[test]
    fn writer_is_deterministic() {
        let spec = floor_plan_spec();
        assert_eq!(write_dxf(&spec).unwrap(), write_dxf(&spec).unwrap());
    }

    #[test]
    fn writer_rejects_bad_specs() {
        let mut spec = floor_plan_spec();
        spec.entities = vec![];
        assert!(write_dxf(&spec).is_err());
        let mut spec = floor_plan_spec();
        spec.units = "furlongs".into();
        assert!(write_dxf(&spec).is_err());
        let mut spec = floor_plan_spec();
        spec.entities.push(EntitySpec::Circle {
            layer: "WALLS".into(),
            center: [0.0, 0.0],
            radius: -1.0,
        });
        assert!(write_dxf(&spec).is_err());
        let mut spec = floor_plan_spec();
        spec.entities.push(EntitySpec::Text {
            layer: "DIMS".into(),
            at: [0.0, 0.0],
            height: 0.3,
            value: "bad\ntext".into(),
            rotation: 0.0,
        });
        assert!(write_dxf(&spec).is_err());
    }
}
