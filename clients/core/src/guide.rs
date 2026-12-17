//! Bounded legacy Guide marks. Coordinates are captured-frame pixels, never
//! executable input. Only the native desktop opts in to showing these marks.

use crate::plan::Mapping;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mark {
    Clear,
    Rect([i32; 4]),
    Ellipse([i32; 4]),
    Arrow([i32; 4]),
}

pub fn mark(line: &str, mapping: Option<Mapping>) -> Result<Option<Mark>, String> {
    let mut words = line.split_whitespace();
    let verb = words.next().unwrap_or_default();
    if !matches!(verb, "highlight" | "circle" | "arrow" | "clear") {
        return Ok(None);
    }
    if verb == "clear" {
        return if words.next().is_none() {
            Ok(Some(Mark::Clear))
        } else {
            Err("invalid guide clear".into())
        };
    }
    let m = mapping.ok_or("no_frame_mapping")?;
    let nums = words
        .map(|w| w.parse::<i64>().map_err(|_| "invalid guide coordinate".to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let [fw, fh] = m.frame.map(i64::from);
    if fw <= 0 || fh <= 0 || nums.iter().any(|v| !(-8192..=8192).contains(v)) {
        return Err("invalid guide frame or coordinates".into());
    }
    let (x1, y1, x2, y2) = match (verb, nums.as_slice()) {
        ("highlight", [x, y, w, h]) if *w > 0 && *h > 0 => (*x, *y, x + w, y + h),
        ("circle", [x, y, r]) if *r > 0 => (x - r, y - r, x + r, y + r),
        ("arrow", [x, y, to_x, to_y])
            if (0..fw).contains(x) && (0..fh).contains(y) && (0..fw).contains(to_x) && (0..fh).contains(to_y) =>
        {
            (
                (to_x - 12).max(0),
                (to_y - 12).max(0),
                (to_x + 13).min(fw),
                (to_y + 13).min(fh),
            )
        }
        _ => return Err("unsupported guide geometry".into()),
    };
    if x1 < 0 || y1 < 0 || x2 > fw || y2 > fh || x2 <= x1 || y2 <= y1 {
        return Err("guide mark outside frame".into());
    }
    let [left, top, width, height] = m.region;
    if !m.region.iter().all(|v| v.is_finite()) || width <= 0.0 || height <= 0.0 {
        return Err("invalid guide mapping".into());
    }
    let sx = width / fw as f64;
    let sy = height / fh as f64;
    let rect = [
        (left + x1 as f64 * sx).floor(),
        (top + y1 as f64 * sy).floor(),
        ((x2 - x1) as f64 * sx).ceil(),
        ((y2 - y1) as f64 * sy).ceil(),
    ];
    if rect.iter().any(|v| !v.is_finite() || *v < -32768.0 || *v > 32768.0) {
        return Err("guide mark exceeds desktop bounds".into());
    }
    let rect = rect.map(|v| v as i32);
    if verb == "circle" {
        return Ok(Some(Mark::Ellipse(rect)));
    }
    if verb == "arrow" {
        let [x, y, to_x, to_y] = nums.as_slice() else {
            return Err("invalid arrow".into());
        };
        let points = [
            (left + *x as f64 * sx).round(),
            (top + *y as f64 * sy).round(),
            (left + *to_x as f64 * sx).round(),
            (top + *to_y as f64 * sy).round(),
        ];
        if points.iter().any(|v| !v.is_finite() || *v < -32768.0 || *v > 32768.0) {
            return Err("guide arrow exceeds desktop bounds".into());
        }
        let points = points.map(|v| v as i32);
        if points[0..2] == points[2..4] {
            return Err("guide arrow has no length".into());
        }
        return Ok(Some(Mark::Arrow(points)));
    }
    Ok(Some(Mark::Rect(rect)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_map_frame_pixels_without_posting_input() {
        let m = Mapping {
            region: [0.0, 0.0, 2000.0, 1000.0],
            frame: [1000, 500],
        };
        assert_eq!(
            mark("highlight 10 20 30 40", Some(m)).unwrap(),
            Some(Mark::Rect([20, 40, 60, 80]))
        );
        assert_eq!(
            mark("circle 40 40 10", Some(m)).unwrap(),
            Some(Mark::Ellipse([60, 60, 40, 40]))
        );
        assert_eq!(
            mark("arrow 10 20 30 40", Some(m)).unwrap(),
            Some(Mark::Arrow([20, 40, 60, 80]))
        );
        assert!(mark("arrow 10 20 10 20", Some(m)).is_err());
        assert_eq!(mark("clear", None).unwrap(), Some(Mark::Clear));
        assert_eq!(mark("click 10 20", Some(m)).unwrap(), None);
        for bad in [
            "highlight -1 0 10 20",
            "circle 1 1 5",
            "arrow 0 0 1000 2",
            "highlight 1 2 3 4 text",
        ] {
            assert!(mark(bad, Some(m)).is_err());
        }
        assert!(mark("circle 40 40 10", None).is_err());
    }
}
