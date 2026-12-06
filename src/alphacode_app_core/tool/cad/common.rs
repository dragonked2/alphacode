//! Shared types for the CAD parsers.
//!
//! Every parser in this family treats the input file as untrusted data: it
//! only reads numbers and strings out of it, never follows references to
//! other files, and never executes anything the file contains.

use serde::Serialize;

/// Axis-aligned 3D bounding box accumulated from geometry points.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Bounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Bounds {
    pub fn new() -> Self {
        Self {
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        }
    }

    pub fn push(&mut self, x: f64, y: f64, z: f64) {
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            return;
        }
        self.min[0] = self.min[0].min(x);
        self.min[1] = self.min[1].min(y);
        self.min[2] = self.min[2].min(z);
        self.max[0] = self.max[0].max(x);
        self.max[1] = self.max[1].max(y);
        self.max[2] = self.max[2].max(z);
    }

    pub fn push_radius(&mut self, x: f64, y: f64, z: f64, r: f64) {
        self.push(x - r, y - r, z);
        self.push(x + r, y + r, z);
    }

    pub fn is_empty(&self) -> bool {
        !self.min[0].is_finite()
    }

    /// `[width, depth, height]` once at least one point was seen.
    pub fn size(&self) -> Option<[f64; 3]> {
        if self.is_empty() {
            None
        } else {
            Some([
                self.max[0] - self.min[0],
                self.max[1] - self.min[1],
                self.max[2] - self.min[2],
            ])
        }
    }
}

impl Default for Bounds {
    fn default() -> Self {
        Self::new()
    }
}

/// Format a coordinate the way DXF expects: plain decimal, no trailing
/// zeros, no exponent for ordinary drafting magnitudes.
pub fn fmt_num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.6}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        if s.is_empty() || s == "-0" {
            "0".to_string()
        } else {
            s.to_string()
        }
    }
}

/// Truncate a string for inclusion in a report, on a char boundary.
pub fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push_str("...");
    out
}
