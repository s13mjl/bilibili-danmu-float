//! 生成应用图标文件 `rust/assets/bilibili.ico`。
//!
//! 用法：cargo run -p bilibili-ui --example gen_ico
//!
//! ICO 里每张图都是一张 "DIB"：BITMAPINFOHEADER（高度写 2 倍，因为下面还有
//! 一张 1bpp 的 AND 掩码）+ 自下而上的 BGRA 像素 + AND 掩码。

use bilibili_ui::icons::render_app_icon;

/// 要生成的尺寸。
const SIZES: [i32; 4] = [16, 32, 48, 64];

fn main() {
    let mut images: Vec<(i32, Vec<u8>)> = Vec::new();
    for size in SIZES {
        let (pixels, w, h) = render_app_icon(size, "B").expect("render icon");
        images.push((size, dib_blob(&pixels, w, h)));
    }

    // ICONDIR
    let mut ico: Vec<u8> = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (icon)
    ico.extend_from_slice(&(images.len() as u16).to_le_bytes());

    // ICONDIRENTRY
    let mut offset = 6 + images.len() * 16;
    for (size, data) in &images {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        ico.push(dim);
        ico.push(dim);
        ico.push(0); // 颜色数（0 = >=256）
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bit count
        ico.extend_from_slice(&(data.len() as u32).to_le_bytes());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += data.len();
    }

    for (_, data) in &images {
        ico.extend_from_slice(data);
    }

    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("assets")
        .join("bilibili.ico");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &ico).unwrap();
    println!("{} ({} bytes)", path.display(), ico.len());
}

/// 把自上而下的 BGRA 像素转成 ICO 里用的 DIB。
fn dib_blob(pixels: &[u8], width: i32, height: i32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;

    let mut blob: Vec<u8> = Vec::new();
    // BITMAPINFOHEADER
    blob.extend_from_slice(&40u32.to_le_bytes()); // biSize
    blob.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
    blob.extend_from_slice(&((height * 2) as i32).to_le_bytes()); // biHeight（XOR + AND）
    blob.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    blob.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    blob.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    blob.extend_from_slice(&((w * h * 4) as u32).to_le_bytes()); // biSizeImage
    blob.extend_from_slice(&0u32.to_le_bytes()); // biXPelsPerMeter
    blob.extend_from_slice(&0u32.to_le_bytes()); // biYPelsPerMeter
    blob.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    blob.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // XOR 位图：自下而上
    for y in (0..h).rev() {
        for x in 0..w {
            let i = (y * w + x) * 4;
            blob.push(pixels[i]); // B
            blob.push(pixels[i + 1]); // G
            blob.push(pixels[i + 2]); // R
            blob.push(pixels[i + 3]); // A
        }
    }

    // AND 掩码：1bpp，每行按 4 字节对齐，位为 1 表示透明
    let mask_stride = (w + 31) / 32 * 4;
    let mut mask = vec![0u8; mask_stride * h];
    for y in 0..h {
        for x in 0..w {
            let alpha = pixels[(y * w + x) * 4 + 3];
            if alpha == 0 {
                let row = h - 1 - y; // 自下而上
                let byte = row * mask_stride + x / 8;
                mask[byte] |= 0x80 >> (x % 8);
            }
        }
    }
    blob.extend_from_slice(&mask);

    blob
}
