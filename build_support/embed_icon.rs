// 编译期把应用图标嵌进 exe。
//
// 本机没有 rc.exe / windres（Windows SDK 没装），所以 `.res` 文件是自己
// 按 Win32 资源格式拼出来的，再交给链接器链接进去。
// 这样 exe 在资源管理器 / 桌面 / 任务栏里显示的是自己的图标，而不是默认
// 的可执行文件图标。
//
// 用法（在各个 bin crate 的 build.rs 里）：
//
//     include!("../build_support/embed_icon.rs");
//
// `.res` 里每个条目的结构（Win32 变体）：
//
//     u32  DataSize          资源数据长度
//     u32  HeaderSize       本条头部长度（从 DataSize 算到 Characteristics）
//     Type  ordinal-or-name 0xFFFF + u16 表示序号，否则是 UTF-16 字符串
//     Name  ordinal-or-name 同上
//     ...  补齐到 4 字节
//     u32  DataVersion
//     u16  MemoryFlags
//     u16  LanguageId
//     u32  Version
//     u32  Characteristics
//     data[DataSize]，之后补齐到 4 字节
//
// 文件开头必须是一个 32 字节的空条目。

use std::path::PathBuf;

/// 资源类型：图标。
const RT_ICON: u16 = 3;
/// 资源类型：图标组。
const RT_GROUP_ICON: u16 = 14;
/// 资源类型：应用清单（DPI 感知等）。
const RT_MANIFEST: u16 = 24;
/// 语言：英文（美国）。
const LANG_EN_US: u16 = 0x0409;

/// 应用清单：声明 PerMonitorV2 DPI 感知、asInvoker、支持 Windows 10/11。
const MANIFEST_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="BilibiliDanmuFloat" version="1.0.0.0" processorArchitecture="*"/>
  <description>Bilibili live danmu floating window</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#;

fn main() {
    let ico_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("assets")
        .join("bilibili.ico");
    println!("cargo:rerun-if-changed={}", ico_path.display());

    let ico = match std::fs::read(&ico_path) {
        Ok(data) => data,
        Err(err) => {
            // 图标缺失不该让整个编译失败，退回「没有图标」即可
            println!("cargo:warning=读不到 {}: {}", ico_path.display(), err);
            return;
        }
    };

    let res = match build_res(&ico) {
        Ok(res) => res,
        Err(err) => {
            println!("cargo:warning=生成资源文件失败: {}", err);
            return;
        }
    };

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("app.res");
    if let Err(err) = std::fs::write(&out, &res) {
        println!("cargo:warning=写资源文件失败: {}", err);
        return;
    }

    // link.exe 可以直接吃 .res 文件作为输入（注意不是 /RES:，那是 rc.exe 的选项）
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

// 一张 ICO 里的图片。
struct IconImage {
    width: u8,
    height: u8,
    planes: u16,
    bit_count: u16,
    data: Vec<u8>,
}

// 解析 ICO，生成 .res 内容。
fn build_res(ico: &[u8]) -> Result<Vec<u8>, String> {
    let images = parse_ico(ico)?;

    let mut res: Vec<u8> = Vec::new();

    // 开头的空条目（32 字节）
    push_res_entry(&mut res, 0, 0, 0, &[]);

    // RT_ICON：每张图一个资源，ID 从 1 开始
    for (index, image) in images.iter().enumerate() {
        let id = 1 + index as u16;
        push_res_entry(&mut res, RT_ICON, id, LANG_EN_US, &image.data);
    }

    // RT_GROUP_ICON：一个资源，列出所有图
    let mut group: Vec<u8> = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes()); // reserved
    group.extend_from_slice(&1u16.to_le_bytes()); // type = 1
    group.extend_from_slice(&(images.len() as u16).to_le_bytes());
    for (index, image) in images.iter().enumerate() {
        group.push(image.width);
        group.push(image.height);
        group.push(0); // 颜色数（0 = >=256）
        group.push(0); // reserved
        group.extend_from_slice(&image.planes.to_le_bytes());
        group.extend_from_slice(&image.bit_count.to_le_bytes());
        group.extend_from_slice(&(image.data.len() as u32).to_le_bytes());
        group.extend_from_slice(&(1 + index as u16).to_le_bytes()); // 对应的 RT_ICON ID
    }
    push_res_entry(&mut res, RT_GROUP_ICON, 1, LANG_EN_US, &group);

    // RT_MANIFEST：PerMonitorV2 DPI 感知 + asInvoker + supportedOS
    push_res_entry(&mut res, RT_MANIFEST, 1, LANG_EN_US, MANIFEST_XML.as_bytes());

    Ok(res)
}

// 解析 ICO 文件。
fn parse_ico(ico: &[u8]) -> Result<Vec<IconImage>, String> {
    if ico.len() < 6 {
        return Err("ICO 文件太短".to_string());
    }
    if u16::from_le_bytes([ico[0], ico[1]]) != 0 || u16::from_le_bytes([ico[2], ico[3]]) != 1 {
        return Err("不是合法的 ICO 文件".to_string());
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;

    let mut images = Vec::with_capacity(count);
    for index in 0..count {
        let base = 6 + index * 16;
        if base + 16 > ico.len() {
            return Err("ICO 目录项越界".to_string());
        }
        let width = ico[base];
        let height = ico[base + 1];
        let planes = u16::from_le_bytes([ico[base + 4], ico[base + 5]]);
        let bit_count = u16::from_le_bytes([ico[base + 6], ico[base + 7]]);
        let size = u32::from_le_bytes([
            ico[base + 8],
            ico[base + 9],
            ico[base + 10],
            ico[base + 11],
        ]) as usize;
        let offset = u32::from_le_bytes([
            ico[base + 12],
            ico[base + 13],
            ico[base + 14],
            ico[base + 15],
        ]) as usize;
        if offset + size > ico.len() {
            return Err("ICO 图像数据越界".to_string());
        }
        images.push(IconImage {
            width,
            height,
            planes,
            bit_count,
            data: ico[offset..offset + size].to_vec(),
        });
    }
    Ok(images)
}

// 往 .res 里追加一条资源条目。
fn push_res_entry(out: &mut Vec<u8>, type_id: u16, name_id: u16, language: u16, data: &[u8]) {
    // 头部长度：DataSize + HeaderSize + Type(4) + Name(4) + 固定字段(16)
    let header_size: u32 = 8 + 4 + 4 + 16;

    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&header_size.to_le_bytes()); // HeaderSize

    // Type：0xFFFF 表示后面跟一个序号
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&type_id.to_le_bytes());
    // Name：同上
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&name_id.to_le_bytes());
    // 到这里 16 字节，正好 4 字节对齐，不用补

    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0x1030u16.to_le_bytes()); // MemoryFlags
    out.extend_from_slice(&language.to_le_bytes()); // LanguageId
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics

    out.extend_from_slice(data);
    // 数据按 4 字节对齐
    while out.len() % 4 != 0 {
        out.push(0);
    }
}
