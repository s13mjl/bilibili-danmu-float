//! 应用配置持久化。
//!
//! 保存窗口位置 / 尺寸、透明度、置顶、是否显示礼物，以及上次打开的直播间，
//! 下次启动自动恢复。文件放在 `%LOCALAPPDATA%\bilibili-danmu\config.json`，
//! 损坏或字段缺失时回退到默认值，不会 panic。

use crate::log::data_dir;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// 窗口位置与尺寸。`x` / `y` 是物理屏幕坐标，`width` / `height` 是逻辑像素。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowConfig {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// 应用配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub room_id: String,
    pub room_title: String,
    pub window: Option<WindowConfig>,
    pub opacity: i32,
    pub topmost: bool,
    pub show_rich: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            room_id: String::new(),
            room_title: String::new(),
            window: None,
            opacity: 100,
            topmost: true,
            show_rich: false,
        }
    }
}

/// 配置文件路径。
pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

/// 读取配置；文件不存在或内容损坏时返回默认配置。
pub fn load() -> Config {
    load_from(&config_path())
}

/// 保存配置。
pub fn save(config: &Config) -> Result<(), String> {
    save_to(&config_path(), config)
}

fn load_from(path: &Path) -> Config {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(_) => return Config::default(),
    };
    let value: Value = match serde_json::from_str(&content) {
        Ok(value) => value,
        Err(_) => return Config::default(),
    };
    if !value.is_object() {
        return Config::default();
    }

    let mut config = Config::default();
    if let Some(s) = value.get("room_id").and_then(Value::as_str) {
        config.room_id = s.to_string();
    }
    if let Some(s) = value.get("room_title").and_then(Value::as_str) {
        config.room_title = s.to_string();
    }
    if let Some(w) = value.get("window") {
        let field = |key: &str| w.get(key).and_then(Value::as_i64);
        if let (Some(x), Some(y), Some(width), Some(height)) =
            (field("x"), field("y"), field("width"), field("height"))
        {
            if (100..=100_000).contains(&width) && (100..=100_000).contains(&height) {
                config.window = Some(WindowConfig {
                    x: x.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                    y: y.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                    width: width as i32,
                    height: height as i32,
                });
            }
        }
    }
    if let Some(opacity) = value.get("opacity").and_then(Value::as_i64) {
        config.opacity = (opacity as i32).clamp(30, 100);
    }
    if let Some(topmost) = value.get("topmost").and_then(Value::as_bool) {
        config.topmost = topmost;
    }
    if let Some(show_rich) = value.get("show_rich").and_then(Value::as_bool) {
        config.show_rich = show_rich;
    }
    config
}

fn save_to(path: &Path, config: &Config) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("创建配置目录失败: {}", e))?;
    }
    let mut root = Map::new();
    root.insert("room_id".to_string(), json!(config.room_id));
    root.insert("room_title".to_string(), json!(config.room_title));
    match &config.window {
        Some(w) => {
            root.insert(
                "window".to_string(),
                json!({"x": w.x, "y": w.y, "width": w.width, "height": w.height}),
            );
        }
        None => {
            root.insert("window".to_string(), Value::Null);
        }
    }
    root.insert("opacity".to_string(), json!(config.opacity));
    root.insert("topmost".to_string(), json!(config.topmost));
    root.insert("show_rich".to_string(), json!(config.show_rich));
    let text = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| format!("序列化配置失败: {}", e))?;
    std::fs::write(path, text).map_err(|e| format!("写入配置失败: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "bilibili-danmu-test-{}-{}.json",
            name,
            std::process::id()
        ))
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = temp_config_path("roundtrip");
        let config = Config {
            room_id: "123456".to_string(),
            room_title: "测试直播间".to_string(),
            window: Some(WindowConfig {
                x: 120,
                y: 80,
                width: 420,
                height: 640,
            }),
            opacity: 75,
            topmost: false,
            show_rich: true,
        };
        save_to(&path, &config).unwrap();
        assert_eq!(load_from(&path), config);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn broken_config_falls_back_to_default() {
        let path = temp_config_path("broken");
        std::fs::write(&path, "{ not valid json").unwrap();
        assert_eq!(load_from(&path), Config::default());
        std::fs::write(&path, "[]").unwrap();
        assert_eq!(load_from(&path), Config::default());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_or_bad_fields_fall_back_safely() {
        let path = temp_config_path("partial");
        std::fs::write(
            &path,
            r#"{"room_id":"42","window":{"x":10,"y":20,"width":5,"height":5},"opacity":999}"#,
        )
        .unwrap();
        let config = load_from(&path);
        assert_eq!(config.room_id, "42");
        assert_eq!(config.window, None, "尺寸非法的窗口配置应丢弃");
        assert_eq!(config.opacity, 100, "透明度应夹到合法范围");
        assert_eq!(config.room_title, "");
        assert!(config.topmost);
        let _ = std::fs::remove_file(&path);
    }
}
