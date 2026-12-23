//! 自绘画布：带逐像素 alpha 的 ARGB 位图。
//!
//! 所有图形（圆角矩形、边框、进度条等）都在 CPU 侧用解析式抗锯齿绘制，
//! 文本由 [`crate::text::TextRenderer`] 用 GDI 渲染后按覆盖率混合进来。
//! 最终结果以 **预乘 alpha 的 BGRA** 形式交给 `UpdateLayeredWindow`。

/// 一个 RGBA 颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Color { r, g, b, a }
    }

    /// `#rrggbb` 形式的颜色解析（不带 alpha）。
    pub fn from_hex(hex: &str) -> Option<Color> {
        let hex = hex.trim().trim_start_matches('#');
        if hex.len() != 6 {
            return None;
        }
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Color::rgb(r, g, b))
    }
}

/// 均匀覆盖（覆盖率 1.0）时的整数预乘混合参数。
///
/// 和 [`Canvas::blend`] 是同一个公式（预乘空间：out = src·a + dst·(1−a)），
/// 只是把浮点除法换成整数四舍五入（最多差 1 个色阶）。
#[derive(Clone, Copy)]
struct Uniform {
    sr: u32,
    sg: u32,
    sb: u32,
    a: u32,
    inv: u32,
}

impl Uniform {
    fn new(color: Color) -> Self {
        let a = color.a as u32;
        let inv = 255 - a;
        Uniform {
            sr: (color.r as u32 * a + 127) / 255,
            sg: (color.g as u32 * a + 127) / 255,
            sb: (color.b as u32 * a + 127) / 255,
            a,
            inv,
        }
    }

    #[inline]
    fn apply(&self, px: &mut [u8]) {
        px[0] = (self.sb + (px[0] as u32 * self.inv + 127) / 255).min(255) as u8;
        px[1] = (self.sg + (px[1] as u32 * self.inv + 127) / 255).min(255) as u8;
        px[2] = (self.sr + (px[2] as u32 * self.inv + 127) / 255).min(255) as u8;
        px[3] = (self.a + (px[3] as u32 * self.inv + 127) / 255).min(255) as u8;
    }
}

/// 一块画布，内部是预乘 alpha 的 BGRA 像素。
///
/// 所有绘图接口接受的是**逻辑像素**坐标，`scale`（DPI / 96）负责换算到
/// 物理像素；像素级接口 [`Canvas::blend`] 用物理像素坐标。
#[derive(Clone)]
pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pixels: Vec<u8>,
    clip: Option<(i32, i32, i32, i32)>,
    /// 逻辑像素 → 物理像素的缩放因子（1.0 = 96 DPI）。
    scale: f32,
}

impl Canvas {
    /// 新建一块全透明画布（`width` / `height` 是物理像素）。
    pub fn new(width: i32, height: i32) -> Self {
        let w = width.max(0) as usize;
        let h = height.max(0) as usize;
        Canvas {
            width: width.max(0),
            height: height.max(0),
            pixels: vec![0u8; w * h * 4],
            clip: None,
            scale: 1.0,
        }
    }

    /// 设置 DPI 缩放因子（逻辑像素 → 物理像素）。
    pub fn set_scale(&mut self, scale: f32) {
        self.scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
    }

    /// 当前 DPI 缩放因子。
    pub fn scale(&self) -> f32 {
        self.scale
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    /// 设置裁剪区域（逻辑像素）。
    pub fn set_clip(&mut self, x: i32, y: i32, w: i32, h: i32) {
        let x0 = self.px(x as f32);
        let y0 = self.px(y as f32);
        let x1 = self.px((x + w) as f32);
        let y1 = self.px((y + h) as f32);
        self.clip = Some((x0, y0, (x1 - x0).max(0), (y1 - y0).max(0)));
    }

    /// 取消裁剪。
    pub fn clear_clip(&mut self) {
        self.clip = None;
    }

    /// 清空为全透明。
    pub fn clear(&mut self) {
        for byte in self.pixels.iter_mut() {
            *byte = 0;
        }
    }

    /// 调整尺寸（内容清空）。
    pub fn resize(&mut self, width: i32, height: i32) {
        self.width = width.max(0);
        self.height = height.max(0);
        self.pixels.clear();
        self.pixels
            .resize(self.width as usize * self.height as usize * 4, 0);
    }

    /// 原始像素（BGRA，预乘 alpha）。
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// 按整窗透明度缩放（把透明度乘进每个像素的 alpha）。
    pub fn apply_opacity(&mut self, opacity: f32) {
        let factor = opacity.clamp(0.0, 1.0);
        for pixel in self.pixels.chunks_exact_mut(4) {
            let a = pixel[3] as f32 * factor;
            pixel[3] = a.round() as u8;
            pixel[0] = (pixel[0] as f32 * factor).round() as u8;
            pixel[1] = (pixel[1] as f32 * factor).round() as u8;
            pixel[2] = (pixel[2] as f32 * factor).round() as u8;
        }
    }

    /// 把一个物理像素按覆盖率混合进来（物理像素坐标）。
    pub fn blend(&mut self, x: i32, y: i32, color: Color, coverage: f32) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height || coverage <= 0.0 {
            return;
        }
        if let Some((cx, cy, cw, ch)) = self.clip {
            if x < cx || y < cy || x >= cx + cw || y >= cy + ch {
                return;
            }
        }
        let alpha = (color.a as f32 / 255.0) * coverage.clamp(0.0, 1.0);
        if alpha <= 0.0 {
            return;
        }
        let index = ((y as usize) * (self.width as usize) + x as usize) * 4;
        let src_r = color.r as f32 * alpha;
        let src_g = color.g as f32 * alpha;
        let src_b = color.b as f32 * alpha;
        let inv = 1.0 - alpha;

        let dst = &mut self.pixels[index..index + 4];
        let dst_a = dst[3] as f32 / 255.0;
        // 预乘空间合成：out = src + dst * (1 - src.a)
        // 内存顺序为 BGRA（32 位 DIB 的布局）
        let out_b = src_b + dst[0] as f32 * inv;
        let out_g = src_g + dst[1] as f32 * inv;
        let out_r = src_r + dst[2] as f32 * inv;
        let out_a = alpha + dst_a * inv;
        dst[0] = out_b.min(255.0) as u8;
        dst[1] = out_g.min(255.0) as u8;
        dst[2] = out_r.min(255.0) as u8;
        dst[3] = (out_a.min(1.0) * 255.0).round() as u8;
    }

    /// 填充一个矩形（逻辑像素；整行直写，不走逐像素 `blend`）。
    ///
    /// 窗口底色、列表底色这种整屏填充，一帧就是二十几万像素；逐像素走浮点
    /// 混合要花好几毫秒，所以整行用整数混合。
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Color) {
        let x0_px = self.px(x as f32);
        let x1_px = self.px((x + w) as f32);
        let y0_px = self.px(y as f32);
        let y1_px = self.px((y + h) as f32);
        let (x0, x1, y0, y1) = self.clip_rect(x0_px, y0_px, x1_px - x0_px, y1_px - y0_px);
        if x1 <= x0 || y1 <= y0 || color.a == 0 {
            return;
        }
        let uniform = Uniform::new(color);
        for py in y0..y1 {
            self.fill_row(py, x0, x1, color, &uniform);
        }
    }

    /// 把一行里 `[from, to)` 的像素整段填成同一个颜色（覆盖率 1.0）。
    fn fill_row(&mut self, py: i32, from: i32, to: i32, color: Color, uniform: &Uniform) {
        let start = ((py * self.width + from) * 4) as usize;
        let row = &mut self.pixels[start..start + ((to - from) * 4) as usize];
        if color.a == 255 {
            for px in row.chunks_exact_mut(4) {
                px[0] = color.b;
                px[1] = color.g;
                px[2] = color.r;
                px[3] = 255;
            }
        } else {
            for px in row.chunks_exact_mut(4) {
                uniform.apply(px);
            }
        }
    }

    /// 把一个矩形裁到「画布 + 当前 clip」范围里，返回 `(x0, x1, y0, y1)`。
    fn clip_rect(&self, x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
        let mut x0 = x.max(0);
        let mut y0 = y.max(0);
        let mut x1 = (x + w).min(self.width);
        let mut y1 = (y + h).min(self.height);
        if let Some((cx, cy, cw, ch)) = self.clip {
            x0 = x0.max(cx);
            y0 = y0.max(cy);
            x1 = x1.min(cx + cw);
            y1 = y1.min(cy + ch);
        }
        (x0, x1, y0, y1)
    }

    /// 填充一个圆角矩形（解析式抗锯齿）。
    ///
    /// 圆角矩形里「整段都在里面」的部分覆盖率恒为 1（中间那条竖带；上下圆角
    /// 行里内缩 r 的横带），这些整段走整数快路径；只有四个角上的小块逐像素
    /// 算 SDF。卡片、面板一帧几万像素，差别就是几毫秒。
    pub fn fill_round_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: Color,
    ) {
        if color.a == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let s = self.scale;
        let (x, y, w, h, radius) = (x * s, y * s, w * s, h * s, radius * s);
        let r = radius.max(0.0).min(w / 2.0).min(h / 2.0);
        let cx = x + w / 2.0;
        let cy = y + h / 2.0;
        let half_w = w / 2.0;
        let half_h = h / 2.0;
        let (x0, x1, y0, y1) = self.clip_rect(
            (x - 1.0).floor() as i32,
            (y - 1.0).floor() as i32,
            ((x + w + 1.0).ceil() - (x - 1.0).floor()) as i32,
            ((y + h + 1.0).ceil() - (y - 1.0).floor()) as i32,
        );
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let uniform = Uniform::new(color);

        for py in y0..y1 {
            let py_c = py as f32 + 0.5;
            // 这一行里「覆盖率恒为 1」的列区间：
            // 竖向在 [y+r, y+h-r] 内时整行都是；否则只有内缩 r 的中间段。
            let (span_l, span_r) = if py_c < y || py_c > y + h {
                (0.0, 0.0)
            } else if py_c >= y + r && py_c <= y + h - r {
                (x, x + w)
            } else {
                (x + r, x + w - r)
            };
            // 像素中心 px+0.5 落在 [span_l, span_r] 内的范围
            let mid_l = ((span_l - 0.5).ceil() as i32).clamp(x0, x1);
            let mid_r = (((span_r - 0.5).floor() as i32) + 1).clamp(x0, x1);
            if mid_r > mid_l {
                self.fill_row(py, mid_l, mid_r, color, &uniform);
            }
            // 两侧（圆角）逐像素算 SDF
            for px in x0..x1 {
                if px >= mid_l && px < mid_r {
                    continue;
                }
                let px_c = px as f32 + 0.5;
                let dx = (px_c - cx).abs() - (half_w - r);
                let dy = (py_c - cy).abs() - (half_h - r);
                let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
                let inside = dx.max(dy).min(0.0);
                let distance = outside + inside - r;
                let coverage = (0.5 - distance).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    self.blend(px, py, color, coverage);
                }
            }
        }
    }

    /// 画一条抗锯齿直线（逻辑像素）。
    pub fn stroke_line(
        &mut self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        width: f32,
        color: Color,
    ) {
        let s = self.scale;
        let (x1, y1, x2, y2, width) = (x1 * s, y1 * s, x2 * s, y2 * s, width * s);
        let dx = x2 - x1;
        let dy = y2 - y1;
        let length = (dx * dx + dy * dy).sqrt();
        if length < 0.001 {
            return;
        }
        let ux = dx / length;
        let uy = dy / length;
        let half = (width / 2.0).max(0.5);

        let min_x = (x1.min(x2) - half - 1.0).floor() as i32;
        let max_x = (x1.max(x2) + half + 1.0).ceil() as i32;
        let min_y = (y1.min(y2) - half - 1.0).floor() as i32;
        let max_y = (y1.max(y2) + half + 1.0).ceil() as i32;

        for py in min_y..max_y {
            for px in min_x..max_x {
                let pxc = px as f32 + 0.5;
                let pyc = py as f32 + 0.5;
                // 到线段的距离
                let t = (((pxc - x1) * ux + (pyc - y1) * uy) / length).clamp(0.0, 1.0);
                let proj_x = x1 + t * dx;
                let proj_y = y1 + t * dy;
                let dist = ((pxc - proj_x).powi(2) + (pyc - proj_y).powi(2)).sqrt();
                let coverage = (half + 0.5 - dist).clamp(0.0, 1.0);
                self.blend(px, py, color, coverage);
            }
        }
    }

    /// 填充一个圆（逻辑像素；进度滑块把手）。
    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Color) {
        let s = self.scale;
        let (cx, cy, radius) = (cx * s, cy * s, radius * s);
        let x0 = (cx - radius - 1.0).floor() as i32;
        let x1 = (cx + radius + 1.0).ceil() as i32;
        let y0 = (cy - radius - 1.0).floor() as i32;
        let y1 = (cy + radius + 1.0).ceil() as i32;

        for py in y0..y1 {
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let dy = py as f32 + 0.5 - cy;
                let dist = (dx * dx + dy * dy).sqrt();
                let coverage = (radius + 0.5 - dist).clamp(0.0, 1.0);
                self.blend(px, py, color, coverage);
            }
        }
    }

    /// 描边一个圆角矩形（逻辑像素，解析式抗锯齿）。
    pub fn stroke_round_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: Color,
        width: f32,
    ) {
        if color.a == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let s = self.scale;
        let (x, y, w, h, radius, width) = (x * s, y * s, w * s, h * s, radius * s, width * s);
        let r = radius.max(0.0).min(w / 2.0).min(h / 2.0);
        let cx = x + w / 2.0;
        let cy = y + h / 2.0;
        let half_w = w / 2.0;
        let half_h = h / 2.0;
        let (x0, x1, y0, y1) = self.clip_rect(
            (x - 1.0).floor() as i32,
            (y - 1.0).floor() as i32,
            ((x + w + 1.0).ceil() - (x - 1.0).floor()) as i32,
            ((y + h + 1.0).ceil() - (y - 1.0).floor()) as i32,
        );
        if x1 <= x0 || y1 <= y0 {
            return;
        }

        for py in y0..y1 {
            let py_c = py as f32 + 0.5;
            // 描边只落在四条边上：离最近的边都超过「线宽 + 1」的像素
            // 覆盖率恒为 0，直接跳过（卡片描边一帧上万像素，能省则省）。
            let near_h = half_h - (py_c - cy).abs() <= width + 1.0;
            for px in x0..x1 {
                let px_c = px as f32 + 0.5;
                let near_v = half_w - (px_c - cx).abs() <= width + 1.0;
                if !near_h && !near_v {
                    continue;
                }
                let dx = (px_c - cx).abs() - (half_w - r);
                let dy = (py_c - cy).abs() - (half_h - r);
                let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
                let inside = dx.max(dy).min(0.0);
                let distance = outside + inside - r;
                let outer = (0.5 - distance.abs()).clamp(0.0, 1.0);
                let inner = (0.5 - (distance.abs() - width)).clamp(0.0, 1.0);
                let coverage = (outer - inner).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    self.blend(px, py, color, coverage);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_starts_transparent() {
        let canvas = Canvas::new(4, 4);
        assert_eq!(canvas.pixels().len(), 4 * 4 * 4);
        assert!(canvas.pixels().iter().all(|b| *b == 0));
    }

    #[test]
    fn fill_rect_writes_premultiplied_alpha() {
        let mut canvas = Canvas::new(2, 2);
        canvas.fill_rect(0, 0, 2, 2, Color::rgba(255, 0, 0, 128));
        // BGRA：b=0, g=0, r=255*128/255=128, a=128
        assert_eq!(canvas.pixels()[0], 0);
        assert_eq!(canvas.pixels()[2], 128);
        assert_eq!(canvas.pixels()[3], 128);
    }

    #[test]
    fn opacity_scales_alpha_and_color() {
        let mut canvas = Canvas::new(1, 1);
        canvas.fill_rect(0, 0, 1, 1, Color::rgba(200, 200, 200, 255));
        canvas.apply_opacity(0.5);
        assert_eq!(canvas.pixels()[3], 128);
        assert_eq!(canvas.pixels()[0], 100);
    }

    #[test]
    fn scales_logical_coordinates() {
        let mut canvas = Canvas::new(12, 12);
        canvas.set_scale(2.0);
        canvas.fill_rect(1, 1, 2, 2, Color::rgb(255, 0, 0));
        // 逻辑 (1,1)-(3,3) → 物理 (2,2)-(6,6)
        let alpha_at = |x: usize, y: usize| canvas.pixels()[(y * 12 + x) * 4 + 3];
        assert_eq!(alpha_at(2, 2), 255);
        assert_eq!(alpha_at(5, 5), 255);
        assert_eq!(alpha_at(1, 1), 0);
        assert_eq!(alpha_at(6, 6), 0);
    }

    #[test]
    fn parses_hex_colors() {
        assert_eq!(Color::from_hex("#fb7299"), Some(Color::rgb(0xfb, 0x72, 0x99)));
        assert_eq!(Color::from_hex("00a1d6"), Some(Color::rgb(0x00, 0xa1, 0xd6)));
        assert_eq!(Color::from_hex("bad"), None);
    }
}
