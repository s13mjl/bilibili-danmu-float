@echo off
chcp 65001 >nul
setlocal
cd /d "%~dp0"

rem ---------------------------------------------------------------
rem  一键构建 Rust 版弹幕悬浮窗（在仓库根目录）
rem ---------------------------------------------------------------

echo [1/2] 单元测试...
cargo test
if errorlevel 1 (
    echo [error] 测试失败
    pause
    exit /b 1
)

echo [2/2] 发布构建...
cargo build --release
if errorlevel 1 (
    echo [error] 构建失败
    pause
    exit /b 1
)

echo.
echo 构建完成：
echo   target\release\bilibili-danmu.exe   弹幕悬浮窗
echo.
pause
endlocal
