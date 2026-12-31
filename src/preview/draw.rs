use super::{FOOTER, HEADER, Line, PathPixels, Rgb, View};
use ab_glyph::{Font, FontVec, ScaleFont, point};
use anyhow::{Context, Result};
use tiny_skia::{
    Color, FillRule, FilterQuality, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap,
    PixmapPaint, Rect, Stroke, Transform,
};

const NAVY: Rgb = [16, 40, 64];
const MUTED: Rgb = [68, 91, 111];
const WHITE: Rgb = [255; 3];

fn load_font() -> Option<FontVec> {
    let custom = std::env::var("RAIL_PREVIEW_FONT").ok();
    custom
        .as_deref()
        .into_iter()
        .map(|path| (path, 0))
        .chain([
            ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
            ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 2),
            ("/System/Library/Fonts/PingFang.ttc", 0),
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
            ("C:/Windows/Fonts/msyh.ttc", 0),
            ("C:/Windows/Fonts/YuGothM.ttc", 0),
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
            ("/System/Library/Fonts/Helvetica.ttc", 0),
            ("C:/Windows/Fonts/arial.ttf", 0),
        ])
        .find_map(|(path, i)| FontVec::try_from_vec_and_index(std::fs::read(path).ok()?, i).ok())
}

struct Canvas {
    map: Pixmap,
    font: Option<FontVec>,
    scale: f32,
    transform: Transform,
}
fn brush(rgb: Rgb) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], 255);
    paint
}
impl Canvas {
    fn stroke(&mut self, path: &Path, width: f32, rgb: Rgb) {
        let pen = Stroke {
            width,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        self.map
            .stroke_path(path, &brush(rgb), &pen, self.transform, None);
    }
    fn fill(&mut self, path: &Path, rgb: Rgb) {
        self.map
            .fill_path(path, &brush(rgb), FillRule::Winding, self.transform, None);
    }
    fn pill(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, rgb: Rgb) {
        let mut b = PathBuilder::new();
        b.move_to(x + r, y);
        b.line_to(x + w - r, y);
        b.quad_to(x + w, y, x + w, y + r);
        b.line_to(x + w, y + h - r);
        b.quad_to(x + w, y + h, x + w - r, y + h);
        b.line_to(x + r, y + h);
        b.quad_to(x, y + h, x, y + h - r);
        b.line_to(x, y + r);
        b.quad_to(x, y, x + r, y);
        b.close();
        self.fill(&b.finish().unwrap(), rgb)
    }
    fn width(&self, value: &str, px: f32) -> f32 {
        if let Some(f) = &self.font {
            let face = f.as_scaled(f.pt_to_px_scale(px * 0.75).unwrap_or(px.into()));
            value
                .chars()
                .map(|c| face.h_advance(face.glyph_id(c)))
                .sum()
        } else {
            value.chars().count() as f32 * px * 0.82
        }
    }
    fn fit(&self, value: &str, px: f32, limit: f32) -> String {
        let mut s = value.chars().take(80).collect::<String>();
        if self.width(&s, px) <= limit {
            return s;
        }
        while !s.is_empty() && self.width(&s, px) + px > limit {
            s.pop();
        }
        s.push('…');
        s
    }
    fn label(&mut self, x: f32, center: f32, value: &str, px: f32, rgb: Rgb) {
        let mut pen = x * self.scale;
        let size = px * self.scale;
        let center = center * self.scale;
        let w = self.map.width() as i32;
        let h = self.map.height() as i32;
        let pixels = self.map.data_mut();
        let mut put = |x: i32, y: i32, a: f32| {
            if x >= 0 && y >= 0 && x < w && y < h {
                let i = ((y * w + x) * 4) as usize;
                for j in 0..3 {
                    pixels[i + j] =
                        (f32::from(pixels[i + j]) * (1. - a) + f32::from(rgb[j]) * a).round() as u8;
                }
            }
        };
        if let Some(f) = &self.font {
            let face = f.as_scaled(f.pt_to_px_scale(size * 0.75).unwrap_or(size.into()));
            let baseline = center + (face.ascent() + face.descent()) / 2.;
            for c in value.chars() {
                let mut glyph = face.scaled_glyph(c);
                glyph.position = point(pen, baseline);
                pen += face.h_advance(glyph.id);
                if let Some(outline) = face.outline_glyph(glyph) {
                    let origin = outline.px_bounds().min;
                    outline.draw(|x, y, a| {
                        put(origin.x as i32 + x as i32, origin.y as i32 + y as i32, a)
                    });
                }
            }
        } else {
            use font8x8::UnicodeFonts;
            let dim = (size * 0.8).round().max(8.) as i32;
            for c in value.chars() {
                if let Some(bits) = font8x8::BASIC_FONTS.get(c) {
                    for y in 0..dim {
                        for x in 0..dim {
                            if bits[(8 * y / dim) as usize] & (1 << (8 * x / dim)) != 0 {
                                put(pen as i32 + x, center as i32 - dim / 2 + y, 1.)
                            }
                        }
                    }
                }
                pen += size * 0.82;
            }
        }
    }
    fn right(&mut self, x: f32, y: f32, s: &str, px: f32, rgb: Rgb) {
        self.label(x - self.width(s, px), y, s, px, rgb)
    }
}

pub(super) fn paint(
    view: &View,
    paths: &[PathPixels],
    lines: &[Line<'_>],
    base: Pixmap,
    metres: f64,
) -> Result<Pixmap> {
    let w = view.w as f32;
    let h = view.h as f32;
    let top = HEADER as f32;
    let sx = view.output.0 as f32 / w;
    let sy = view.output.1 as f32 / (top + h + FOOTER as f32);
    let transform = Transform::from_scale(sx, sy);
    let mut map = Pixmap::new(view.output.0, view.output.1).context("Invalid image size")?;
    map.fill(Color::WHITE);
    map.draw_pixmap(
        0,
        HEADER,
        base.as_ref(),
        &PixmapPaint {
            opacity: 0.78,
            quality: FilterQuality::Bicubic,
            ..Default::default()
        },
        transform,
        None,
    );
    drop(base);
    let mut c = Canvas {
        map,
        font: load_font(),
        scale: sx,
        transform,
    };
    let mut names = [
        lines[0].name.split(" → ").next().unwrap(),
        lines.last().unwrap().name.rsplit(" → ").next().unwrap(),
    ];
    let supported = |s: &str| {
        s.chars().all(|ch| {
            c.font
                .as_ref()
                .map_or(ch.is_ascii(), |f| f.glyph_id(ch).0 != 0)
        })
    };
    let cjk = supported("轨道行程起终预览");
    if !names.iter().all(|s| supported(s)) {
        eprintln!("Missing map label glyphs. Set RAIL_PREVIEW_FONT to a suitable TTF, OTF or TTC.");
        names = ["", ""];
    }
    let title = if names[0] != names[1] {
        names.join(if supported("→") { " → " } else { " - " })
    } else if !names[0].is_empty() {
        names[0].to_owned()
    } else if cjk {
        "轨道行程".into()
    } else {
        "Rail journey".into()
    };
    let km = format!("{:.2} km", metres / 1000.);
    let size = if w < 650. { 21. } else { 28. };
    let pad = 24.;
    let title = c.fit(&title, size, w - c.width(&km, size) - 110.);
    c.pill(pad, 22., 6., 60., 3., lines[0].rgb);
    c.label(47., 36., &title, size, NAVY);
    c.label(
        47.,
        73.,
        if cjk { "轨迹预览" } else { "Route preview" },
        16.,
        MUTED,
    );
    c.right(w - pad, 36., &km, size, NAVY);
    c.right(w - pad, 73., "Rail Explorer", 16., MUTED);

    let mut segments = Vec::new();
    for (points, line) in paths.iter().zip(lines) {
        let mut path = PathBuilder::new();
        path.move_to(points[0].0, points[0].1);
        for &(x, y) in &points[1..] {
            path.line_to(x, y);
        }
        if let Some(path) = path.finish() {
            segments.push((path, line.rgb));
        }
    }
    for (pass, width) in [11., 7., 5.].into_iter().enumerate() {
        for (path, rgb) in &segments {
            c.stroke(
                path,
                width,
                match pass {
                    0 => WHITE,
                    1 => rgb.map(|v| (u16::from(v) * 2 / 3) as u8),
                    _ => *rgb,
                },
            );
        }
    }
    let ends = [paths[0][0], *paths.last().unwrap().last().unwrap()];
    let labels = if cjk {
        ["起", "终"]
    } else {
        ["Start", "End"]
    };
    for (i, (x, y)) in ends.into_iter().enumerate() {
        let near = (ends[0].0 - ends[1].0).abs() < w * 0.55 && (ends[0].1 - ends[1].1).abs() < 105.;
        let below = if near { i == 1 } else { y > top + h / 2. };
        let cy = (y + if below { 44. } else { -44. }).clamp(top + 23., top + h - 23.);
        let label = labels[i];
        let text = c.fit(names[i], 19., (w * 0.45 - 70.).min(300.));
        let width = 24.
            + c.width(label, 15.)
            + if text.is_empty() {
                0.
            } else {
                11. + c.width(&text, 19.)
            };
        let left = (x - width / 2.).clamp(6., w - width - 6.);
        let mut bar = PathBuilder::new();
        bar.move_to(x, y);
        bar.line_to(x, cy);
        c.stroke(&bar.finish().unwrap(), 3., NAVY);
        c.pill(left, cy - 20., width, 40., 8., NAVY);
        c.label(left + 12., cy, label, 15., [182, 214, 237]);
        c.right(left + width - 12., cy, &text, 19., WHITE);
    }
    for (i, (x, y)) in ends.into_iter().enumerate() {
        let rgb = if i == 0 {
            lines[0].rgb
        } else {
            lines.last().unwrap().rgb
        };
        for (radius, colour) in [(11., NAVY), (8.5, WHITE), (5.5, rgb)] {
            c.fill(&PathBuilder::from_circle(x, y, radius).unwrap(), colour);
        }
    }
    let mpp = 40_075_016.686
        / view.world
        / (std::f64::consts::PI * (1. - 2. * (view.y as f64 + f64::from(h / 2.)) / view.world))
            .cosh();
    let max = if w < 680. { 75. } else { 130. };
    let power = 10_f64.powf((max * mpp).log10().floor());
    let step = [5., 2., 1.]
        .into_iter()
        .map(|n| n * power)
        .find(|&s| s <= max * mpp)
        .unwrap_or(power);
    let dist = if step >= 1000. {
        format!("{} km", step / 1000.)
    } else {
        format!("{step} m")
    };
    let y = top + h + 24.;
    let length = (step / mpp) as f32;
    for (x, dy, width, height) in [
        (pad, 2., length, 2.),
        (pad, -3., 2., 6.),
        (pad + length - 2., -3., 2., 6.),
    ] {
        c.map.fill_rect(
            Rect::from_xywh(x, y + dy, width, height).unwrap(),
            &brush(NAVY),
            c.transform,
            None,
        );
    }
    c.label(pad + length + 9., y, &dist, 13., NAVY);
    let credit = if c.font.is_none() {
        "(c) OpenStreetMap contributors"
    } else if w >= 760. {
        "© OpenStreetMap contributors  ·  openstreetmap.org/copyright"
    } else {
        "© OpenStreetMap contributors"
    };
    let fsize = if w < 620. { 11. } else { 14. };
    c.right(w - pad, y, credit, fsize, MUTED);
    Ok(c.map)
}
