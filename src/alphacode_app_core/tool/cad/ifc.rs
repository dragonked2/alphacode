//! Bounded IFC (STEP / ISO 10303-21) parser.
//!
//! IFC files are text: a header (`FILE_SCHEMA`, `FILE_NAME`) and a DATA
//! section of `#id=IFCTYPE(...)` instance lines. This parser extracts the
//! schema version, project metadata, per-class element counts and building
//! storeys. It tokenises STEP arguments only far enough to read names and
//! elevations; it never resolves references into a model and never loads
//! anything the file points at.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use serde::Serialize;

use super::common::truncate;

/// Element classes reported individually (the full per-type table is also
/// returned, capped).
const TRACKED: &[&str] = &[
    "IFCWALL",
    "IFCWALLSTANDARDCASE",
    "IFCDOOR",
    "IFCWINDOW",
    "IFCSPACE",
    "IFCSLAB",
    "IFCBUILDINGSTOREY",
    "IFCCOLUMN",
    "IFCBEAM",
    "IFCSTAIR",
    "IFCSTAIRFLIGHT",
    "IFCROOF",
    "IFCCURTAINWALL",
    "IFCRAILING",
    "IFCFURNISHINGELEMENT",
    "IFCBUILDINGELEMENTPROXY",
    "IFCSITE",
    "IFCBUILDING",
];

const MAX_TYPE_ROWS: usize = 60;
const MAX_STOREYS: usize = 500;

#[derive(Debug, Serialize)]
pub struct StoreyInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elevation: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct IfcReport {
    pub format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    pub total_instances: usize,
    /// Counts for the building-element classes people ask about first.
    pub elements: BTreeMap<String, usize>,
    pub storeys: Vec<StoreyInfo>,
    /// Every distinct instance type seen, most frequent first, capped.
    pub type_counts: Vec<(String, usize)>,
}

/// One top-level STEP argument.
#[derive(Debug, PartialEq)]
enum Arg {
    Str(String),
    Num(f64),
    Other,
}

/// Split the argument list of a STEP instance line into top-level arguments.
/// Quote- and nesting-aware; malformed input degrades to `Other` slots
/// instead of failing the whole file.
fn step_args(line: &str) -> Vec<Arg> {
    let Some(open) = line.find('(') else {
        return Vec::new();
    };
    let bytes = line.as_bytes();
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut start = open + 1;
    let mut i = open;
    let push_arg = |slice: &str, args: &mut Vec<Arg>| {
        let t = slice.trim();
        if t.is_empty() {
            return;
        }
        if t.starts_with('\'') && t.len() >= 2 {
            let inner = t[1..t.rfind('\'').unwrap_or(1)].replace("''", "'");
            args.push(Arg::Str(inner));
        } else if let Ok(n) = t.parse::<f64>() {
            args.push(Arg::Num(n));
        } else {
            args.push(Arg::Other);
        }
    };
    while i < bytes.len() {
        let c = bytes[i] as char;
        if in_str {
            if c == '\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    i += 1; // escaped quote, stay in string
                } else {
                    in_str = false;
                }
            }
        } else {
            match c {
                '\'' => in_str = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        push_arg(&line[start..i], &mut args);
                        return args;
                    }
                }
                ',' if depth == 1 => {
                    push_arg(&line[start..i], &mut args);
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    args
}

fn arg_str(args: &[Arg], idx: usize) -> Option<String> {
    match args.get(idx) {
        Some(Arg::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn arg_num(args: &[Arg], idx: usize) -> Option<f64> {
    match args.get(idx) {
        Some(Arg::Num(n)) => Some(*n),
        _ => None,
    }
}

pub fn parse_ifc(bytes: &[u8]) -> Result<IfcReport> {
    let text = String::from_utf8_lossy(bytes);
    if !text.contains("ISO-10303-21") && !text.contains("FILE_SCHEMA") {
        bail!(
            "not an IFC file: no ISO-10303-21 / FILE_SCHEMA header found; \
             cad_inspect reads ASCII DXF, IFC, STL, OBJ and SVG"
        );
    }

    let mut report = IfcReport {
        format: "ifc",
        schema: None,
        project_name: None,
        file_name: None,
        total_instances: 0,
        elements: BTreeMap::new(),
        storeys: Vec::new(),
        type_counts: Vec::new(),
    };
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();

    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("FILE_SCHEMA") {
            // FILE_SCHEMA(('IFC4')) — first quoted string is the schema.
            if let Some(q) = rest.find('\'') {
                if let Some(end) = rest[q + 1..].find('\'') {
                    report.schema = Some(rest[q + 1..q + 1 + end].to_string());
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("FILE_NAME") {
            let args = step_args(rest);
            if let Some(name) = arg_str(&args, 0) {
                report.file_name = Some(truncate(&name, 200));
            }
            continue;
        }
        if !line.starts_with('#') {
            continue;
        }
        let Some(eq) = line.find('=') else { continue };
        let ty = line[eq + 1..]
            .trim_start()
            .split('(')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        if ty.is_empty() || !ty.starts_with("IFC") {
            continue;
        }
        report.total_instances += 1;
        *counts.entry(ty.clone()).or_insert(0) += 1;
        match ty.as_str() {
            "IFCPROJECT" => {
                let args = step_args(line);
                // (GlobalId, OwnerHistory, Name, ...)
                if let Some(name) = arg_str(&args, 2) {
                    report.project_name = Some(truncate(&name, 200));
                }
            }
            "IFCBUILDINGSTOREY" => {
                if report.storeys.len() < MAX_STOREYS {
                    let args = step_args(line);
                    // (..., Name@2, ..., Elevation@9)
                    report.storeys.push(StoreyInfo {
                        name: arg_str(&args, 2).unwrap_or_default(),
                        elevation: arg_num(&args, 9),
                    });
                }
            }
            _ => {}
        }
    }

    for key in TRACKED {
        if let Some(n) = counts.get(*key) {
            // Report with the canonical IFC spelling, not the uppercased key.
            let pretty = match *key {
                "IFCWALL" => "IfcWall",
                "IFCWALLSTANDARDCASE" => "IfcWallStandardCase",
                "IFCDOOR" => "IfcDoor",
                "IFCWINDOW" => "IfcWindow",
                "IFCSPACE" => "IfcSpace",
                "IFCSLAB" => "IfcSlab",
                "IFCBUILDINGSTOREY" => "IfcBuildingStorey",
                "IFCCOLUMN" => "IfcColumn",
                "IFCBEAM" => "IfcBeam",
                "IFCSTAIR" => "IfcStair",
                "IFCSTAIRFLIGHT" => "IfcStairFlight",
                "IFCROOF" => "IfcRoof",
                "IFCCURTAINWALL" => "IfcCurtainWall",
                "IFCRAILING" => "IfcRailing",
                "IFCFURNISHINGELEMENT" => "IfcFurnishingElement",
                "IFCBUILDINGELEMENTPROXY" => "IfcBuildingElementProxy",
                "IFCSITE" => "IfcSite",
                "IFCBUILDING" => "IfcBuilding",
                _ => key,
            };
            report.elements.insert(pretty.to_string(), *n);
        }
    }

    let mut all: Vec<(String, usize)> = counts.into_iter().collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    all.truncate(MAX_TYPE_ROWS);
    report.type_counts = all;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "\
ISO-10303-21;
HEADER;
FILE_DESCRIPTION(('ViewDefinition [ReferenceView]'),'2;1');
FILE_NAME('house.ifc','2026-01-01T00:00:00',(''),(''),'','','');
FILE_SCHEMA(('IFC4'));
ENDSEC;
DATA;
#1=IFCPROJECT('0xYz',#2,'Sunset House',$,$,$,$,$,#9);
#10=IFCSITE('a',#2,'Site',$,$,#11,$,$,$,$,$,$,$,$);
#20=IFCBUILDING('b',#2,'Main',$,$,#21,$,$,$);
#30=IFCBUILDINGSTOREY('c',#2,'Ground Floor',$,$,#31,$,$,.ELEMENT.,0.);
#31=IFCBUILDINGSTOREY('d',#2,'First Floor',$,$,#32,$,$,.ELEMENT.,3.1);
#40=IFCWALL('e',#2,'Wall A',$,$,#41,$,$);
#41=IFCWALL('f',#2,'Wall B',$,$,#42,$,$);
#42=IFCWALLSTANDARDCASE('g',#2,'Wall C',$,$,#43,$,$);
#50=IFCDOOR('h',#2,'Door',$,$,#51,$,$,2.1,0.9);
#60=IFCWINDOW('i',#2,'Win',$,$,#61,$,$,1.2,1.5);
#70=IFCSPACE('j',#2,'Living',$,$,#71,$,$,.ELEMENT.,$);
#80=IFCSLAB('k',#2,'Slab',$,$,#81,$,$,.FLOOR.);
ENDSEC;
END-ISO-10303-21;
";

    #[test]
    fn parses_schema_project_counts_and_storeys() {
        let r = parse_ifc(FIXTURE.as_bytes()).unwrap();
        assert_eq!(r.schema.as_deref(), Some("IFC4"));
        assert_eq!(r.project_name.as_deref(), Some("Sunset House"));
        assert_eq!(r.file_name.as_deref(), Some("house.ifc"));
        assert_eq!(r.elements.get("IfcWall"), Some(&2));
        assert_eq!(r.elements.get("IfcWallStandardCase"), Some(&1));
        assert_eq!(r.elements.get("IfcDoor"), Some(&1));
        assert_eq!(r.elements.get("IfcWindow"), Some(&1));
        assert_eq!(r.elements.get("IfcSpace"), Some(&1));
        assert_eq!(r.storeys.len(), 2);
        assert_eq!(r.storeys[0].name, "Ground Floor");
        assert_eq!(r.storeys[0].elevation, Some(0.0));
        assert_eq!(r.storeys[1].elevation, Some(3.1));
        assert_eq!(r.total_instances, 12);
    }

    #[test]
    fn rejects_non_ifc() {
        assert!(parse_ifc(b"0\nSECTION\n").is_err());
    }

    #[test]
    fn step_args_handles_quoted_commas_and_nesting() {
        let args = step_args("#1=IFCX('a,b',#2,'it''s',(1.,2.),$,.ENUM.,3.5);");
        assert_eq!(args[0], Arg::Str("a,b".into()));
        assert_eq!(args[2], Arg::Str("it's".into()));
        assert_eq!(args[6], Arg::Num(3.5));
    }
}
