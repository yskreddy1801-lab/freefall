//! Bounded legacy Guide marks. Coordinates are captured-frame pixels, never
//! executable input. Only the native desktop opts in to showing these marks.

use crate::plan::Mapping;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mark {
    Clear,
    Rect([i32; 4]),
    Ellipse([i32; 4]),
    Arrow([i32; 4]),
    Line([i32; 4]),
    Label { rect: [i32; 4], text: String },
}

impl Mark {
    /// A visual destination for the companion, never an input coordinate.
    pub fn anchor(&self) -> Option<[i32; 2]> {
        match self {
            Self::Clear => None,
            Self::Rect([x, y, w, h]) | Self::Ellipse([x, y, w, h]) => {
                Some([x.saturating_add(w / 2), y.saturating_add(h / 2)])
            }
            Self::Arrow([_, _, x, y]) | Self::Line([_, _, x, y]) => Some([*x, *y]),
            Self::Label { rect: [x, y, _, _], .. } => Some([*x, *y]),
        }
    }
}

pub fn mark(line: &str, mapping: Option<Mapping>) -> Result<Option<Mark>, String> {
    let mut words = line.split_whitespace();
    let verb = words.next().unwrap_or_default();
    if !matches!(
        verb,
        "highlight"
            | "box"
            | "circle"
            | "ellipse"
            | "arrow"
            | "line"
            | "clear"
            | "label"
            | "card"
            | "text"
            | "step"
            | "point"
    ) {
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
    if matches!(verb, "label" | "card" | "text" | "step" | "point") {
        return annotation(verb, words, m).map(Some);
    }
    let nums = words
        .map(|w| w.parse::<i64>().map_err(|_| "invalid guide coordinate".to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let [fw, fh] = m.frame.map(i64::from);
    if fw <= 0 || fh <= 0 || nums.iter().any(|v| !(-8192..=8192).contains(v)) {
        return Err("invalid guide frame or coordinates".into());
    }
    let (x1, y1, x2, y2) = match (verb, nums.as_slice()) {
        ("highlight" | "box" | "ellipse", [x, y, w, h]) if *w > 0 && *h > 0 => (*x, *y, x + w, y + h),
        ("circle", [x, y, r]) if *r > 0 => (x - r, y - r, x + r, y + r),
        ("arrow" | "line", [x, y, to_x, to_y])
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
    if matches!(verb, "circle" | "ellipse") {
        return Ok(Some(Mark::Ellipse(rect)));
    }
    if matches!(verb, "arrow" | "line") {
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
        return Ok(Some(if verb == "arrow" {
            Mark::Arrow(points)
        } else {
            Mark::Line(points)
        }));
    }
    Ok(Some(Mark::Rect(rect)))
}

// Text is inert, bounded and rendered with a local attribution label. The
// planner additionally rejects credential-soliciting annotation content.
fn annotation(verb: &str, mut words: std::str::SplitWhitespace<'_>, m: Mapping) -> Result<Mark, String> {
    let mut number = || {
        words
            .next()
            .ok_or("missing guide coordinate")?
            .parse::<i32>()
            .map_err(|_| "invalid guide coordinate")
    };
    let step = if verb == "step" {
        let n = number()?;
        if !(1..=99).contains(&n) {
            return Err("invalid step number".into());
        }
        Some(n)
    } else {
        None
    };
    let x = number()?;
    let y = number()?;
    let [fw, fh] = m.frame.map(i64::from);
    let [left, top, width, height] = m.region;
    if fw <= 0
        || fh <= 0
        || !(0..fw).contains(&i64::from(x))
        || !(0..fh).contains(&i64::from(y))
        || !m.region.iter().all(|v| v.is_finite())
        || width < 1.0
        || height < 1.0
    {
        return Err("invalid annotation mapping".into());
    }
    let rest = words.collect::<Vec<_>>().join(" ");
    let label = if rest.is_empty() && (step.is_some() || verb == "point") {
        String::new()
    } else {
        serde_json::from_str::<String>(&rest).map_err(|_| "invalid annotation text")?
    };
    if label.chars().count() > 300
        || label.chars().any(|c| c.is_control() && c != '\n' && c != '\t')
        || label.contains('\u{202e}')
        || (label.trim().is_empty() && step.is_none() && verb != "point")
    {
        return Err("invalid annotation text".into());
    }
    let text = match step {
        Some(n) => format!("{n}. {label}"),
        None if verb == "point" && label.is_empty() => "Look here".into(),
        None => label,
    };
    let w = (if verb == "card" { 340.0_f64 } else { 240.0_f64 }).min(width);
    let h = (if verb == "card" { 100.0_f64 } else { 60.0_f64 }).min(height);
    let px = (left + f64::from(x) * width / fw as f64).clamp(left, left + width - w);
    let py = (top + f64::from(y) * height / fh as f64).clamp(top, top + height - h);
    let rect = [px.round(), py.round(), w.floor(), h.floor()];
    if rect.iter().any(|v| !v.is_finite() || v.abs() > 32768.0) {
        return Err("annotation exceeds desktop bounds".into());
    }
    Ok(Mark::Label {
        rect: rect.map(|v| v as i32),
        text,
    })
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
        assert_eq!(
            mark("ellipse 10 20 30 40", Some(m)).unwrap(),
            Some(Mark::Ellipse([20, 40, 60, 80]))
        );
        assert_eq!(
            mark("line 10 20 30 40", Some(m)).unwrap(),
            Some(Mark::Line([20, 40, 60, 80]))
        );
        assert_eq!(
            mark("step 2 10 20 \"Open settings\"", Some(m)).unwrap(),
            Some(Mark::Label {
                rect: [20, 40, 240, 60],
                text: "2. Open settings".into(),
            })
        );
        assert!(mark("label 1000 20 \"outside\"", Some(m)).is_err());
        assert!(mark("step 100 10 20", Some(m)).is_err());
    }
}
