//! CAD/BIM file tools: `cad_inspect` reads open CAD formats (ASCII DXF,
//! IFC, STL, OBJ, SVG) and returns structured facts; `cad_dxf` writes a DXF
//! drawing from a structured geometry spec.
//!
//! Both are deliberately narrow and deterministic. Files are untrusted
//! input: the parsers only extract numbers and strings, never execute or
//! load anything a file references, and all parsing happens locally.

pub mod common;
pub mod dxf;
pub mod ifc;
pub mod mesh;
pub mod svg;
pub mod writer;

use std::path::Path;

use super::{Tool, ToolContext, ToolExecutionClass, ToolOutput};
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use self::writer::{DxfSpec, LayerSpec};

/// Hard cap on files `cad_inspect` will read (64 MiB). CAD files larger than
/// this are refused with an explanation instead of being loaded.
const MAX_INSPECT_BYTES: u64 = 64 * 1024 * 1024;

pub struct CadInspectTool;
pub struct CadDxfTool;

#[derive(Deserialize)]
struct InspectInput {
    path: String,
}

fn detect_format(path: &Path, bytes: &[u8]) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "dxf" => return "dxf",
        "ifc" => return "ifc",
        "stl" => return "stl",
        "obj" => return "obj",
        "svg" => return "svg",
        _ => {}
    }
    // Content sniffing for extension-less or mislabelled files.
    if bytes.starts_with(b"AutoCAD Binary DXF") {
        return "dxf";
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).into_owned();
    if head.contains("ISO-10303-21") || head.contains("FILE_SCHEMA") {
        "ifc"
    } else if head.contains("<svg") {
        "svg"
    } else if head.trim_start().starts_with("solid") {
        "stl"
    } else if head
        .lines()
        .any(|l| l.starts_with("v ") || l.starts_with("f "))
    {
        "obj"
    } else {
        "dxf" // DXF's own parser produces the actionable error if it is not one.
    }
}

#[async_trait]
impl Tool for CadInspectTool {
    fn name(&self) -> &str {
        "cad_inspect"
    }

    fn description(&self) -> &str {
        "Inspect a CAD/BIM file locally and return structured facts. Parses ASCII DXF \
         (layers, blocks, entity counts, texts, dimension measurements, bounding box), \
         IFC (schema, project, element counts by class, storeys), STL (triangles, bounds), \
         OBJ (vertices, faces, objects, bounds) and SVG (viewBox, element counts). \
         Read-only; the file is treated as untrusted data and nothing in it is executed. \
         Binary DXF, DWG, RVT and SKP are proprietary and are NOT parsed."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "intent": super::intent_schema_property(),
                "path": {
                    "type": "string",
                    "description": "Path to a .dxf, .ifc, .stl, .obj or .svg file."
                }
            }
        })
    }

    fn execution_class(&self, _input: &Value) -> ToolExecutionClass {
        ToolExecutionClass::ReadOnly
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: InspectInput = serde_json::from_value(input)?;
        let path = ctx.resolve_path_guarded(Path::new(&params.path))?;
        let meta = std::fs::metadata(&path)
            .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
        if !meta.is_file() {
            bail!("{} is not a file", path.display());
        }
        if meta.len() > MAX_INSPECT_BYTES {
            bail!(
                "{} is {} bytes; cad_inspect refuses files over {} bytes \
                 (inspect a reduced/exported copy instead)",
                path.display(),
                meta.len(),
                MAX_INSPECT_BYTES
            );
        }
        let bytes = std::fs::read(&path)?;
        let format = detect_format(&path, &bytes);
        let report: Value = match format {
            "dxf" => serde_json::to_value(dxf::parse_dxf(&bytes)?)?,
            "ifc" => serde_json::to_value(ifc::parse_ifc(&bytes)?)?,
            "stl" => serde_json::to_value(mesh::parse_stl(&bytes)?)?,
            "obj" => serde_json::to_value(mesh::parse_obj(&bytes)?)?,
            "svg" => serde_json::to_value(svg::parse_svg(&bytes)?)?,
            _ => unreachable!(),
        };
        let mut out = ToolOutput::new(format!(
            "CAD inspection of {}\n{}",
            path.display(),
            serde_json::to_string_pretty(&report)?
        ));
        out.title = Some(format!("cad_inspect: {}", path.display()));
        out.metadata = Some(report);
        Ok(out)
    }
}

#[derive(Deserialize)]
struct DxfInput {
    path: String,
    #[serde(default = "default_units")]
    units: String,
    #[serde(default)]
    layers: Vec<LayerSpec>,
    entities: Vec<writer::EntitySpec>,
    /// Refuse to overwrite an existing file unless this is explicitly true.
    #[serde(default)]
    overwrite: bool,
}

fn default_units() -> String {
    "unitless".to_string()
}

#[async_trait]
impl Tool for CadDxfTool {
    fn name(&self) -> &str {
        "cad_dxf"
    }

    fn description(&self) -> &str {
        "Generate an ASCII DXF drawing (R12 dialect, readable by AutoCAD, FreeCAD, \
         LibreCAD and every DXF importer) from a structured geometry spec: layers with \
         ACI colours, and line / circle / arc / polyline / rect / text / dimension \
         entities in drawing units (set `units`: m, mm, cm, in, ft). Deterministic: \
         the same spec always produces the same file. Refuses to overwrite an existing \
         file unless overwrite=true. Verify the result with cad_inspect."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["path", "entities"],
            "properties": {
                "intent": super::intent_schema_property(),
                "path": {
                    "type": "string",
                    "description": "Output .dxf path. Must not exist unless overwrite is true."
                },
                "units": {
                    "type": "string",
                    "enum": ["m", "mm", "cm", "in", "ft", "unitless"],
                    "description": "Drawing units written to the DXF header (default unitless)."
                },
                "overwrite": {
                    "type": "boolean",
                    "description": "Allow replacing an existing file (default false)."
                },
                "layers": {
                    "type": "array",
                    "description": "Named layers: [{name, color}] with color an ACI index 1-255 (default 7).",
                    "items": {
                        "type": "object",
                        "required": ["name"],
                        "properties": {
                            "name": {"type": "string"},
                            "color": {"type": "integer", "minimum": 1, "maximum": 255}
                        }
                    }
                },
                "entities": {
                    "type": "array",
                    "description": "Geometry to draw. Each entity has a `type` and a `layer`.",
                    "items": {
                        "type": "object",
                        "required": ["type", "layer"],
                        "properties": {
                            "type": {
                                "type": "string",
                                "enum": ["line", "circle", "arc", "polyline", "rect", "text", "dimension"]
                            },
                            "layer": {"type": "string"},
                            "from": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
                            "to": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
                            "center": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
                            "radius": {"type": "number"},
                            "start_angle": {"type": "number", "description": "Arc start angle, degrees."},
                            "end_angle": {"type": "number", "description": "Arc end angle, degrees."},
                            "points": {"type": "array", "items": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2}},
                            "closed": {"type": "boolean"},
                            "corner": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
                            "width": {"type": "number"},
                            "height": {"type": "number", "description": "Rect height, or text height for type=text."},
                            "at": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
                            "value": {"type": "string", "description": "Text content (single line, max 250 chars)."},
                            "rotation": {"type": "number"},
                            "offset": {"type": "number", "description": "Dimension: signed perpendicular distance of the dimension line (positive = left of from->to)."},
                            "text": {"type": "string", "description": "Dimension label override (default: measured length)."},
                            "text_height": {"type": "number"}
                        }
                    }
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: DxfInput = serde_json::from_value(input)?;
        let spec = DxfSpec {
            units: params.units.clone(),
            layers: params.layers,
            entities: params.entities,
        };
        // Validate and render before touching the filesystem.
        let content = writer::write_dxf(&spec)?;
        let path = ctx.resolve_path_guarded(Path::new(&params.path))?;
        if path.exists() && !params.overwrite {
            bail!(
                "{} already exists; pass overwrite=true to replace it, or choose a new path. \
                 cad_dxf never overwrites a drawing silently",
                path.display()
            );
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::write(&path, &content)?;
        let mut out = ToolOutput::new(format!(
            "Wrote DXF ({} bytes, {} entities, units {}) to {}. \
             Verify it with cad_inspect before reporting success.",
            content.len(),
            spec.entities.len(),
            params.units,
            path.display()
        ));
        out.title = Some(format!("cad_dxf: {}", path.display()));
        out.metadata = Some(json!({
            "path": path.display().to_string(),
            "bytes": content.len(),
            "entities": spec.entities.len(),
            "units": params.units,
        }));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alphacode_tool_core::ToolExecutionMode;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn test_ctx(dir: &Path) -> ToolContext {
        ToolContext {
            session_id: "test".into(),
            message_id: "test".into(),
            tool_call_id: "test".into(),
            working_dir: Some(dir.to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        }
    }

    #[tokio::test]
    async fn floor_plan_end_to_end_through_both_tools() {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("alphacode-cad-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir);

        // The spec's example: a 10m x 8m rectangular floor plan, walls, a
        // door, windows, and dimensions on both sides.
        let spec = json!({
            "path": "plan.dxf",
            "units": "m",
            "layers": [
                {"name": "WALLS", "color": 7},
                {"name": "DOORS", "color": 3},
                {"name": "WINDOWS", "color": 5},
                {"name": "DIMS", "color": 2}
            ],
            "entities": [
                {"type": "rect", "layer": "WALLS", "corner": [0, 0], "width": 10, "height": 8},
                {"type": "rect", "layer": "WALLS", "corner": [0.2, 0.2], "width": 9.6, "height": 7.6},
                {"type": "arc", "layer": "DOORS", "center": [2, 0], "radius": 0.9, "start_angle": 0, "end_angle": 90},
                {"type": "line", "layer": "WINDOWS", "from": [5, 7.8], "to": [6.5, 7.8]},
                {"type": "line", "layer": "WINDOWS", "from": [5, 8], "to": [6.5, 8]},
                {"type": "text", "layer": "DIMS", "at": [4, 3.8], "height": 0.3, "value": "LIVING"},
                {"type": "dimension", "layer": "DIMS", "from": [0, 0], "to": [10, 0], "offset": -1, "text_height": 0.3},
                {"type": "dimension", "layer": "DIMS", "from": [0, 0], "to": [0, 8], "offset": 1, "text_height": 0.3}
            ]
        });
        let out = CadDxfTool.execute(spec, ctx.clone()).await.unwrap();
        assert!(out.output.contains("Wrote DXF"), "{}", out.output);

        // Second write to the same path must be refused without overwrite.
        let again = json!({
            "path": "plan.dxf",
            "entities": [
                {"type": "line", "layer": "WALLS", "from": [0, 0], "to": [1, 1]}
            ]
        });
        let err = CadDxfTool.execute(again, ctx.clone()).await.unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");

        // Inspect the file back and verify the facts.
        let report = CadInspectTool
            .execute(json!({"path": "plan.dxf"}), ctx)
            .await
            .unwrap();
        let meta = report.metadata.expect("metadata");
        assert_eq!(meta["insunits"], 6);
        let counts = &meta["entity_counts"];
        assert_eq!(counts["POLYLINE"], 2);
        assert_eq!(counts["DIMENSION"], 2);
        assert_eq!(meta["bounds"]["max"][0], 10.0);
        assert_eq!(meta["bounds"]["max"][1], 8.0);

        std::fs::remove_dir_all(&dir).ok();
    }
}
