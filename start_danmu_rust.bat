@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"

rem ---------------------------------------------------------------
rem  Rust 版弹幕悬浮窗启动脚本（在仓库根目录）
rem   1. 每次启动都会 cargo build --release（增量构建，已是最新时很快）
rem   2. 启动弹幕悬浮窗（Edge 扫码登录 -> 输入房间号）
rem ---------------------------------------------------------------

set BIN=target\release\bilibili-danmu.exe

echo [build] 正在检查并构建 Rust 版...
cargo build --release
if errorlevel 1 (
    echo [error] 构建失败，请确认已安装 Rust 工具链：https://rustup.rs/
    pause
    exit /b 1
)

start "" "%BIN%" %*
endlocal
