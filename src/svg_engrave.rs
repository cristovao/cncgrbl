//! Extrai traços e fills do SVG e mapeia cor → potência de laser.

use std::f32::consts::PI;

/// Fração do viewBox para espaçamento de hachura (~0,4 mm no material
/// quando o SVG ocupa ~20 mm). Valor fixo antigo (1.2) gerava hachura
/// ultramicroscópica e centenas de G0/G1 — o GRBL acabava em error:20.
const FILL_HATCH_VIEW_FRACTION: f32 = 0.02;

#[derive(Clone, Debug)]
pub struct SvgStroke {
    /// Pontos em coordenadas do viewBox do SVG.
    pub points: Vec<(f32, f32)>,
    /// Cor do traço / preenchimento.
    pub color: (u8, u8, u8),
    /// Multiplicador de potência (ex.: fill-opacity).
    pub opacity: f32,
}

#[derive(Clone, Debug)]
pub struct SvgDrawing {
    pub view_min: (f32, f32),
    pub view_size: (f32, f32),
    pub strokes: Vec<SvgStroke>,
}

#[derive(Debug)]
pub enum SvgEngraveError {
    Empty,
    Parse(String),
    NoStrokes,
}

impl std::fmt::Display for SvgEngraveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SvgEngraveError::Empty => write!(f, "SVG vazio"),
            SvgEngraveError::Parse(msg) => write!(f, "SVG inválido: {msg}"),
            SvgEngraveError::NoStrokes => write!(f, "Nenhum traço encontrado no SVG"),
        }
    }
}

/// Preto → 100% do limite; branco → 0%. Usa luminância relativa × opacity.
/// Traços com opacidade > 0 recebem no mínimo ~12% do limite pedido, para
/// fills claros (ex.: fill-opacity 0.35) ainda marcarem o material.
pub fn color_to_power_pct_with_opacity(
    color: (u8, u8, u8),
    opacity: f32,
    max_power_pct: f32,
) -> f32 {
    let r = color.0 as f32 / 255.0;
    let g = color.1 as f32 / 255.0;
    let b = color.2 as f32 / 255.0;
    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let opacity = opacity.clamp(0.0, 1.0);
    let intensity = (1.0 - lum).clamp(0.0, 1.0) * opacity;
    let max_p = max_power_pct.clamp(0.0, 100.0);
    let mut pct = (intensity * max_p).clamp(0.0, 100.0);
    if opacity > 0.05 && intensity > 0.02 {
        pct = pct.max(max_p * 0.12);
    }
    pct
}

pub fn parse_svg_drawing(svg: &str) -> Result<SvgDrawing, SvgEngraveError> {
    if svg.trim().is_empty() {
        return Err(SvgEngraveError::Empty);
    }
    let doc = roxmltree::Document::parse(svg)
        .map_err(|e| SvgEngraveError::Parse(e.to_string()))?;

    let root = doc.root_element();
    let (view_min, view_size) = parse_view_box(root);

    let hatch_spacing = (view_size.0.min(view_size.1) * FILL_HATCH_VIEW_FRACTION)
        .clamp(0.8, 12.0);

    let mut strokes = Vec::new();
    collect_element_strokes(root, &mut strokes, hatch_spacing);

    if strokes.is_empty() {
        return Err(SvgEngraveError::NoStrokes);
    }

    Ok(SvgDrawing {
        view_min,
        view_size,
        strokes,
    })
}

fn parse_view_box(root: roxmltree::Node<'_, '_>) -> ((f32, f32), (f32, f32)) {
    if let Some(vb) = root.attribute("viewBox") {
        let parts: Vec<f32> = vb
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect();
        if parts.len() == 4 {
            return (
                (parts[0], parts[1]),
                (parts[2].max(0.001), parts[3].max(0.001)),
            );
        }
    }
    let w = parse_length(root.attribute("width"))
        .unwrap_or(100.0)
        .max(0.001);
    let h = parse_length(root.attribute("height"))
        .unwrap_or(100.0)
        .max(0.001);
    ((0.0, 0.0), (w, h))
}

fn parse_length(raw: Option<&str>) -> Option<f32> {
    let raw = raw?;
    let trimmed = raw.trim().trim_end_matches("px").trim_end_matches("mm");
    trimmed.parse().ok()
}

fn push_stroke(
    out: &mut Vec<SvgStroke>,
    points: Vec<(f32, f32)>,
    color: (u8, u8, u8),
    opacity: f32,
) {
    if points.len() >= 2 {
        out.push(SvgStroke {
            points,
            color,
            opacity: opacity.clamp(0.0, 1.0),
        });
    }
}

fn collect_element_strokes(
    node: roxmltree::Node<'_, '_>,
    out: &mut Vec<SvgStroke>,
    hatch_spacing: f32,
) {
    if !node.is_element() {
        return;
    }

    let tag = node.tag_name().name().to_ascii_lowercase();
    let stroke = element_stroke_color(node);
    let fill = element_fill_color(node);
    let fill_opacity = element_opacity(node, "fill-opacity");
    let stroke_opacity = {
        let s = element_opacity(node, "stroke-opacity");
        let o = element_opacity(node, "opacity");
        if node.attribute("stroke-opacity").is_some()
            || node
                .attribute("style")
                .is_some_and(|st| style_prop(st, "stroke-opacity").is_some())
        {
            s
        } else {
            o
        }
    };

    match tag.as_str() {
        "path" => {
            if let Some(d) = node.attribute("d") {
                let polys = path_to_polylines(d);
                if let Some(color) = fill {
                    for pts in &polys {
                        if pts.len() >= 3 {
                            for hatch in hatch_polygon(pts, hatch_spacing) {
                                push_stroke(out, hatch, color, fill_opacity);
                            }
                        }
                    }
                }
                if let Some(color) = stroke {
                    for pts in polys {
                        push_stroke(out, pts, color, stroke_opacity);
                    }
                } else if fill.is_none() {
                    for pts in polys {
                        push_stroke(out, pts, (0, 0, 0), 1.0);
                    }
                }
            }
        }
        "line" => {
            if let Some(color) = stroke.or(fill) {
                let x1 = attr_f32(node, "x1").unwrap_or(0.0);
                let y1 = attr_f32(node, "y1").unwrap_or(0.0);
                let x2 = attr_f32(node, "x2").unwrap_or(0.0);
                let y2 = attr_f32(node, "y2").unwrap_or(0.0);
                push_stroke(out, vec![(x1, y1), (x2, y2)], color, stroke_opacity);
            }
        }
        "polyline" | "polygon" => {
            if let Some(points) = node.attribute("points") {
                let mut pts = parse_points_attr(points);
                if tag == "polygon" && pts.len() >= 2 {
                    let first = pts[0];
                    pts.push(first);
                }
                if let Some(color) = fill {
                    for hatch in hatch_polygon(&pts, hatch_spacing) {
                        push_stroke(out, hatch, color, fill_opacity);
                    }
                }
                if let Some(color) = stroke {
                    push_stroke(out, pts, color, stroke_opacity);
                }
            }
        }
        "rect" => {
            let x = attr_f32(node, "x").unwrap_or(0.0);
            let y = attr_f32(node, "y").unwrap_or(0.0);
            let w = attr_f32(node, "width").unwrap_or(0.0);
            let h = attr_f32(node, "height").unwrap_or(0.0);
            if w > 0.0 && h > 0.0 {
                if let Some(color) = fill {
                    for hatch in hatch_rect(x, y, w, h, hatch_spacing) {
                        push_stroke(out, hatch, color, fill_opacity);
                    }
                }
                if let Some(color) = stroke {
                    push_stroke(
                        out,
                        vec![
                            (x, y),
                            (x + w, y),
                            (x + w, y + h),
                            (x, y + h),
                            (x, y),
                        ],
                        color,
                        stroke_opacity,
                    );
                }
            }
        }
        "circle" => {
            let cx = attr_f32(node, "cx").unwrap_or(0.0);
            let cy = attr_f32(node, "cy").unwrap_or(0.0);
            let r = attr_f32(node, "r").unwrap_or(0.0);
            if r > 0.0 {
                if let Some(color) = fill {
                    for hatch in hatch_ellipse(cx, cy, r, r, hatch_spacing) {
                        push_stroke(out, hatch, color, fill_opacity);
                    }
                }
                if let Some(color) = stroke {
                    push_stroke(
                        out,
                        ellipse_points(cx, cy, r, r, 64),
                        color,
                        stroke_opacity,
                    );
                }
            }
        }
        "ellipse" => {
            let cx = attr_f32(node, "cx").unwrap_or(0.0);
            let cy = attr_f32(node, "cy").unwrap_or(0.0);
            let rx = attr_f32(node, "rx").unwrap_or(0.0);
            let ry = attr_f32(node, "ry").unwrap_or(0.0);
            if rx > 0.0 && ry > 0.0 {
                if let Some(color) = fill {
                    for hatch in hatch_ellipse(cx, cy, rx, ry, hatch_spacing) {
                        push_stroke(out, hatch, color, fill_opacity);
                    }
                }
                if let Some(color) = stroke {
                    push_stroke(
                        out,
                        ellipse_points(cx, cy, rx, ry, 64),
                        color,
                        stroke_opacity,
                    );
                }
            }
        }
        _ => {}
    }

    for child in node.children() {
        collect_element_strokes(child, out, hatch_spacing);
    }
}

fn element_stroke_color(node: roxmltree::Node<'_, '_>) -> Option<(u8, u8, u8)> {
    if let Some(stroke) = node.attribute("stroke")
        && stroke != "none"
    {
        return parse_css_color(stroke);
    }
    if let Some(style) = node.attribute("style")
        && let Some(stroke) = style_prop(style, "stroke")
        && stroke != "none"
    {
        return parse_css_color(stroke);
    }
    None
}

fn element_fill_color(node: roxmltree::Node<'_, '_>) -> Option<(u8, u8, u8)> {
    if let Some(fill) = node.attribute("fill") {
        if fill == "none" {
            return None;
        }
        return parse_css_color(fill);
    }
    if let Some(style) = node.attribute("style")
        && let Some(fill) = style_prop(style, "fill")
    {
        if fill == "none" {
            return None;
        }
        return parse_css_color(fill);
    }
    None
}

fn element_opacity(node: roxmltree::Node<'_, '_>, attr: &str) -> f32 {
    if let Some(v) = node.attribute(attr).and_then(|s| s.parse::<f32>().ok()) {
        return v.clamp(0.0, 1.0);
    }
    if let Some(style) = node.attribute("style")
        && let Some(v) = style_prop(style, attr).and_then(|s| s.parse::<f32>().ok())
    {
        return v.clamp(0.0, 1.0);
    }
    1.0
}

fn hatch_rect(x: f32, y: f32, w: f32, h: f32, spacing: f32) -> Vec<Vec<(f32, f32)>> {
    let mut lines = Vec::new();
    let spacing = spacing.max(0.2);
    let mut yy = y + spacing * 0.5;
    let mut ltr = true;
    while yy <= y + h {
        if ltr {
            lines.push(vec![(x, yy), (x + w, yy)]);
        } else {
            lines.push(vec![(x + w, yy), (x, yy)]);
        }
        ltr = !ltr;
        yy += spacing;
    }
    lines
}

fn hatch_ellipse(cx: f32, cy: f32, rx: f32, ry: f32, spacing: f32) -> Vec<Vec<(f32, f32)>> {
    let mut lines = Vec::new();
    let spacing = spacing.max(0.2);
    let mut y = cy - ry + spacing * 0.5;
    let mut ltr = true;
    while y <= cy + ry {
        let t = ((y - cy) / ry.max(0.001)).clamp(-1.0, 1.0);
        let half = rx * (1.0 - t * t).max(0.0).sqrt();
        if half > 0.05 {
            if ltr {
                lines.push(vec![(cx - half, y), (cx + half, y)]);
            } else {
                lines.push(vec![(cx + half, y), (cx - half, y)]);
            }
            ltr = !ltr;
        }
        y += spacing;
    }
    lines
}

fn hatch_polygon(pts: &[(f32, f32)], spacing: f32) -> Vec<Vec<(f32, f32)>> {
    if pts.len() < 3 {
        return Vec::new();
    }
    let mut ys: Vec<f32> = pts.iter().map(|p| p.1).collect();
    ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let y_min = ys[0];
    let y_max = *ys.last().unwrap();
    let spacing = spacing.max(0.2);

    let mut lines = Vec::new();
    let mut y = y_min + spacing * 0.5;
    let mut ltr = true;
    while y <= y_max {
        let mut xs = Vec::new();
        for i in 0..pts.len() {
            let (x1, y1) = pts[i];
            let (x2, y2) = pts[(i + 1) % pts.len()];
            if (y1 <= y && y2 > y) || (y2 <= y && y1 > y) {
                let t = (y - y1) / (y2 - y1);
                xs.push(x1 + t * (x2 - x1));
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mut i = 0;
        while i + 1 < xs.len() {
            let (a, b) = (xs[i], xs[i + 1]);
            if (b - a).abs() > 0.05 {
                if ltr {
                    lines.push(vec![(a, y), (b, y)]);
                } else {
                    lines.push(vec![(b, y), (a, y)]);
                }
                ltr = !ltr;
            }
            i += 2;
        }
        y += spacing;
    }
    lines
}

fn style_prop<'a>(style: &'a str, key: &str) -> Option<&'a str> {
    for part in style.split(';') {
        let mut kv = part.splitn(2, ':');
        let k = kv.next()?.trim();
        let v = kv.next()?.trim();
        if k.eq_ignore_ascii_case(key) {
            return Some(v);
        }
    }
    None
}

pub fn parse_css_color(raw: &str) -> Option<(u8, u8, u8)> {
    let s = raw.trim().to_ascii_lowercase();
    match s.as_str() {
        "black" => return Some((0, 0, 0)),
        "white" => return Some((255, 255, 255)),
        "red" => return Some((255, 0, 0)),
        "green" => return Some((0, 128, 0)),
        "blue" => return Some((0, 0, 255)),
        "yellow" => return Some((255, 255, 0)),
        "gray" | "grey" => return Some((128, 128, 128)),
        _ => {}
    }
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex_color(hex);
    }
    if let Some(inner) = s.strip_prefix("rgb(").and_then(|t| t.strip_suffix(')')) {
        let parts: Vec<f32> = inner
            .split(',')
            .filter_map(|p| p.trim().trim_end_matches('%').parse().ok())
            .collect();
        if parts.len() >= 3 {
            return Some((
                parts[0].clamp(0.0, 255.0) as u8,
                parts[1].clamp(0.0, 255.0) as u8,
                parts[2].clamp(0.0, 255.0) as u8,
            ));
        }
    }
    None
}

fn parse_hex_color(hex: &str) -> Option<(u8, u8, u8)> {
    let hex = hex.trim();
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1].repeat(2), 16).ok()?;
            let g = u8::from_str_radix(&hex[1..2].repeat(2), 16).ok()?;
            let b = u8::from_str_radix(&hex[2..3].repeat(2), 16).ok()?;
            Some((r, g, b))
        }
        6 | 8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some((r, g, b))
        }
        _ => None,
    }
}

fn attr_f32(node: roxmltree::Node<'_, '_>, name: &str) -> Option<f32> {
    node.attribute(name)?.parse().ok()
}

fn parse_points_attr(points: &str) -> Vec<(f32, f32)> {
    let nums: Vec<f32> = points
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    nums.chunks(2)
        .filter_map(|c| (c.len() == 2).then_some((c[0], c[1])))
        .collect()
}

fn ellipse_points(cx: f32, cy: f32, rx: f32, ry: f32, segments: usize) -> Vec<(f32, f32)> {
    let mut pts = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let t = PI * 2.0 * (i as f32) / (segments as f32);
        pts.push((cx + rx * t.cos(), cy + ry * t.sin()));
    }
    pts
}

fn path_to_polylines(d: &str) -> Vec<Vec<(f32, f32)>> {
    let tokens = tokenize_path(d);
    let mut polylines: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut current: Vec<(f32, f32)> = Vec::new();
    let mut i = 0;
    let mut pen = (0.0_f32, 0.0_f32);
    let mut start = (0.0_f32, 0.0_f32);
    let mut last_cmd = ' ';

    while i < tokens.len() {
        let cmd = if is_command(&tokens[i]) {
            let c = tokens[i].chars().next().unwrap();
            i += 1;
            c
        } else if last_cmd != ' ' {
            if last_cmd == 'M' {
                'L'
            } else if last_cmd == 'm' {
                'l'
            } else {
                last_cmd
            }
        } else {
            break;
        };
        last_cmd = cmd;

        match cmd {
            'M' | 'm' => {
                if current.len() >= 2 {
                    polylines.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
                let rel = cmd == 'm';
                let Some((x, y)) = read_pair(&tokens, &mut i) else {
                    break;
                };
                pen = if rel {
                    (pen.0 + x, pen.1 + y)
                } else {
                    (x, y)
                };
                start = pen;
                current.push(pen);
            }
            'L' | 'l' => {
                let rel = cmd == 'l';
                while i + 1 < tokens.len() && !is_command(&tokens[i]) {
                    let Some((x, y)) = read_pair(&tokens, &mut i) else {
                        break;
                    };
                    pen = if rel {
                        (pen.0 + x, pen.1 + y)
                    } else {
                        (x, y)
                    };
                    current.push(pen);
                }
            }
            'H' | 'h' => {
                let rel = cmd == 'h';
                while i < tokens.len() && !is_command(&tokens[i]) {
                    let Some(x) = read_num(&tokens, &mut i) else {
                        break;
                    };
                    pen.0 = if rel { pen.0 + x } else { x };
                    current.push(pen);
                }
            }
            'V' | 'v' => {
                let rel = cmd == 'v';
                while i < tokens.len() && !is_command(&tokens[i]) {
                    let Some(y) = read_num(&tokens, &mut i) else {
                        break;
                    };
                    pen.1 = if rel { pen.1 + y } else { y };
                    current.push(pen);
                }
            }
            'C' | 'c' => {
                let rel = cmd == 'c';
                while i + 5 < tokens.len() && !is_command(&tokens[i]) {
                    let Some((x1, y1)) = read_pair(&tokens, &mut i) else {
                        break;
                    };
                    let Some((x2, y2)) = read_pair(&tokens, &mut i) else {
                        break;
                    };
                    let Some((x, y)) = read_pair(&tokens, &mut i) else {
                        break;
                    };
                    let c1 = if rel {
                        (pen.0 + x1, pen.1 + y1)
                    } else {
                        (x1, y1)
                    };
                    let c2 = if rel {
                        (pen.0 + x2, pen.1 + y2)
                    } else {
                        (x2, y2)
                    };
                    let end = if rel {
                        (pen.0 + x, pen.1 + y)
                    } else {
                        (x, y)
                    };
                    sample_cubic(pen, c1, c2, end, 16, &mut current);
                    pen = end;
                }
            }
            'Q' | 'q' => {
                let rel = cmd == 'q';
                while i + 3 < tokens.len() && !is_command(&tokens[i]) {
                    let Some((x1, y1)) = read_pair(&tokens, &mut i) else {
                        break;
                    };
                    let Some((x, y)) = read_pair(&tokens, &mut i) else {
                        break;
                    };
                    let c1 = if rel {
                        (pen.0 + x1, pen.1 + y1)
                    } else {
                        (x1, y1)
                    };
                    let end = if rel {
                        (pen.0 + x, pen.1 + y)
                    } else {
                        (x, y)
                    };
                    let c1c = (
                        pen.0 + 2.0 / 3.0 * (c1.0 - pen.0),
                        pen.1 + 2.0 / 3.0 * (c1.1 - pen.1),
                    );
                    let c2c = (
                        end.0 + 2.0 / 3.0 * (c1.0 - end.0),
                        end.1 + 2.0 / 3.0 * (c1.1 - end.1),
                    );
                    sample_cubic(pen, c1c, c2c, end, 12, &mut current);
                    pen = end;
                }
            }
            'Z' | 'z' => {
                if (pen.0 - start.0).abs() > 1e-4 || (pen.1 - start.1).abs() > 1e-4 {
                    current.push(start);
                }
                pen = start;
                if current.len() >= 2 {
                    polylines.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
            }
            _ => {
                let _ = read_num(&tokens, &mut i);
            }
        }
    }

    if current.len() >= 2 {
        polylines.push(current);
    }
    polylines
}

fn tokenize_path(d: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut num = String::new();
    let flush_num = |num: &mut String, tokens: &mut Vec<String>| {
        if !num.is_empty() {
            tokens.push(std::mem::take(num));
        }
    };

    let chars: Vec<char> = d.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_alphabetic() {
            flush_num(&mut num, &mut tokens);
            tokens.push(c.to_string());
            i += 1;
        } else if c.is_ascii_digit() || c == '.' || c == '+' || c == '-' {
            if !num.is_empty() && (c == '+' || c == '-') {
                flush_num(&mut num, &mut tokens);
            }
            if c == '.' && num.contains('.') {
                flush_num(&mut num, &mut tokens);
            }
            num.push(c);
            i += 1;
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                num.push(chars[i]);
                i += 1;
                if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
                    num.push(chars[i]);
                    i += 1;
                }
            }
        } else {
            flush_num(&mut num, &mut tokens);
            i += 1;
        }
    }
    flush_num(&mut num, &mut tokens);
    tokens
}

fn is_command(tok: &str) -> bool {
    tok.len() == 1 && tok.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
}

fn read_num(tokens: &[String], i: &mut usize) -> Option<f32> {
    if *i >= tokens.len() || is_command(&tokens[*i]) {
        return None;
    }
    let v = tokens[*i].parse().ok()?;
    *i += 1;
    Some(v)
}

fn read_pair(tokens: &[String], i: &mut usize) -> Option<(f32, f32)> {
    let x = read_num(tokens, i)?;
    let y = read_num(tokens, i)?;
    Some((x, y))
}

fn sample_cubic(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    steps: usize,
    out: &mut Vec<(f32, f32)>,
) {
    for s in 1..=steps {
        let t = s as f32 / steps as f32;
        let u = 1.0 - t;
        let x = u * u * u * p0.0
            + 3.0 * u * u * t * p1.0
            + 3.0 * u * t * t * p2.0
            + t * t * t * p3.0;
        let y = u * u * u * p0.1
            + 3.0 * u * u * t * p1.1
            + 3.0 * u * t * t * p2.1
            + t * t * t * p3.1;
        out.push((x, y));
    }
}

/// Mapeia ponto do viewBox para mm na área colocada no grid.
pub fn svg_to_machine_mm(
    svg_pt: (f32, f32),
    view_min: (f32, f32),
    view_size: (f32, f32),
    origin_mm: (f32, f32),
    size_mm: (f32, f32),
) -> (f32, f32) {
    let nx = (svg_pt.0 - view_min.0) / view_size.0.max(0.001);
    let ny = (svg_pt.1 - view_min.1) / view_size.1.max(0.001);
    (
        origin_mm.0 + nx * size_mm.0,
        origin_mm.1 + ny * size_mm.1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_is_full_power() {
        assert!((color_to_power_pct_with_opacity((0, 0, 0), 1.0, 80.0) - 80.0).abs() < 0.1);
    }

    #[test]
    fn white_is_zero_power() {
        assert!(color_to_power_pct_with_opacity((255, 255, 255), 1.0, 80.0).abs() < 0.1);
    }

    #[test]
    fn parses_sample_with_circle_fill() {
        let svg = include_str!("../assets/sample.svg");
        let drawing = parse_svg_drawing(svg).unwrap();
        assert!(drawing.strokes.len() > 3);
        let has_fill_green = drawing.strokes.iter().any(|s| {
            s.color == (0x22, 0xc5, 0x5e) && s.opacity < 0.5 && s.points.len() == 2
        });
        assert!(has_fill_green, "círculo preenchido deve gerar hachura");
    }
}
