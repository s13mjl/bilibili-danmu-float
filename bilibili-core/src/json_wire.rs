//! B 站接口 / 弹幕协议使用的 JSON 序列化格式。
//!
//! 接口对字节格式有要求：对象字段之间用 `", "`、键值之间用 `": "`，非 ASCII
//! 字符一律转成 `\\uXXXX` 转义。serde_json 默认输出紧凑格式并保留非 ASCII，
//! 与接口对不上，所以这里单独实现一份。对象字段顺序由 `serde_json` 的
//! `preserve_order` 特性保持插入顺序。

use serde_json::Value;

/// 按接口要求的格式序列化一个 JSON 值。
pub fn dumps(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    out
}

fn write_value(out: &mut String, value: &Value) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&format_number(n)),
        Value::String(s) => write_string(out, s),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_value(out, item);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_string(out, k);
                out.push_str(": ");
                write_value(out, v);
            }
            out.push('}');
        }
    }
}

fn format_number(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        i.to_string()
    } else if let Some(u) = n.as_u64() {
        u.to_string()
    } else if let Some(f) = n.as_f64() {
        float_repr(f)
    } else {
        n.to_string()
    }
}

/// 浮点数在 JSON 里的文本写法。
///
/// 最短往返表示；指数小于 -4 或大于等于 16 时用科学计数法，指数带符号且至少
/// 两位；否则用普通十进制并保证至少一位小数。
pub fn float_repr(value: f64) -> String {
    if value.is_nan() {
        // JSON 没有 NaN 字面量，按合法 JSON 输出 null
        return "null".to_string();
    }
    if value.is_infinite() {
        return "null".to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_string();
    }

    let scientific = format!("{:e}", value);
    let (mantissa, exponent) = match scientific.split_once('e') {
        Some(parts) => parts,
        None => return scientific,
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);

    if !(-4..16).contains(&exponent) {
        format!(
            "{}e{}{:02}",
            mantissa,
            if exponent < 0 { "-" } else { "+" },
            exponent.abs()
        )
    } else {
        let plain = format!("{}", value);
        if plain.contains('.') {
            plain
        } else {
            format!("{}.0", plain)
        }
    }
}

/// `ensure_ascii=True` 的字符串转义：非 ASCII 一律转成 \uXXXX。
fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if (c as u32) < 0x7f => out.push(c),
            c => {
                let cp = c as u32;
                if cp <= 0xffff {
                    out.push_str(&format!("\\u{:04x}", cp));
                } else {
                    // 代理对
                    let v = cp - 0x10000;
                    let high = 0xd800 + (v >> 10);
                    let low = 0xdc00 + (v & 0x3ff);
                    out.push_str(&format!("\\u{:04x}\\u{:04x}", high, low));
                }
            }
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uses_spaced_separators() {
        let v = json!({"uid": 0, "roomid": 12345, "protover": 3, "platform": "web", "type": 2, "key": "tok"});
        assert_eq!(
            dumps(&v),
            "{\"uid\": 0, \"roomid\": 12345, \"protover\": 3, \"platform\": \"web\", \"type\": 2, \"key\": \"tok\"}"
        );
    }

    #[test]
    fn empty_object() {
        assert_eq!(dumps(&json!({})), "{}");
    }

    #[test]
    fn escapes_non_ascii() {
        assert_eq!(dumps(&json!("中文")), "\"\\u4e2d\\u6587\"");
    }

    #[test]
    fn non_finite_floats_serialize_as_null() {
        assert_eq!(float_repr(f64::NAN), "null");
        assert_eq!(float_repr(f64::INFINITY), "null");
        assert_eq!(float_repr(f64::NEG_INFINITY), "null");
        let value = serde_json::from_str::<Value>("{\"a\":1e999}").unwrap_or(Value::Null);
        // 正常有限浮点数仍是合法 JSON
        assert_eq!(float_repr(1.5), "1.5");
        assert!(serde_json::from_str::<Value>(&dumps(&value)).is_ok());
    }
}
