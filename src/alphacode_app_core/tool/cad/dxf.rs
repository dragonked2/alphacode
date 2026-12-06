//! Bounded ASCII-DXF parser.
//!
//! DXF is a sequence of group-code / value line pairs. This parser walks the
//! pairs once and extracts drafting facts: header variables, layer table,
//! block names, entity counts by type, text content, dimension measurements
//! and an overall bounding box. It never interprets embedded references
//! (xrefs, scripts, images) — those names are data, nothing is loaded.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde::Serialize;

use super::common::{Bounds, truncate};

const MAX_TEXT_SAMPLES: usize = 100;
const MAX_LAYERS: usize = 1000;
const MAX_BLOCKS: usize = 1000;

#[derive(Debug, Serialize)]
pub struct LayerInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linetype: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DimensionInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measurement: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct DxfReport {
    pub format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acad_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insunits: Option<i64>,
    pub layers: Vec<LayerInfo>,
    pub blocks: Vec<String>,
    pub entity_counts: BTreeMap<String, usize>,
    pub total_entities: usize,
    pub texts: Vec<String>,
    pub dimensions: Vec<DimensionInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
}

/// One entity being accumulated between two group-0 markers.
#[derive(Default)]
struct Ent {
    kind: String,
    layer: Option<String>,
    block_ref: Option<String>,
    text: String,
    measurement: Option<f64>,
    closed: bool,
    // Scratch coordinate slots (DXF groups 10/20/30, 11/21/31, 40).
    x1: Option<f64>,
    y1: Option<f64>,
    z1: Option<f64>,
    x2: Option<f64>,
    y2: Option<f64>,
    radius: Option<f64>,
}

pub fn parse_dxf(bytes: &[u8]) -> Result<DxfReport> {
    if bytes.starts_with(b"AutoCAD Binary DXF") {
        bail!(
            "binary DXF is not supported by cad_inspect; re-save the file as ASCII DXF \
             (in AutoCAD: Save As -> DXF, ASCII) and inspect that instead"
        );
    }
    // DWG files begin with a version stamp like AC1032. Detect the magic so
    // the error names the real problem instead of a generic parse failure.
    if bytes.len() >= 6 && &bytes[..2] == b"AC" && bytes[2].is_ascii_digit() {
        bail!(
            "this is a DWG file (proprietary binary), which cad_inspect does not parse; \
             export or save it as ASCII DXF from the CAD application and inspect that instead"
        );
    }
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines();
    let mut pairs: Vec<(i32, String)> = Vec::new();
    while let Some(code_line) = lines.next() {
        let code: i32 = match code_line.trim().parse() {
            Ok(c) => c,
            Err(_) => {
                if pairs.is_empty() {
                    bail!(
                        "not a DXF file: the first line is not a numeric group code; \
                         cad_inspect reads ASCII DXF, IFC, STL, OBJ and SVG"
                    );
                }
                break;
            }
        };
        match lines.next() {
            Some(value) => pairs.push((code, value.trim_end().to_string())),
            None => break,
        }
    }
    if pairs.is_empty() {
        bail!("empty DXF file: no group-code pairs found");
    }

    let mut report = DxfReport {
        format: "dxf",
        acad_version: None,
        insunits: None,
        layers: Vec::new(),
        blocks: Vec::new(),
        entity_counts: BTreeMap::new(),
        total_entities: 0,
        texts: Vec::new(),
        dimensions: Vec::new(),
        bounds: None,
    };
    let mut bounds = Bounds::new();
    let mut saw_section = false;

    let mut section = String::new();
    let mut header_var: Option<String> = None;
    let mut ent: Option<Ent> = None;
    let mut layer_rec: Option<LayerInfo> = None;
    let mut block_name_pending = false;
    // Points of the POLYLINE currently collecting VERTEX children.
    let mut polyline_open = false;

    let flush_ent = |ent: &mut Option<Ent>,
                     report: &mut DxfReport,
                     bounds: &mut Bounds,
                     polyline_open: &mut bool| {
        let Some(e) = ent.take() else { return };
        match e.kind.as_str() {
            "LINE" => {
                if let (Some(x), Some(y)) = (e.x1, e.y1) {
                    bounds.push(x, y, e.z1.unwrap_or(0.0));
                }
                if let (Some(x), Some(y)) = (e.x2, e.y2) {
                    bounds.push(x, y, e.z1.unwrap_or(0.0));
                }
            }
            "CIRCLE" | "ARC" => {
                if let (Some(x), Some(y), Some(r)) = (e.x1, e.y1, e.radius) {
                    bounds.push_radius(x, y, e.z1.unwrap_or(0.0), r);
                }
            }
            "TEXT" | "MTEXT" => {
                if !e.text.is_empty() && report.texts.len() < MAX_TEXT_SAMPLES {
                    report.texts.push(truncate(e.text.trim(), 200));
                }
                if let (Some(x), Some(y)) = (e.x1, e.y1) {
                    bounds.push(x, y, e.z1.unwrap_or(0.0));
                }
            }
            "DIMENSION" => {
                report.dimensions.push(DimensionInfo {
                    layer: e.layer.clone(),
                    measurement: e.measurement,
                    text: if e.text.is_empty() {
                        None
                    } else {
                        Some(truncate(e.text.trim(), 200))
                    },
                });
                if let (Some(x), Some(y)) = (e.x1, e.y1) {
                    bounds.push(x, y, e.z1.unwrap_or(0.0));
                }
                if let (Some(x), Some(y)) = (e.x2, e.y2) {
                    bounds.push(x, y, e.z1.unwrap_or(0.0));
                }
            }
            "INSERT" | "POINT" => {
                if let (Some(x), Some(y)) = (e.x1, e.y1) {
                    bounds.push(x, y, e.z1.unwrap_or(0.0));
                }
            }
            "POLYLINE" => {
                *polyline_open = true;
            }
            "VERTEX" => {
                if let (Some(x), Some(y)) = (e.x1, e.y1) {
                    bounds.push(x, y, e.z1.unwrap_or(0.0));
                }
            }
            "SEQEND" => {
                *polyline_open = false;
            }
            "LWPOLYLINE" => {
                // Points were pushed as they streamed (see code 10/20 below).
            }
            _ => {}
        }
        let _ = e.closed;
        let _ = e.block_ref;
    };

    for (code, value) in &pairs {
        let code = *code;
        if code == 0 {
            // Close whatever record was open.
            if section == "TABLES" {
                if let Some(rec) = layer_rec.take() {
                    if report.layers.len() < MAX_LAYERS {
                        report.layers.push(rec);
                    }
                }
            }
            flush_ent(&mut ent, &mut report, &mut bounds, &mut polyline_open);
            block_name_pending = false;
            match value.as_str() {
                "SECTION" => {
                    saw_section = true;
                }
                "ENDSEC" => {
                    section.clear();
                }
                "EOF" => break,
                kind => {
                    if section == "ENTITIES" {
                        *report.entity_counts.entry(kind.to_string()).or_insert(0) += 1;
                        report.total_entities += 1;
                        ent = Some(Ent {
                            kind: kind.to_string(),
                            ..Default::default()
                        });
                    } else if section == "TABLES" && kind == "LAYER" {
                        layer_rec = Some(LayerInfo {
                            name: String::new(),
                            color: None,
                            linetype: None,
                        });
                    } else if section == "BLOCKS" && kind == "BLOCK" {
                        block_name_pending = true;
                    }
                }
            }
            continue;
        }

        if section.is_empty() && code == 2 {
            section = value.clone();
            continue;
        }

        match section.as_str() {
            "HEADER" => {
                if code == 9 {
                    header_var = Some(value.clone());
                } else if let Some(var) = header_var.take() {
                    match var.as_str() {
                        "$ACADVER" if code == 1 => report.acad_version = Some(value.clone()),
                        "$INSUNITS" if code == 70 => report.insunits = value.parse().ok(),
                        _ => {}
                    }
                }
            }
            "TABLES" => {
                if let Some(rec) = layer_rec.as_mut() {
                    match code {
                        2 => rec.name = value.clone(),
                        62 => rec.color = value.parse().ok(),
                        6 => rec.linetype = Some(value.clone()),
                        _ => {}
                    }
                }
            }
            "BLOCKS" => {
                if block_name_pending && code == 2 {
                    if report.blocks.len() < MAX_BLOCKS {
                        report.blocks.push(value.clone());
                    }
                    block_name_pending = false;
                }
            }
            "ENTITIES" => {
                // LWPOLYLINE points stream in as repeated 10/20 pairs with no
                // group-0 separator, so feed the bounds directly.
                if let Some(e) = ent.as_mut() {
                    match code {
                        8 => e.layer = Some(value.clone()),
                        2 if e.kind == "INSERT" || e.kind == "DIMENSION" => {
                            e.block_ref = Some(value.clone())
                        }
                        1 if e.kind == "TEXT" || e.kind == "MTEXT" || e.kind == "DIMENSION" => {
                            e.text.push_str(value);
                        }
                        3 if e.kind == "MTEXT" => e.text.push_str(value),
                        42 if e.kind == "DIMENSION" => e.measurement = value.parse().ok(),
                        70 if e.kind == "LWPOLYLINE" => {
                            e.closed = value.parse::<i64>().map(|v| v & 1 == 1).unwrap_or(false)
                        }
                        10 => e.x1 = value.parse().ok(),
                        20 => {
                            e.y1 = value.parse().ok();
                            if e.kind == "LWPOLYLINE" {
                                if let (Some(x), Some(y)) = (e.x1, e.y1) {
                                    bounds.push(x, y, 0.0);
                                }
                            }
                        }
                        30 => e.z1 = value.parse().ok(),
                        11 => e.x2 = value.parse().ok(),
                        21 => e.y2 = value.parse().ok(),
                        40 => e.radius = value.parse().ok(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    flush_ent(&mut ent, &mut report, &mut bounds, &mut polyline_open);
    if let Some(rec) = layer_rec.take() {
        if report.layers.len() < MAX_LAYERS {
            report.layers.push(rec);
        }
    }

    if !saw_section {
        bail!("not a DXF file: no SECTION marker found in the group-code stream");
    }
    if !bounds.is_empty() {
        report.bounds = Some(bounds);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "\
0
SECTION
2
HEADER
9
$ACADVER
1
AC1015
9
$INSUNITS
70
6
0
ENDSEC
0
SECTION
2
TABLES
0
TABLE
2
LAYER
70
2
0
LAYER
2
WALLS
70
0
62
7
6
Continuous
0
LAYER
2
DIMS
70
0
62
2
6
Continuous
0
ENDTAB
0
ENDSEC
0
SECTION
2
BLOCKS
0
BLOCK
2
CHAIR
0
ENDBLK
0
ENDSEC
0
SECTION
2
ENTITIES
0
LINE
8
WALLS
10
0
20
0
11
10
21
0
0
CIRCLE
8
WALLS
10
5
20
4
40
1.5
0
TEXT
8
DIMS
10
1
20
1
40
0.25
1
Kitchen
0
DIMENSION
8
DIMS
42
10.0
1

0
ENDSEC
0
EOF
";

    #[test]
    fn parses_header_layers_blocks_and_entities() {
        let r = parse_dxf(FIXTURE.as_bytes()).unwrap();
        assert_eq!(r.acad_version.as_deref(), Some("AC1015"));
        assert_eq!(r.insunits, Some(6));
        assert_eq!(r.layers.len(), 2);
        assert_eq!(r.layers[0].name, "WALLS");
        assert_eq!(r.layers[0].color, Some(7));
        assert_eq!(r.blocks, vec!["CHAIR".to_string()]);
        assert_eq!(r.entity_counts.get("LINE"), Some(&1));
        assert_eq!(r.entity_counts.get("CIRCLE"), Some(&1));
        assert_eq!(r.texts, vec!["Kitchen".to_string()]);
        assert_eq!(r.dimensions.len(), 1);
        assert_eq!(r.dimensions[0].measurement, Some(10.0));
        let b = r.bounds.unwrap();
        assert_eq!(b.min[0], 0.0);
        assert_eq!(b.max[0], 10.0);
        assert_eq!(b.max[1], 5.5);
    }

    #[test]
    fn rejects_binary_dxf_with_actionable_error() {
        let err = parse_dxf(b"AutoCAD Binary DXF\0rest").unwrap_err();
        assert!(err.to_string().contains("ASCII DXF"), "{err}");
    }

    #[test]
    fn rejects_non_dxf_text() {
        assert!(parse_dxf(b"hello world\nthis is not cad").is_err());
        assert!(parse_dxf(b"0\nSECTION\n2\nHEADER\n0\nENDSEC\n0\nEOF\n").is_ok());
    }
}
