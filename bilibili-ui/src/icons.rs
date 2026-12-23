//! 应用图标：粉红圆角方块 + 白色 "B"。

use crate::canvas::{Canvas, Color};
use crate::text::TextRenderer;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

/// 应用图标（粉红圆角方块 + 白色 "B"），按尺寸缓存、全局共享。
///
/// Windows 的窗口图标分大（32x32）和小（16x16）两种，分别对应任务栏和
/// 标题栏 / Alt+Tab 列表；用同一个 64px 位图当小图标会被 Windows 缩放，
/// 边缘发虚，所以这里按尺寸各生成一份。
pub fn app_icon(size: i32) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use std::sync::OnceLock;
    use windows::Win32::UI::WindowsAndMessaging::HICON;

    static SMALL: OnceLock<usize> = OnceLock::new();
    static MEDIUM: OnceLock<usize> = OnceLock::new();
    static LARGE: OnceLock<usize> = OnceLock::new();

    let cell = match size {
        16 => &SMALL,
        64 => &LARGE,
        _ => &MEDIUM,
    };
    let raw = *cell.get_or_init(|| {
        create_app_icon(size, "B")
            .map(|i| i.0 as usize)
            .unwrap_or(0)
    });
    if raw == 0 {
        None
    } else {
        Some(HICON(raw as *mut core::ffi::c_void))
    }
}

/// 生成图标位图（BGRA，自上而下）。
pub fn render_app_icon(size: i32, letter: &str) -> Option<(Vec<u8>, i32, i32)> {
    let mut canvas = Canvas::new(size, size);
    let mut renderer = TextRenderer::new(size * 2, size * 2)?;

    let inset = if size >= 64 { 2.0f32 } else { 1.0f32 };
    let radius = if size >= 64 { 12.0f32 } else { 6.0f32 };
    // 字母按 64px 基准等比缩放（36/64），否则 16px 小图标里的 "B" 会撑爆图标
    let font_size = ((size * 36) / 64).max(8);

    canvas.fill_round_rect(
        inset,
        inset,
        size as f32 - 2.0 * inset,
        size as f32 - 2.0 * inset,
        radius,
        Color::rgb(0xfb, 0x72, 0x99),
    );

    let spec = crate::text::FontSpec::new(font_size, true, crate::theme::FONT_FAMILY);
    // 垂直居中要用实测的行高：draw_centered 的 y 是文字**顶部**，而字体的
    // 实际行高比字号大（雅黑 36px 的行高约 47px），按字号算会把字母压到下面。
    let (_, text_height) = renderer.measure("Ag", &spec);
    renderer.draw_centered(
        &mut canvas,
        size / 2,
        size / 2 - text_height / 2,
        letter,
        &spec,
        Color::rgb(0xff, 0xff, 0xff),
    );

    Some((canvas.pixels().to_vec(), size, size))
}

/// 创建一个 HICON（32 位带 alpha）。
pub fn create_app_icon(size: i32, letter: &str) -> Option<HICON> {
    let (pixels, width, height) = render_app_icon(size, letter)?;

    // 颜色位图：自下而上的 32 位 DIB
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    unsafe {
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(
            None,
            &bmi as *const BITMAPINFO,
            DIB_RGB_COLORS,
            &mut bits,
            None::<HANDLE>,
            0,
        )
        .ok()?;

        // 行序自下而上
        let stride = width as usize * 4;
        for row in 0..height as usize {
            let src = row * stride;
            let dst = (height as usize - 1 - row) * stride;
            std::ptr::copy_nonoverlapping(
                pixels.as_ptr().add(src),
                (bits as *mut u8).add(dst),
                stride,
            );
        }

        // AND 掩码：alpha 为 0 的位置置 1
        let mask_stride = (width as usize).div_ceil(32) * 4;
        let mut mask = vec![0u8; mask_stride * height as usize];
        for row in 0..height as usize {
            for col in 0..width as usize {
                let alpha = pixels[(row * width as usize + col) * 4 + 3];
                if alpha == 0 {
                    let byte = row * mask_stride + col / 8;
                    mask[byte] |= 0x80 >> (col % 8);
                }
            }
        }
        let mask_bitmap = CreateBitmap(
            width,
            height,
            1,
            1,
            Some(mask.as_ptr() as *const core::ffi::c_void),
        );

        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bitmap,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info);

        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask_bitmap.0));

        icon.ok()
    }
}
