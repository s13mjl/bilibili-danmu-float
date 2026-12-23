# 哔哩哔哩直播间弹幕悬浮窗

Windows 桌面上的 **哔哩哔哩直播间弹幕悬浮窗**：只显示弹幕文字、不显示直播画面的置顶小窗。
界面全部用 Win32 GDI 自绘（无 Qt / Electron / WebView），单个 exe 即可运行。

## 功能

- **实时弹幕显示**：只显示弹幕文字，不显示直播画面
- **悬浮窗**：无边框、始终置顶、逐像素半透明（圆角处透出桌面）
- **弹幕卡片**：圆角卡片 + 用户名胶囊（颜色取自用户 uid）+ 自动换行 + 悬停高亮
- **透明度调节**：30% - 100% 滑块
- **自由调整大小**：拖四边 / 四角 / 右下角手柄；**拖动**：按住标题栏
- **系统托盘**：显示 / 隐藏 / 清空弹幕 / 暂停滚动 / 显示礼物与醒目留言 / 始终置顶 / 锁定鼠标穿透 / 切换直播间 / 退出；双击图标切换显示
- **鼠标穿透**：锁定后点击与滚轮穿过悬浮窗落到下层窗口，按 `Ctrl+Alt+L` 或托盘菜单解锁
- **状态记忆与单实例**：记住上次直播间、窗口位置 / 尺寸、透明度和显示选项；重复双击 exe 只会唤起已有窗口
- **Edge 一键登录**：自动启动 Edge 打开 B 站登录页，扫码后通过 CDP 抓 cookie
- **免重复登录**：登录成功后 cookie 用 Windows DPAPI 加密存到
  %LOCALAPPDATA%\bilibili-danmu\cookie.bin（旧版明文 cookie.txt 首次启动自动迁移），
  下次启动直接复用；Edge 已在运行时会自动改用独立的临时浏览器窗口，保证调试端口可用
- **快捷键**：`Ctrl+W` 关闭到托盘、`Ctrl+M` 最小化、`Ctrl+L` 清空弹幕

> **输入框为什么是自绘的**：窗口是分层窗口（`WS_EX_LAYERED` + `UpdateLayeredWindow`），
> 父窗口不再走 `WM_PAINT`，原生 `EDIT` 子控件既不会被绘制、也拿不到键盘焦点
> （看不见、没有插入光标、敲不进字）。因此文本编辑（插入 / 退格 / 删除 / 方向键 /
> Home / End / Ctrl+A 全选 / 选中替换 / 横向滚动）与插入光标都由
> `bilibili_ui::text_input::TextInput` 自己在画布上实现，输入法提交的字符走
> `WM_IME_CHAR` 正常进入。

## 快速开始

```bat
:: 弹幕悬浮窗（推荐）：首次运行会自动 cargo build --release
start_danmu_rust.bat


:: 手动构建（跑单元测试 + release 构建）
build_rust.bat
```

命令行参数：

```bat
:: 直接打开某个房间，跳过扫码登录
target\release\bilibili-danmu.exe --room 123456

:: 演示模式：注入示例弹幕，离线查看界面
target\release\bilibili-danmu.exe --room 123456 --demo
```

环境要求：Windows 10/11 + [Rust 工具链](https://rustup.rs/)（stable 即可）。
不需要 Visual Studio 的 C++ 编译器：TLS 走 Windows 自带的 Schannel（`native-tls`），
压缩走纯 Rust 的 `flate2` / `brotli`。

## 工程结构

```text
.                            仓库根即 Cargo workspace
├── Cargo.toml               Cargo workspace：bilibili-core / bilibili-ui / bilibili-danmu
├── bilibili-core/           与界面无关的逻辑层
│   ├── protocol.rs          弹幕包编解码（zlib / brotli）
│   ├── wbi.rs               WBI 签名（md5 + mixin key）
│   ├── api.rs               房间信息 / 弹幕服务器 / WBI 密钥接口
│   ├── room.rs              房间号解析、cookie 处理
│   ├── edge_login.rs        Edge DevTools Protocol 扫码登录
│   ├── danmu_client.rs      WebSocket 客户端（认证、心跳、重连）
│   └── json_wire.rs         接口要求的 JSON 序列化（空格分隔 + 转义）
├── bilibili-ui/             Win32 GDI 自绘 UI 组件库
│   ├── canvas.rs            逐像素 alpha 画布（圆角矩形 / 圆 / 直线，解析式抗锯齿）
│   ├── text.rs              GDI 文本渲染与度量（灰度抗锯齿 + 覆盖率混合 + 字形缓存）
│   ├── text_input.rs        自绘单行输入框（文本模型 / 插入光标 / 选择）
│   ├── window.rs            分层无边框窗口框架（拖动 / 缩放 / 快捷键 / 定时器 / 抢焦点）
│   ├── tray.rs              系统托盘图标 / 右键菜单 / 气泡提示
│   ├── icons.rs             粉红圆角方块 + 白色 "B" 的应用图标
│   └── theme.rs             配色与尺寸常量
└── bilibili-danmu/          弹幕悬浮窗程序（可执行文件）
```

### 实现要点

- 窗口是 `WS_POPUP | WS_EX_LAYERED`，内容画进 32 位 DIB 后用 `UpdateLayeredWindow`
  （预乘 alpha）逐像素合成到桌面，圆角处能透出桌面。
- 圆角、圆形、直线由 `bilibili-ui::canvas` 用**解析式抗锯齿**在 CPU 侧绘制。
- 文字用 **GDI** 画到一块 32 位暂存位图（黑底白字、灰度抗锯齿），再用亮度当覆盖率
  混合进画布 —— 既有 GDI 的中文字形质量，又能得到逐像素 alpha；2 倍超采样降采样，
  字形覆盖率按「字体 + 文字」缓存。
- 窗口整体透明度（滑块）在合成阶段乘进 alpha。
- 绘制做了「静态内容缓存 + 交互期延后重绘」：移动窗口时不再重绘，改尺寸时立刻按新
  尺寸提交画面（分层窗口改尺寸后不提交会把旧画面拉伸显示）。

## 开发

```bat
cargo test                    :: 单元测试（bilibili-core / bilibili-ui / bilibili-danmu）
cargo test --release -p bilibili-danmu --bins paint_cost -- --ignored --nocapture   :: 单帧绘制耗时探针
cargo build --release         :: 产出 target\release\bilibili-danmu.exe
```

> 依赖真实鼠标位置 / 全局光标 / 本机 Edge 的测试已在测试内做串行化与缺省跳过；
> 桌面相关集成测试（如 `bilibili-ui` 的 `dragging`）需要在本机真实桌面会话中运行。
