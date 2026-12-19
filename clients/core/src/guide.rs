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
    Stroke { points: Vec<[i32; 2]>, wide: bool },
    Label { rect: [i32; 4], text: String },
    Named { id: String, mark: Box<Mark>, keep: bool },
    Erase(String),
}

impl Mark {
    /// Display-only ink, including retained/named strokes.
    pub fn ink(&self) -> Option<(&[[i32; 2]], bool)> {
        match self {
            Self::Stroke { points, wide } => Some((points, *wide)),
            Self::Named { mark, .. } => mark.ink(),
            _ => None,
        }
    }

    /// A visual destination for the companion, never an input coordinate.
    pub fn anchor(&self) -> Option<[i32; 2]> {
        match self {
            Self::Clear | Self::Erase(_) => None,
            Self::Named { mark, .. } => mark.anchor(),
            Self::Rect([x, y, w, h]) | Self::Ellipse([x, y, w, h]) => {
                Some([x.saturating_add(w / 2), y.saturating_add(h / 2)])
            }
            Self::Arrow([_, _, x, y]) | Self::Line([_, _, x, y]) => Some([*x, *y]),
            Self::Stroke { points, .. } => points.last().copied(),
            Self::Label { rect: [x, y, _, _], .. } => Some([*x, *y]),
        }
    }
}

/// Return the arc-length prefix of a bounded ink path. Native clients can
/// reveal a drawing at constant speed without changing its final geometry.
pub fn ink_prefix(points: &[[i32; 2]], step: u32, steps: u32) -> Result<Vec<[i32; 2]>, String> {
    if !(2..=65).contains(&points.len())
        || points.iter().flatten().any(|v| !(-32768..=32768).contains(v))
        || steps == 0
        || step > steps
    {
        return Err("invalid Guide ink animation".into());
    }
    let length = |pair: &[[i32; 2]]| {
        f64::from(pair[1][0] - pair[0][0]).hypot(f64::from(pair[1][1] - pair[0][1]))
    };
    let total: f64 = points.windows(2).map(length).sum();
    if total == 0.0 {
        return Err("empty Guide ink animation".into());
    }
    if step == steps {
        return Ok(points.to_vec());
    }
    let mut remaining = total * f64::from(step) / f64::from(steps);
    let mut prefix = vec![points[0]];
    for pair in points.windows(2) {
        let distance = length(pair);
        if distance == 0.0 {
            continue;
        }
        if remaining >= distance {
            prefix.push(pair[1]);
            remaining -= distance;
        } else {
            let fraction = remaining / distance;
            let point = std::array::from_fn(|i| {
                (f64::from(pair[0][i]) + f64::from(pair[1][i] - pair[0][i]) * fraction).round() as i32
            });
            if prefix.last() != Some(&point) {
                prefix.push(point);
            }
            break;
        }
    }
    Ok(prefix)
}

fn valid_id(id: &str) -> bool {
    (1..=24).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

pub fn mark(line: &str, mapping: Option<Mapping>) -> Result<Option<Mark>, String> {
    let mut words = line.split_whitespace();
    if words.next() == Some("erase") {
        return match (words.next(), words.next()) {
            (Some(id), None) if id.strip_prefix('@').is_some_and(valid_id) => Ok(Some(Mark::Erase(id[1..].to_owned()))),
            _ => Err("invalid Guide erase id".into()),
        };
    }
    // The planner emits canonical options after geometry and quoted text.
    // Strip only complete trailing tokens, not words inside a JSON string.
    let mut base = line.trim();
    let mut keep = false;
    if let Some((rest, "keep")) = base.rsplit_once(char::is_whitespace) {
        keep = true;
        base = rest.trim_end();
    }
    let mut id = None;
    if let Some((rest, name)) = base.rsplit_once(char::is_whitespace).and_then(|(rest, token)| {
        token
            .strip_prefix('@')
            .filter(|name| valid_id(name))
            .map(|name| (rest, name))
    }) {
        id = Some(name.to_owned());
        base = rest.trim_end();
    }
    let Some(mark) = plain_mark(base, mapping)? else {
        return Ok(None);
    };
    if keep && id.is_none() || id.is_some() && matches!(mark, Mark::Clear) {
        return Err("Guide keep requires a named drawing".into());
    }
    Ok(Some(match id {
        Some(id) => Mark::Named {
            id,
            mark: Box::new(mark),
            keep,
        },
        None => mark,
    }))
}

fn plain_mark(line: &str, mapping: Option<Mapping>) -> Result<Option<Mark>, String> {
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
            | "stroke"
            | "pen"
            | "marker"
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
    if matches!(verb, "stroke" | "pen" | "marker") {
        return stroke(verb, words, m).map(Some);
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

// Ink is a display-only path. Relative pen/marker moves are mapped to
// absolute frame coordinates before scaling, never to cursor movement.
fn stroke(verb: &str, words: std::str::SplitWhitespace<'_>, m: Mapping) -> Result<Mark, String> {
    let max = if verb == "stroke" { 96 } else { 130 };
    let nums = words
        .take(max + 1)
        .map(|w| w.parse::<i64>().map_err(|_| "invalid ink coordinate"))
        .collect::<Result<Vec<_>, _>>()?;
    if nums.len() < 4 || nums.len() > max || nums.len() % 2 != 0 {
        return Err("invalid ink path length".into());
    }
    let [fw, fh] = m.frame.map(i64::from);
    let [left, top, width, height] = m.region;
    if fw <= 0 || fh <= 0 || !m.region.iter().all(|v| v.is_finite()) || width <= 0.0 || height <= 0.0 {
        return Err("invalid ink mapping".into());
    }
    let mut points = Vec::with_capacity(nums.len() / 2);
    let mut last = [0_i64, 0_i64];
    for (i, pair) in nums.chunks_exact(2).enumerate() {
        let [x, y] = [pair[0], pair[1]];
        last = if i == 0 || verb == "stroke" {
            [x, y]
        } else {
            [
                last[0].checked_add(x).ok_or("ink coordinate overflow")?,
                last[1].checked_add(y).ok_or("ink coordinate overflow")?,
            ]
        };
        if !(0..fw).contains(&last[0]) || !(0..fh).contains(&last[1]) {
            return Err("ink point outside frame".into());
        }
        let point = [
            (left + last[0] as f64 * width / fw as f64).round(),
            (top + last[1] as f64 * height / fh as f64).round(),
        ];
        if point.iter().any(|v| !v.is_finite() || v.abs() > 32768.0) {
            return Err("ink point exceeds desktop bounds".into());
        }
        let point = point.map(|v| v as i32);
        if points.last() != Some(&point) {
            points.push(point);
        }
    }
    if points.len() < 2 {
        return Err("empty ink path".into());
    }
    Ok(Mark::Stroke {
        points,
        wide: verb == "marker",
    })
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
    fn ink_reveals_by_distance_and_preserves_endpoints() {
        let points = [[0, 0], [10, 0], [10, 30]];
        assert_eq!(ink_prefix(&points, 0, 4).unwrap(), [[0, 0]]);
        assert_eq!(ink_prefix(&points, 1, 4).unwrap(), [[0, 0], [10, 0]]);
        assert_eq!(ink_prefix(&points, 2, 4).unwrap(), [[0, 0], [10, 0], [10, 10]]);
        assert_eq!(ink_prefix(&points, 4, 4).unwrap(), points);
        assert!(ink_prefix(&points, 5, 4).is_err());
        assert!(ink_prefix(&points, 0, 0).is_err());
        assert!(ink_prefix(&[[0, 0], [0, 0]], 1, 4).is_err());
        assert!(ink_prefix(&[[i32::MIN, 0], [0, 0]], 1, 4).is_err());
    }

    #[test]
    fn named_ink_retains_geometry_and_width() {
        let named = Mark::Named {
            id: "ink".into(),
            mark: Box::new(Mark::Stroke {
                points: vec![[10, 10], [20, 30]],
                wide: true,
            }),
            keep: true,
        };
        assert_eq!(named.ink(), Some((&[[10, 10], [20, 30]][..], true)));
        assert_eq!(named.anchor(), Some([20, 30]));
        assert!(Mark::Rect([0, 0, 10, 10]).ink().is_none());
    }

    #[test]
    fn named_marks_and_erase_are_bounded_and_read_only() {
        let m = Mapping {
            region: [0.0, 0.0, 100.0, 100.0],
            frame: [100, 100],
        };
        assert_eq!(
            mark("box 10 10 20 20 @target keep", Some(m)).unwrap(),
            Some(Mark::Named {
                id: "target".into(),
                mark: Box::new(Mark::Rect([10, 10, 20, 20])),
                keep: true,
            })
        );
        assert_eq!(mark("erase @target", None).unwrap(), Some(Mark::Erase("target".into())));
        assert!(mark("box 10 10 20 20 keep", Some(m)).is_err());
        assert!(mark("clear @target", None).is_err());
        assert!(mark("erase @invalid.id", None).is_err());
        assert!(mark("erase @target keep", None).is_err());
        assert!(matches!(
            mark(r#"label 10 10 "Keep @target""#, Some(m)).unwrap(),
            Some(Mark::Label { .. })
        ));
    }

    #[test]
    fn ink_maps_absolute_and_relative_paths_and_rejects_invalid_geometry() {
        let m = Mapping {
            region: [100.0, 50.0, 200.0, 100.0],
            frame: [100, 50],
        };
        let points = vec![[120, 70], [140, 80], [130, 90]];
        assert_eq!(
            mark("stroke 10 10 20 15 15 20", Some(m)).unwrap(),
            Some(Mark::Stroke {
                points: points.clone(),
                wide: false,
            })
        );
        assert_eq!(
            mark("marker 10 10 10 5 -5 5", Some(m)).unwrap(),
            Some(Mark::Stroke { points, wide: true })
        );
        for line in [
            "stroke 10 10 10 10",
            "stroke 10 10 100 15",
            "pen 10 10 -11 0",
            "pen 10 10 9223372036854775807 0",
            "marker 10 10 1",
            "stroke 10 10 20 20 color=red",
        ] {
            assert!(mark(line, Some(m)).is_err(), "{line}");
        }
        let oversized = format!("stroke {}", "10 10 ".repeat(49));
        assert!(mark(&oversized, Some(m)).is_err());
    }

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
