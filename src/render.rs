use std::collections::HashMap;

use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

use crate::config::Rgba;

/// Line height multiplier used for every text buffer.
pub const LINE_HEIGHT_SCALE: f32 = 1.35;

type TextKey = (String, u16, u32, bool);

struct CachedText {
    buffer: Buffer,
    width: f32,
}

/// True for glyphs in Unicode private-use areas, where Nerd Font icons live.
pub fn is_icon_char(c: char) -> bool {
    matches!(
        c as u32,
        0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD
    )
}

/// Split `text` into consecutive (slice, is_icon) segments.
pub fn split_icon_segments(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut cur: Option<bool> = None;
    for (i, ch) in text.char_indices() {
        let icon = is_icon_char(ch);
        match cur {
            None => {
                cur = Some(icon);
                start = i;
            }
            Some(k) if k != icon => {
                out.push((&text[start..i], k));
                start = i;
                cur = Some(icon);
            }
            _ => {}
        }
    }
    if let Some(k) = cur {
        out.push((&text[start..], k));
    }
    out
}

/// CPU renderer: draws shapes with tiny-skia and text with cosmic-text into a
/// single RGBA pixmap, which is then copied into the wl_shm buffer.
///
/// Shaped text buffers are cached by (text, weight, size) so that a redraw only
/// re-shapes the widgets whose text actually changed.
/// Rasterize a shaped cosmic-text buffer into `pixmap` at integer offset
/// (`ox`, `oy`), using premultiplied source-over blending and `color` alpha.
fn draw_buffer_to_pixmap(
    pixmap: &mut Pixmap,
    font_system: &mut FontSystem,
    swash: &mut SwashCache,
    buffer: &mut Buffer,
    ox: i32,
    oy: i32,
    color: Rgba,
) {
    let text_color = cosmic_text::Color::rgba(color.r, color.g, color.b, 255);
    let global_alpha = color.a as u32;
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();
    buffer.draw(
        font_system,
        swash,
        text_color,
        |gx, gy, _gw, _gh, px_color| {
            let (sr, sg, sb, coverage) = px_color.as_rgba_tuple();
            if coverage == 0 {
                return;
            }
            let px = ox + gx;
            let py = oy + gy;
            if px < 0 || py < 0 || px >= pw || py >= ph {
                return;
            }
            // Final source alpha: glyph coverage modulated by color alpha.
            let sa = (coverage as u32 * global_alpha + 127) / 255;
            if sa == 0 {
                return;
            }
            let inv = 255 - sa;
            let idx = ((py * pw + px) * 4) as usize;
            let dr = data[idx] as u32;
            let dg = data[idx + 1] as u32;
            let db = data[idx + 2] as u32;
            let da = data[idx + 3] as u32;
            // Premultiplied source-over blend.
            data[idx] = ((sr as u32 * sa + dr * inv + 127) / 255) as u8;
            data[idx + 1] = ((sg as u32 * sa + dg * inv + 127) / 255) as u8;
            data[idx + 2] = ((sb as u32 * sa + db * inv + 127) / 255) as u8;
            data[idx + 3] = ((sa * 255 + da * inv + 127) / 255) as u8;
        },
    );
}

pub struct Renderer {
    font_system: FontSystem,
    swash: SwashCache,
    pixmap: Pixmap,
    /// Logical (full-surface) coordinates of the pixmap's top-left corner.
    /// Non-zero when rendering a clipped UI region, so drawing code keeps
    /// using full-screen coordinates and tiny-skia/text clip to the region.
    origin_x: i32,
    origin_y: i32,
    family: String,
    icon_family: String,
    cache: HashMap<TextKey, CachedText>,
}

impl Renderer {
    /// `icon_family` is used for Nerd Font (private-use-area) glyphs; pass an
    /// empty string to use the text font for icons as well.
    pub fn new(family: &str, icon_family: &str) -> Self {
        let icon_family = if icon_family.trim().is_empty() {
            family
        } else {
            icon_family
        };
        Self {
            font_system: FontSystem::new(),
            swash: SwashCache::new(),
            pixmap: Pixmap::new(1, 1).expect("1x1 pixmap"),
            origin_x: 0,
            origin_y: 0,
            family: family.to_string(),
            icon_family: icon_family.to_string(),
            cache: HashMap::new(),
        }
    }

    /// Resize the pixmap to the bar surface and clear it to transparent.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.resize_region(width, height, 0, 0, None);
    }

    /// Resize the pixmap to a clipped region positioned at (`origin_x`,
    /// `origin_y`) in full-surface coordinates. Drawing code keeps using
    /// full-surface coordinates; everything outside the region is clipped.
    /// Clears to transparent (or to `color` when `fill` is true).
    pub fn resize_region(
        &mut self,
        width: u32,
        height: u32,
        origin_x: i32,
        origin_y: i32,
        fill: Option<Rgba>,
    ) {
        let width = width.max(1);
        let height = height.max(1);
        if self.pixmap.width() != width || self.pixmap.height() != height {
            if let Some(p) = Pixmap::new(width, height) {
                self.pixmap = p;
            }
        }
        self.origin_x = origin_x;
        self.origin_y = origin_y;
        match fill {
            Some(c) => self
                .pixmap
                .fill(tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a)),
            None => self.pixmap.fill(tiny_skia::Color::from_rgba8(0, 0, 0, 0)),
        }
    }

    /// Copy premultiplied RGBA pixels into the current pixmap (used to restore
    /// a saved background patch before drawing the UI on top).
    pub fn load_rgba(&mut self, src: &[u8]) {
        let dst = self.pixmap.data_mut();
        let n = src.len().min(dst.len());
        dst[..n].copy_from_slice(&src[..n]);
    }

    fn transform(&self) -> Transform {
        Transform::from_translate(-(self.origin_x as f32), -(self.origin_y as f32))
    }

    pub fn line_height(&self, font_size: f32) -> f32 {
        font_size * LINE_HEIGHT_SCALE
    }

    /// Fill an anti-aliased rounded rectangle.
    pub fn fill_round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Rgba) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let Some(path) = rounded_rect_path(x, y, w, h, radius) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(tiny_skia::Color::from_rgba8(
            color.r, color.g, color.b, color.a,
        ));
        paint.anti_alias = true;
        self.pixmap
            .fill_path(&path, &paint, FillRule::Winding, self.transform(), None);
    }

    /// Fill a crisp (non-antialiased) axis-aligned rectangle.
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(tiny_skia::Color::from_rgba8(
            color.r, color.g, color.b, color.a,
        ));
        paint.anti_alias = false;
        self.pixmap.fill_rect(rect, &paint, self.transform(), None);
    }

    /// Stroke a rounded-rectangle outline (used for the bar's 1px border).
    #[allow(clippy::too_many_arguments)]
    pub fn stroke_round_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        width: f32,
        color: Rgba,
    ) {
        if width <= 0.0 || w <= width || h <= width {
            return;
        }
        let inset = width / 2.0;
        let Some(path) = rounded_rect_path(
            x + inset,
            y + inset,
            w - width,
            h - width,
            (radius - inset).max(0.0),
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(tiny_skia::Color::from_rgba8(
            color.r, color.g, color.b, color.a,
        ));
        paint.anti_alias = true;
        let stroke = tiny_skia::Stroke {
            width,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        };
        self.pixmap
            .stroke_path(&path, &paint, &stroke, self.transform(), None);
    }

    /// Draw an already-sized icon pixmap at integer coordinates (source-over).
    pub fn draw_pixmap(&mut self, src: &Pixmap, x: i32, y: i32) {
        let paint = tiny_skia::PixmapPaint {
            quality: tiny_skia::FilterQuality::Nearest,
            ..Default::default()
        };
        self.pixmap.draw_pixmap(
            x - self.origin_x,
            y - self.origin_y,
            src.as_ref(),
            &paint,
            tiny_skia::Transform::identity(),
            None,
        );
    }

    fn text_key(text: &str, size: f32, weight: Weight, icon: bool) -> TextKey {
        (text.to_string(), weight.0, size.to_bits(), icon)
    }

    fn ensure_cached(&mut self, key: &TextKey) {
        if self.cache.contains_key(key) {
            return;
        }
        if self.cache.len() > 512 {
            self.cache.clear();
        }
        let text = key.0.as_str();
        let size = f32::from_bits(key.2);
        let weight = Weight(key.1);
        let family = if key.3 {
            self.icon_family.as_str()
        } else {
            self.family.as_str()
        };
        let metrics = Metrics::new(size, size * LINE_HEIGHT_SCALE);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_wrap(Wrap::None);
        buffer.set_size(None, None);
        let attrs = Attrs::new().family(Family::Name(family)).weight(weight);
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);
        let width = buffer
            .layout_runs()
            .map(|run| run.line_w)
            .fold(0.0f32, f32::max);
        self.cache.insert(key.clone(), CachedText { buffer, width });
    }

    fn measure_single(&mut self, text: &str, size: f32, weight: Weight, icon: bool) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let key = Self::text_key(text, size, weight, icon);
        self.ensure_cached(&key);
        self.cache.get(&key).map(|c| c.width).unwrap_or(0.0)
    }

    /// Width of plain text (all glyphs at the same size/font).
    pub fn measure_text(&mut self, text: &str, size: f32, weight: Weight) -> f32 {
        self.measure_rich(text, size, size, weight)
    }

    /// Width of text where Nerd Font icon glyphs use `icon_size` (and the icon font).
    pub fn measure_rich(&mut self, text: &str, size: f32, icon_size: f32, weight: Weight) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        split_icon_segments(text)
            .into_iter()
            .map(|(segment, icon)| {
                let seg_size = if icon { icon_size } else { size };
                self.measure_single(segment, seg_size, weight, icon)
            })
            .sum()
    }

    /// Draw text vertically centered on `y_center`. Icon glyphs are rendered
    /// with the icon font at `icon_size` so they balance with the letters.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_rich(
        &mut self,
        x: f32,
        y_center: f32,
        text: &str,
        size: f32,
        icon_size: f32,
        weight: Weight,
        color: Rgba,
    ) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let mut cx = x;
        for (segment, icon) in split_icon_segments(text) {
            let seg_size = if icon { icon_size } else { size };
            let ty = y_center - self.line_height(seg_size) / 2.0;
            cx += self.draw_single(cx, ty, segment, seg_size, weight, color, icon);
        }
        cx - x
    }

    /// Draw text with the top-left corner of its line box at (`x`, `y`).
    #[allow(clippy::too_many_arguments)]
    fn draw_single(
        &mut self,
        x: f32,
        y: f32,
        text: &str,
        size: f32,
        weight: Weight,
        color: Rgba,
        icon: bool,
    ) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let key = Self::text_key(text, size, weight, icon);
        self.ensure_cached(&key);
        let ox = x.round() as i32 - self.origin_x;
        let oy = y.round() as i32 - self.origin_y;

        let Renderer {
            font_system,
            swash,
            pixmap,
            cache,
            ..
        } = self;
        let Some(entry) = cache.get_mut(&key) else {
            return 0.0;
        };
        let width = entry.width;
        draw_buffer_to_pixmap(pixmap, font_system, swash, &mut entry.buffer, ox, oy, color);
        width
    }

    /// Draw a single icon glyph visually centered on (`center_x`, `center_y`)
    /// (full-surface coordinates). Unlike draw_rich(), which centers by font
    /// line metrics and advance width, this measures the actual ink bounding
    /// box of the rasterized glyph, so icons sit dead-center in badges/bubbles
    /// regardless of their side bearings or ascent.
    pub fn draw_icon_centered(
        &mut self,
        glyph: &str,
        size: f32,
        weight: Weight,
        color: Rgba,
        center_x: f32,
        center_y: f32,
    ) {
        if glyph.is_empty() {
            return;
        }
        let key = Self::text_key(glyph, size, weight, true);
        self.ensure_cached(&key);
        let local_cx = center_x - self.origin_x as f32;
        let local_cy = center_y - self.origin_y as f32;

        let tmp = {
            let Renderer {
                font_system,
                swash,
                cache,
                ..
            } = self;
            let Some(entry) = cache.get_mut(&key) else {
                return;
            };
            let tw = (entry.width.ceil() as u32 + 24).max(24);
            let th = ((size * LINE_HEIGHT_SCALE).ceil() as u32 + 24).max(24);
            let Some(mut tmp) = Pixmap::new(tw, th) else {
                return;
            };
            draw_buffer_to_pixmap(
                &mut tmp,
                font_system,
                swash,
                &mut entry.buffer,
                12,
                12,
                color,
            );

            // Ink bounding box (alpha > 0).
            let (w, h) = (tmp.width() as usize, tmp.height() as usize);
            let data = tmp.data();
            let (mut minx, mut miny, mut maxx, mut maxy) = (usize::MAX, usize::MAX, 0usize, 0usize);
            for y in 0..h {
                for x in 0..w {
                    if data[(y * w + x) * 4 + 3] != 0 {
                        minx = minx.min(x);
                        maxx = maxx.max(x);
                        miny = miny.min(y);
                        maxy = maxy.max(y);
                    }
                }
            }
            if minx == usize::MAX {
                return;
            }
            let ink_cx = (minx + maxx + 1) as f32 / 2.0;
            let ink_cy = (miny + maxy + 1) as f32 / 2.0;
            let dx = (local_cx - ink_cx).round() as i32;
            let dy = (local_cy - ink_cy).round() as i32;
            let paint = tiny_skia::PixmapPaint {
                quality: tiny_skia::FilterQuality::Nearest,
                ..Default::default()
            };
            self.pixmap
                .draw_pixmap(dx, dy, tmp.as_ref(), &paint, Transform::identity(), None);
            tmp
        };
        drop(tmp);
    }

    #[cfg(test)]
    pub fn save_png(&self, path: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.pixmap.save_png(path)?;
        Ok(())
    }

    /// Copy the pixmap into a wl_shm ARGB8888 (little-endian BGRA) buffer.
    pub fn copy_to_argb(&self, dst: &mut [u8]) {
        let src = self.pixmap.data();
        let len = src.len().min(dst.len()) / 4 * 4;
        for i in (0..len).step_by(4) {
            dst[i] = src[i + 2];
            dst[i + 1] = src[i + 1];
            dst[i + 2] = src[i];
            dst[i + 3] = src[i + 3];
        }
    }

    /// Copy the pixmap (a clipped UI region) into a larger wl_shm ARGB8888
    /// buffer at pixel offset (`x`, `y`) with row stride `dst_stride` pixels.
    pub fn copy_to_argb_region(&self, dst: &mut [u8], dst_stride: usize, x: usize, y: usize) {
        let pw = self.pixmap.width() as usize;
        let ph = self.pixmap.height() as usize;
        let src = self.pixmap.data();
        if pw == 0 || ph == 0 {
            return;
        }
        for row in 0..ph {
            let mut di = ((y + row) * dst_stride + x) * 4;
            let mut si = row * pw * 4;
            if di + pw * 4 > dst.len() {
                return;
            }
            for _ in 0..pw {
                dst[di] = src[si + 2];
                dst[di + 1] = src[si + 1];
                dst[di + 2] = src[si];
                dst[di + 3] = src[si + 3];
                di += 4;
                si += 4;
            }
        }
    }
}

/// Build a rounded-rectangle path using cubic Bézier corners.
pub fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<tiny_skia::Path> {
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    let mut pb = PathBuilder::new();
    if r <= 0.01 {
        pb.push_rect(tiny_skia::Rect::from_xywh(x, y, w, h)?);
        return pb.finish();
    }
    // Control-point offset for a quarter circle with cubic Béziers.
    let k = r * 0.5522848;
    let (x0, y0) = (x, y);
    let (x1, y1) = (x + w, y + h);

    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x0 + r, y1);
    pb.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
    pb.line_to(x0, y0 + r);
    pb.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    pb.close();
    pb.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_icon_glyphs_from_text() {
        let segs = split_icon_segments("cpu 󰂯 21%");
        assert_eq!(segs, vec![("cpu ", false), ("󰂯", true), (" 21%", false)]);

        let segs = split_icon_segments("󰕾 60%");
        assert_eq!(segs, vec![("󰕾", true), (" 60%", false)]);

        let segs = split_icon_segments("plain text");
        assert_eq!(segs, vec![("plain text", false)]);

        let segs = split_icon_segments("󰂯");
        assert_eq!(segs, vec![("󰂯", true)]);

        assert!(split_icon_segments("").is_empty());
    }

    #[test]
    fn rich_text_measures_icons_with_icon_size() {
        let mut r = Renderer::new("DejaVu Sans", "");
        let normal = r.measure_rich("󰕾 60%", 14.0, 14.0, Weight::NORMAL);
        let bigger = r.measure_rich("󰕾 60%", 14.0, 20.0, Weight::NORMAL);
        assert!(bigger > normal);
    }
}
