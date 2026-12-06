//! Bounded STL and OBJ mesh parsers.
//!
//! STL exists in an ASCII and a binary dialect; both are parsed for triangle
//! count and bounding box. STL carries no unit information — callers must not
//! assume one. OBJ is line-based; material library references (`mtllib`) are
//! recorded as names only and are never loaded.

use anyhow::{Result, bail};
use serde::Serialize;

use super::common::Bounds;

#[derive(Debug, Serialize)]
pub struct StlReport {
    pub format: &'static str,
    pub dialect: &'static str,
    pub triangles: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
    pub units: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ObjReport {
    pub format: &'static str,
    pub vertices: usize,
    pub texture_vertices: usize,
    pub normals: usize,
    pub faces: usize,
    pub triangles: usize,
    pub objects: Vec<String>,
    pub materials_used: usize,
    /// Names from `mtllib` lines — recorded, never loaded.
    pub material_libraries: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
}

const MAX_NAMES: usize = 100;

fn f32_le(b: &[u8]) -> f32 {
    f32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

pub fn parse_stl(bytes: &[u8]) -> Result<StlReport> {
    // Binary STL: 80-byte header, u32 triangle count, 50 bytes per triangle,
    // and the file length must agree with the declared count.
    if bytes.len() >= 84 {
        let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
        let expected = 84usize.checked_add(count.saturating_mul(50));
        if expected == Some(bytes.len()) && count > 0 {
            let mut bounds = Bounds::new();
            for tri in bytes[84..].chunks_exact(50) {
                for v in 0..3 {
                    let off = 12 + v * 12;
                    let x = f32_le(&tri[off..off + 4]) as f64;
                    let y = f32_le(&tri[off + 4..off + 8]) as f64;
                    let z = f32_le(&tri[off + 8..off + 12]) as f64;
                    bounds.push(x, y, z);
                }
            }
            return Ok(StlReport {
                format: "stl",
                dialect: "binary",
                triangles: count,
                bounds: if bounds.is_empty() {
                    None
                } else {
                    Some(bounds)
                },
                units: "unspecified (STL files carry no units)",
            });
        }
    }

    let text = String::from_utf8_lossy(bytes);
    let head = text.trim_start();
    if !head.starts_with("solid") {
        bail!(
            "not an STL file: neither a size-consistent binary STL nor an ASCII \
             STL starting with 'solid'"
        );
    }
    let mut bounds = Bounds::new();
    let mut triangles = 0usize;
    for line in text.lines() {
        let line = line.trim_start();
        if line.starts_with("facet") {
            triangles += 1;
        } else if let Some(rest) = line.strip_prefix("vertex ") {
            let mut it = rest.split_whitespace();
            if let (Some(x), Some(y), Some(z)) = (it.next(), it.next(), it.next()) {
                if let (Ok(x), Ok(y), Ok(z)) = (x.parse(), y.parse(), z.parse()) {
                    bounds.push(x, y, z);
                }
            }
        }
    }
    if triangles == 0 {
        bail!("ASCII STL contains no facets");
    }
    Ok(StlReport {
        format: "stl",
        dialect: "ascii",
        triangles,
        bounds: if bounds.is_empty() {
            None
        } else {
            Some(bounds)
        },
        units: "unspecified (STL files carry no units)",
    })
}

pub fn parse_obj(bytes: &[u8]) -> Result<ObjReport> {
    let text = String::from_utf8_lossy(bytes);
    let mut report = ObjReport {
        format: "obj",
        vertices: 0,
        texture_vertices: 0,
        normals: 0,
        faces: 0,
        triangles: 0,
        objects: Vec::new(),
        materials_used: 0,
        material_libraries: Vec::new(),
        bounds: None,
    };
    let mut bounds = Bounds::new();
    let mut materials: Vec<String> = Vec::new();
    let mut saw_geometry = false;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let tag = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("").trim();
        match tag {
            "v" => {
                saw_geometry = true;
                report.vertices += 1;
                let mut it = rest.split_whitespace();
                if let (Some(x), Some(y), Some(z)) = (it.next(), it.next(), it.next()) {
                    if let (Ok(x), Ok(y), Ok(z)) = (x.parse(), y.parse(), z.parse()) {
                        bounds.push(x, y, z);
                    }
                }
            }
            "vt" => report.texture_vertices += 1,
            "vn" => report.normals += 1,
            "f" => {
                saw_geometry = true;
                report.faces += 1;
                let n = rest.split_whitespace().count();
                if n >= 3 {
                    report.triangles += n - 2;
                }
            }
            "o" | "g" => {
                if !rest.is_empty() && report.objects.len() < MAX_NAMES {
                    report.objects.push(rest.to_string());
                }
            }
            "usemtl" => {
                if !rest.is_empty() && !materials.contains(&rest.to_string()) {
                    materials.push(rest.to_string());
                }
            }
            "mtllib" => {
                if report.material_libraries.len() < MAX_NAMES {
                    report.material_libraries.push(rest.to_string());
                }
            }
            _ => {}
        }
    }
    if !saw_geometry {
        bail!("not an OBJ file: no vertex or face records found");
    }
    report.materials_used = materials.len();
    if !bounds.is_empty() {
        report.bounds = Some(bounds);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASCII_STL: &str = "\
solid part
  facet normal 0 0 1
    outer loop
      vertex 0 0 0
      vertex 10 0 0
      vertex 0 20 0
    endloop
  endfacet
  facet normal 0 0 1
    outer loop
      vertex 0 0 5
      vertex 10 0 5
      vertex 0 20 5
    endloop
  endfacet
endsolid part
";

    #[test]
    fn parses_ascii_stl() {
        let r = parse_stl(ASCII_STL.as_bytes()).unwrap();
        assert_eq!(r.dialect, "ascii");
        assert_eq!(r.triangles, 2);
        let b = r.bounds.unwrap();
        assert_eq!(b.max, [10.0, 20.0, 5.0]);
    }

    #[test]
    fn parses_binary_stl() {
        let mut data = vec![0u8; 84 + 50];
        data[80..84].copy_from_slice(&1u32.to_le_bytes());
        // One triangle: (1,2,3) (4,2,3) (1,6,3), normal zeros.
        let verts: [f32; 9] = [1.0, 2.0, 3.0, 4.0, 2.0, 3.0, 1.0, 6.0, 3.0];
        for (i, v) in verts.iter().enumerate() {
            let off = 84 + 12 + i * 4;
            data[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }
        let r = parse_stl(&data).unwrap();
        assert_eq!(r.dialect, "binary");
        assert_eq!(r.triangles, 1);
        assert_eq!(r.bounds.unwrap().max, [4.0, 6.0, 3.0]);
    }

    #[test]
    fn rejects_garbage_as_stl() {
        assert!(parse_stl(b"{\"json\": true}").is_err());
    }

    const OBJ: &str = "\
# comment
mtllib part.mtl
o Bracket
v 0 0 0
v 50 0 0
v 50 30 0
v 0 30 0
vn 0 0 1
vt 0 0
usemtl steel
f 1/1/1 2/1/1 3/1/1 4/1/1
g Screws
v 5 5 10
v 6 5 10
v 5 6 10
f -3 -2 -1
";

    #[test]
    fn parses_obj() {
        let r = parse_obj(OBJ.as_bytes()).unwrap();
        assert_eq!(r.vertices, 7);
        assert_eq!(r.faces, 2);
        assert_eq!(r.triangles, 3); // quad -> 2, triangle -> 1
        assert_eq!(r.objects, vec!["Bracket".to_string(), "Screws".to_string()]);
        assert_eq!(r.materials_used, 1);
        assert_eq!(r.material_libraries, vec!["part.mtl".to_string()]);
        assert_eq!(r.bounds.unwrap().max, [50.0, 30.0, 10.0]);
    }

    #[test]
    fn rejects_non_obj() {
        assert!(parse_obj(b"solid\nendsolid").is_err());
    }
}
