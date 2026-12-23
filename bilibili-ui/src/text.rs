//! GDI 文本渲染。
//!
//! 做法：把文字用 GDI 画到一块 32 位暂存位图上（黑底白字、灰度抗锯齿），
//! 再用亮度当作覆盖率混合进画布 —— 这样既保留了 GDI 的字形质量与中文支持，
//! 又能得到逐像素 alpha（直接用 GDI 画到 32 位 DIB 会把 alpha 清零）。

use crate::canvas::{Canvas, Color};
use std::collections::HashMap;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteObject, DrawTextW,
    GetTextExtentPoint32W, SelectObject, SetBkColor, SetBkMode, SetTextAlign, SetTextColor,
    ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, FF_DONTCARE, FW_NORMAL, HDC, HFONT, HGDIOBJ,
    OPAQUE, OUT_TT_PRECIS, TA_LEFT, TA_TOP,
};
use windows::Win32::Graphics::Gdi::{DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_TOP};

/// 文本超采样倍数。
///
/// GDI 的灰度抗锯齿在小字号中文上偏「毛糙」（笔画边缘只有 1 像素过渡），
/// 与 DirectWrite/ClearType 的观感差距明显。这里先按 2 倍尺寸渲染再降采样，
/// 等效于 DirectWrite 的灰度抗锯齿，边缘会平滑很多。
const SCALE: i32 = 2;

/// 字体规格。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FontSpec {
    /// 字号（逻辑像素）。
    pub size: i32,
    /// 是否加粗。
    pub bold: bool,
    /// 字体族。
    pub family: String,
}

impl FontSpec {
    pub fn new(size: i32, bold: bool, family: &str) -> Self {
        FontSpec {
            size,
            bold,
            family: family.to_string(),
        }
    }
}

/// 一块 32 位可写 DIB（自上而下 + 可直接访问像素）。
pub struct DibSurface {
    pub bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    pub dc: HDC,
    pub bits: *mut u8,
    pub width: i32,
    pub height: i32,
}

impl DibSurface {
    /// 创建一块 `width x height` 的 32 位 DIB section。
    pub fn new(width: i32, height: i32) -> Option<DibSurface> {
        unsafe {
            let width = width.max(1);
            let height = height.max(1);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height, // 自上而下
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                None,
                &bmi as *const BITMAPINFO,
                DIB_RGB_COLORS,
                &mut bits,
                None::<HANDLE>,
                0,
            )
            .ok()?;
            let dc = CreateCompatibleDC(None);
            // 必须把 DIB 选进 DC，GDI 才会往它上面画
            let _ = SelectObject(dc, HGDIOBJ(bitmap.0));

            Some(DibSurface {
                bitmap,
                dc,
                bits: bits as *mut u8,
                width,
                height,
            })
        }
    }

    /// 清空指定区域。
    pub fn clear_region(&mut self, x: i32, y: i32, w: i32, h: i32) {
        unsafe {
            for row in y..(y + h).min(self.height) {
                if row < 0 {
                    continue;
                }
                let start = ((row * self.width + x.max(0)) * 4) as usize;
                let count = ((x + w).min(self.width) - x.max(0)).max(0) as usize;
                if count == 0 {
                    continue;
                }
                std::ptr::write_bytes(self.bits.add(start), 0, count * 4);
            }
        }
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteObject(HGDIOBJ(self.dc.0));
        }
    }
}

/// 一段文字的字形覆盖率缓存。
///
/// 只存「字形覆盖率」而不是已经带着颜色的像素：颜色要在混合时才乘上去，
/// 所以同一段文字在任何底色、任何颜色下都能复用。
struct GlyphRun {
    width: i32,
    height: i32,
    /// 每像素覆盖率（0-255），长度 = width * height。
    coverage: Vec<u8>,
}

impl GlyphRun {
    fn blend(&self, canvas: &mut Canvas, x: i32, y: i32, color: Color) {
        for row in 0..self.height {
            let base = (row * self.width) as usize;
            for col in 0..self.width {
                let coverage = self.coverage[base + col as usize];
                if coverage == 0 {
                    continue;
                }
                canvas.blend(x + col, y + row, color, coverage as f32 / 255.0);
            }
        }
    }
}

/// 测量缓存的条目上限（200 条弹幕 × 用户名 + 状态文字等，够用且不会无限涨）。
const MEASURE_CACHE_ENTRIES: usize = 4096;

/// 字形缓存的内存预算（字节）。超出就整体清空 —— 弹幕一直来，
/// 缓存无上限的话跑一天能吃掉几百兆。
const GLYPH_CACHE_BUDGET: usize = 6 * 1024 * 1024;

/// 文本渲染器：管理字体、GDI 画笔与暂存位图。
///
/// 对外接口（`measure` / `draw` / `wrap` 等）一律使用**逻辑像素**，
/// `scale`（DPI / 96）把字体尺寸与绘制位置换算到物理像素。
pub struct TextRenderer {
    scratch: DibSurface,
    fonts: HashMap<FontSpec, HFONT>,
    emoji_fonts: HashMap<FontSpec, HFONT>,
    scratch_size: (i32, i32),
    /// 逻辑像素 → 物理像素的缩放因子（1.0 = 96 DPI）。
    scale: f32,
    /// 单字宽度缓存（逻辑像素，f32 以减少折行累计误差）。
    char_widths: HashMap<FontSpec, HashMap<char, f32>>,
    /// 字形覆盖率缓存：字体 -> 文字 -> 覆盖率位图（物理像素）。
    glyphs: HashMap<FontSpec, HashMap<String, GlyphRun>>,
    /// 测量结果缓存：字体 -> 文字 -> 逻辑宽高。
    measures: HashMap<FontSpec, HashMap<String, (i32, i32)>>,
}

impl TextRenderer {
    /// 创建渲染器，`scratch_width/height` 是暂存位图尺寸（物理像素）。
    pub fn new(scratch_width: i32, scratch_height: i32) -> Option<TextRenderer> {
        let width = scratch_width.max(64) * SCALE;
        let height = scratch_height.max(64) * SCALE;
        let scratch = DibSurface::new(width, height)?;
        Some(TextRenderer {
            scratch,
            fonts: HashMap::new(),
            emoji_fonts: HashMap::new(),
            scratch_size: (width, height),
            scale: 1.0,
            char_widths: HashMap::new(),
            glyphs: HashMap::new(),
            measures: HashMap::new(),
        })
    }

    /// 设置 DPI 缩放因子（逻辑像素 → 物理像素）。
    ///
    /// 字体按新 DPI 重新创建、缓存全部作废（缓存的字形位图是物理像素的）。
    pub fn set_scale(&mut self, scale: f32) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        if (scale - self.scale).abs() < 0.001 {
            return;
        }
        self.scale = scale;
        unsafe {
            for (_, font) in self.fonts.drain() {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            for (_, font) in self.emoji_fonts.drain() {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
        self.char_widths.clear();
        self.glyphs.clear();
        self.measures.clear();
    }

    /// 调整暂存位图尺寸（物理像素）。
    pub fn resize_scratch(&mut self, width: i32, height: i32) {
        let width = width.max(64) * SCALE;
        let height = height.max(64) * SCALE;
        if width == self.scratch_size.0 && height == self.scratch_size.1 {
            return;
        }
        self.scratch_size = (width, height);
        if let Some(surface) = DibSurface::new(width, height) {
            self.scratch = surface;
        }
    }

    fn font(&mut self, spec: &FontSpec) -> HFONT {
        if let Some(font) = self.fonts.get(spec) {
            return *font;
        }
        let font = create_font(spec, self.scale);
        self.fonts.insert(spec.clone(), font);
        font
    }

    /// emoji 用的字体规格（emoji 不加粗：合成粗体会把字形涂糊）。
    fn emoji_spec(&self, spec: &FontSpec) -> FontSpec {
        FontSpec {
            size: spec.size,
            bold: false,
            family: crate::theme::FONT_EMOJI.to_string(),
        }
    }

    fn emoji_font(&mut self, spec: &FontSpec) -> HFONT {
        let emoji_spec = self.emoji_spec(spec);
        if let Some(font) = self.emoji_fonts.get(&emoji_spec) {
            return *font;
        }
        let font = create_font(&emoji_spec, self.scale);
        self.emoji_fonts.insert(emoji_spec, font);
        font
    }

    /// 测量一段文字的尺寸（逻辑像素，带缓存）。
    pub fn measure(&mut self, text: &str, spec: &FontSpec) -> (i32, i32) {
        if let Some(size) = self.measures.get(spec).and_then(|map| map.get(text)) {
            return *size;
        }
        let size = self.measure_uncached(text, spec);
        let entries: usize = self.measures.values().map(|map| map.len()).sum();
        if entries + 1 > MEASURE_CACHE_ENTRIES {
            self.measures.clear();
        }
        self.measures
            .entry(spec.clone())
            .or_default()
            .insert(text.to_string(), size);
        size
    }

    /// 逻辑像素向上取整换算。
    fn phys_to_logical_ceil(&self, v: i32) -> i32 {
        if v <= 0 {
            0
        } else {
            ((v as f32) / self.scale).ceil() as i32
        }
    }

    fn measure_uncached(&mut self, text: &str, spec: &FontSpec) -> (i32, i32) {
        let mut width = 0i32;
        let mut height = 0i32;
        for (run, is_emoji) in split_emoji_runs(text) {
            let font = if is_emoji {
                self.emoji_font(spec)
            } else {
                self.font(spec)
            };
            let (w, h) = self.measure_run(&run, font);
            width += w;
            height = height.max(h);
        }
        (
            self.phys_to_logical_ceil(width),
            self.phys_to_logical_ceil(height),
        )
    }

    /// 测量一段文字在 1 倍超采样下的物理像素尺寸。
    fn measure_run(&self, text: &str, font: HFONT) -> (i32, i32) {
        if text.is_empty() {
            return (0, 0);
        }
        unsafe {
            let wide = to_wide_text(text);
            let mut size = SIZE { cx: 0, cy: 0 };
            let old = SelectObject(self.scratch.dc, HGDIOBJ(font.0));
            let ok = GetTextExtentPoint32W(self.scratch.dc, &wide, &mut size).as_bool();
            SelectObject(self.scratch.dc, old);
            if ok {
                // 超采样尺寸折回物理像素（向上取整，避免文字被截断）
                ((size.cx + SCALE - 1) / SCALE, (size.cy + SCALE - 1) / SCALE)
            } else {
                (0, 0)
            }
        }
    }

    /// 单个字符的逻辑宽度（f32，带缓存，用于换行计算）。
    fn char_width_f32(&mut self, ch: char, spec: &FontSpec) -> f32 {
        if let Some(cached) = self.char_widths.get(spec).and_then(|map| map.get(&ch)) {
            return *cached;
        }
        let mut width_phys = 0i32;
        for (run, is_emoji) in split_emoji_runs(&ch.to_string()) {
            let font = if is_emoji {
                self.emoji_font(spec)
            } else {
                self.font(spec)
            };
            width_phys += self.measure_run(&run, font).0;
        }
        let width = width_phys as f32 / self.scale;
        self.char_widths
            .entry(spec.clone())
            .or_default()
            .insert(ch, width);
        width
    }

    /// 单个字符的宽度（逻辑像素，四舍五入）。
    pub fn char_width(&mut self, ch: char, spec: &FontSpec) -> i32 {
        self.char_width_f32(ch, spec).round() as i32
    }

    /// 逐字宽度（逻辑像素，用于换行计算）。
    pub fn char_widths(&mut self, text: &str, spec: &FontSpec) -> Vec<f32> {
        text.chars()
            .map(|ch| self.char_width_f32(ch, spec))
            .collect()
    }

    /// 把一段文字绘制到画布上，`(x, y)` 是文字框左上角（逻辑像素）。
    pub fn draw(
        &mut self,
        canvas: &mut Canvas,
        x: i32,
        y: i32,
        text: &str,
        spec: &FontSpec,
        color: Color,
    ) {
        if text.is_empty() {
            return;
        }

        let mut cursor_x = x as f32;
        let py = (y as f32 * self.scale).round() as i32;
        for (run, is_emoji) in split_emoji_runs(text) {
            let px = (cursor_x * self.scale).round() as i32;
            let run_width = self.draw_run(canvas, px, py, &run, spec, is_emoji, color);
            cursor_x += run_width;
        }
    }

    /// 居中绘制一段文字。
    pub fn draw_centered(
        &mut self,
        canvas: &mut Canvas,
        center_x: i32,
        y: i32,
        text: &str,
        spec: &FontSpec,
        color: Color,
    ) {
        let (width, _) = self.measure(text, spec);
        self.draw(canvas, center_x - width / 2, y, text, spec, color);
    }

    /// 右对齐绘制一段文字。
    pub fn draw_right(
        &mut self,
        canvas: &mut Canvas,
        right_x: i32,
        y: i32,
        text: &str,
        spec: &FontSpec,
        color: Color,
    ) {
        let (width, _) = self.measure(text, spec);
        self.draw(canvas, right_x - width, y, text, spec, color);
    }

    /// 画一段同字体的文字（`x` / `y` 是物理像素），返回它的逻辑宽度。
    ///
    /// 字形覆盖率会缓存：同一条弹幕的文字每帧都一样，却要重新走一遍
    /// GDI 光栅化 + 2 倍降采样（一条 20 字弹幕就要 0.5ms），窗口一拖动、
    /// 一悬停就卡。缓存之后每帧只剩「把覆盖率混进画布」这一步。
    #[allow(clippy::too_many_arguments)]
    fn draw_run(
        &mut self,
        canvas: &mut Canvas,
        x: i32,
        y: i32,
        text: &str,
        spec: &FontSpec,
        is_emoji: bool,
        color: Color,
    ) -> f32 {
        let (font, cache_spec) = if is_emoji {
            (self.emoji_font(spec), self.emoji_spec(spec))
        } else {
            (self.font(spec), spec.clone())
        };

        let (text_width, text_height) = self.measure_run(text, font);
        if text_width <= 0 || text_height <= 0 {
            return 0.0;
        }
        let logical_width = text_width as f32 / self.scale;

        // 取缓存，没有就现场渲染一份
        if let Some(run) = self.glyphs.get(&cache_spec).and_then(|map| map.get(text)) {
            run.blend(canvas, x, y, color);
            return logical_width;
        }

        let Some(run) = self.render_run(text, font, text_width, text_height) else {
            return logical_width;
        };
        run.blend(canvas, x, y, color);
        self.store_run(cache_spec, text, run);
        logical_width
    }

    /// 把一段文字渲染成覆盖率位图（黑底白字，再按 SCALE 降采样）。
    fn render_run(
        &mut self,
        text: &str,
        font: HFONT,
        text_width: i32,
        text_height: i32,
    ) -> Option<GlyphRun> {
        let (sw, sh) = (text_width * SCALE, text_height * SCALE);
        // 暂存位图放不下就跳过（正常情况下尺寸足够）。
        // 注意：暂存位图是按 SCALE 倍存的，所以要拿 2 倍尺寸去比，
        // 否则会算出越界的读写范围（越界读会直接崩进程）。
        if sw > self.scratch.width || sh > self.scratch.height {
            return None;
        }

        let mut coverage = vec![0u8; (text_width * text_height) as usize];
        unsafe {
            self.scratch.clear_region(0, 0, sw, sh);

            let old_font = SelectObject(self.scratch.dc, HGDIOBJ(font.0));
            // 必须是 OPAQUE：GDI 只有在不透明背景下才做字体灰度抗锯齿，
            // TRANSPARENT 下画出来的是 1-bit 硬边字形（会显得歪歪扭扭）。
            SetBkMode(self.scratch.dc, OPAQUE);
            SetBkColor(self.scratch.dc, windows::Win32::Foundation::COLORREF(0));
            SetTextColor(
                self.scratch.dc,
                windows::Win32::Foundation::COLORREF(0x00FF_FFFF),
            );
            SetTextAlign(self.scratch.dc, TA_LEFT | TA_TOP);

            let mut wide = to_wide_text(text);
            let mut rect = windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: sw + 2,
                bottom: sh + 2,
            };
            DrawTextW(
                self.scratch.dc,
                &mut wide,
                &mut rect,
                DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX,
            );

            // 降采样：每个 1 倍像素取 SCALE x SCALE 个子样本的平均覆盖率
            let samples = (SCALE * SCALE) as u32;
            for row in 0..text_height {
                for col in 0..text_width {
                    let mut sum = 0u32;
                    for dy in 0..SCALE {
                        let row_offset = (row * SCALE + dy) as usize * self.scratch.width as usize;
                        for dx in 0..SCALE {
                            let offset = (row_offset + (col * SCALE + dx) as usize) * 4;
                            let b = *self.scratch.bits.add(offset);
                            let g = *self.scratch.bits.add(offset + 1);
                            let r = *self.scratch.bits.add(offset + 2);
                            sum += r.max(g).max(b) as u32;
                        }
                    }
                    coverage[(row * text_width + col) as usize] = (sum / samples) as u8;
                }
            }

            SelectObject(self.scratch.dc, old_font);
        }

        Some(GlyphRun {
            width: text_width,
            height: text_height,
            coverage,
        })
    }

    /// 存入缓存（超出预算就整体清空，避免长时间跑内存一直涨）。
    fn store_run(&mut self, spec: FontSpec, text: &str, run: GlyphRun) {
        let bytes: usize = self
            .glyphs
            .values()
            .flat_map(|map| map.values())
            .map(|run| run.coverage.len())
            .sum();
        if bytes + run.coverage.len() > GLYPH_CACHE_BUDGET {
            self.glyphs.clear();
        }
        self.glyphs
            .entry(spec)
            .or_default()
            .insert(text.to_string(), run);
    }

    /// 调试用：导出暂存位图的像素（黑底白字）。
    pub fn debug_scratch(&self) -> (Vec<u8>, i32, i32) {
        let len = (self.scratch.width * self.scratch.height * 4) as usize;
        let mut data = vec![0u8; len];
        unsafe {
            std::ptr::copy_nonoverlapping(self.scratch.bits, data.as_mut_ptr(), len);
        }
        (data, self.scratch.width, self.scratch.height)
    }

    /// 按最大宽度折行（逻辑像素，按字符宽度累计，超出就换行）。
    pub fn wrap(&mut self, text: &str, spec: &FontSpec, max_width: i32) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut current_width = 0f32;

        for ch in text.chars() {
            let ch_width = self.char_width_f32(ch, spec);
            if current_width + ch_width > max_width as f32 && !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                current_width = 0.0;
            }
            current.push(ch);
            current_width += ch_width;
        }
        if !current.is_empty() {
            lines.push(current);
        }
        if lines.is_empty() {
            lines.push(String::new());
        }
        lines
    }
}

/// 粗体字面对应的族名。
fn bold_family_for(family: &str) -> String {
    match family {
        "Microsoft YaHei UI" => "Microsoft YaHei UI Bold".to_string(),
        "Microsoft YaHei" => "Microsoft YaHei Bold".to_string(),
        "Microsoft JhengHei UI" => "Microsoft JhengHei UI Bold".to_string(),
        other => other.to_string(),
    }
}

fn create_font(spec: &FontSpec, scale: f32) -> HFONT {
    // 粗体：GDI 里「Microsoft YaHei UI Bold」是**独立注册的族名**，
    // 直接给「Microsoft YaHei UI」+ FW_BOLD 会找不到真粗体，GDI 只好合成
    // 伪粗体（把字形横向涂抹一笔），字看起来歪歪扭扭还有重影。
    // 这里改用粗体字面对应的族名，拿到的就是真正的 Bold 字面。
    let family_name = if spec.bold {
        bold_family_for(&spec.family)
    } else {
        spec.family.clone()
    };
    let weight = FW_NORMAL.0 as i32;
    let family = to_wide(&family_name);
    unsafe {
        CreateFontW(
            -((spec.size as f32 * scale).round().max(1.0) as i32) * SCALE, // 字符高度（物理像素 × 超采样倍数）
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (DEFAULT_PITCH.0 as u32) | (FF_DONTCARE.0 as u32),
            PCWSTR(family.as_ptr()),
        )
    }
}

/// 字符串转 UTF-16（带结尾 0），用于 `PCWSTR` 之类的指针参数。
fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 字符串转 UTF-16（**不带**结尾 0）。
///
/// `DrawTextW` / `GetTextExtentPoint32W` 走的是 `&[u16]` 重载，它们把切片长度
/// 当作字符数 —— 若把结尾的 NUL 一起传进去，那个 0 会被当成一个字符画出来
/// （在 emoji 字体里就是一个 .notdef 方框）。
fn to_wide_text(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// 把字符串按 emoji / 非 emoji 拆分。
fn split_emoji_runs(text: &str) -> Vec<(String, bool)> {
    let mut runs: Vec<(String, bool)> = Vec::new();
    for ch in text.chars() {
        let is_emoji = is_emoji_char(ch);
        match runs.last_mut() {
            Some(last) if last.1 == is_emoji => last.0.push(ch),
            _ => runs.push((ch.to_string(), is_emoji)),
        }
    }
    runs
}

fn is_emoji_char(ch: char) -> bool {
    let cp = ch as u32;
    (0x1F300..=0x1FAFF).contains(&cp)
        || (0x2600..=0x27BF).contains(&cp)
        || (0x2B00..=0x2BFF).contains(&cp)
        || (0x1F000..=0x1F2FF).contains(&cp)
        || (0xFE00..=0xFE0F).contains(&cp)
        || (0x1F1E6..=0x1F1FF).contains(&cp)
}

#[cfg(test)]
mod scale_tests {
    use super::*;

    #[test]
    fn measure_and_draw_follow_dpi_scale() {
        let mut renderer = TextRenderer::new(400, 200).unwrap();
        let spec = FontSpec::new(14, false, crate::theme::FONT_FAMILY);
        let (w1, h1) = renderer.measure("测试文本Ag", &spec);
        assert!(w1 > 0 && h1 > 0);

        renderer.set_scale(2.0);
        let (w2, h2) = renderer.measure("测试文本Ag", &spec);
        // 对外都是逻辑像素：不同 DPI 下逻辑宽高应基本一致
        assert!((w2 - w1).abs() <= 3, "逻辑宽度应保持一致: {} vs {}", w1, w2);
        assert!((h2 - h1).abs() <= 2, "逻辑高度应保持一致: {} vs {}", h1, h2);

        let mut canvas = Canvas::new(400, 200);
        canvas.set_scale(2.0);
        renderer.draw(
            &mut canvas,
            10,
            10,
            "测试",
            &spec,
            Color::rgb(255, 255, 255),
        );
        // 逻辑 (10,10) 起画 → 物理 (20,20) 起应有字形像素
        let has_pixel =
            (20..60).any(|y| (20..100).any(|x| canvas.pixels()[(y * 400 + x) * 4 + 3] != 0));
        assert!(has_pixel, "2x 缩放下应在物理 (20,20) 附近画出文字");
    }
}
