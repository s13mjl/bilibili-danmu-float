//! 编译期把应用图标（`assets/bilibili.ico`）嵌进 exe。
//!
//! 本机没有 rc.exe / windres（Windows SDK 没装），所以 `.res` 文件是自己
//! 按 Win32 资源格式拼出来的，再用链接器的 `/RES:` 参数塞进去。
//! 详见 `build_support/embed_icon.rs`。

include!("../build_support/embed_icon.rs");
