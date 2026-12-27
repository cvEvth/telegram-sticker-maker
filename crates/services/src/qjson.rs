//! 按 Qt `QJsonDocument::Indented` 的写法输出 JSON：4 空格缩进、键按字典序、整数值的浮点数不带小数点、
//! 空数组也换行。旧版写出的文件和用户网站读的 stickers.json 都依赖这个格式。

use serde_json::Value;

pub fn to_bytes(value: &Value) -> Vec<u8> {
    let mut out = String::new();
    write_value(value, 0, &mut out);
    out.push('\n');
    out.into_bytes()
}

fn indent(level: usize, out: &mut String) {
    for _ in 0..level {
        out.push_str("    ");
    }
}

fn string(s: &str, out: &mut String) {
    out.push_str(&Value::from(s).to_string());
}

fn number(n: &serde_json::Number, out: &mut String) {
    if !n.is_f64() {
        out.push_str(&n.to_string());
        return;
    }
    let d = n.as_f64().unwrap_or(0.0);
    if d.fract() == 0.0 && d.abs() < 9.2e18 {
        out.push_str(&(d as i64).to_string());
    } else if d.abs() < 1e-4 || d.abs() >= 9.2e18 {
        // %g 的科学计数法写法：指数带符号且至少两位
        let text = format!("{d:e}");
        let (mantissa, exp) = text.split_once('e').unwrap_or((&text, "0"));
        let exp: i32 = exp.parse().unwrap_or(0);
        out.push_str(&format!("{mantissa}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs()));
    } else {
        out.push_str(&d.to_string());
    }
}

fn write_value(value: &Value, level: usize, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => number(n, out),
        Value::String(s) => string(s, out),
        Value::Array(items) => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                indent(level + 1, out);
                write_value(item, level + 1, out);
                out.push_str(if i + 1 < items.len() { ",\n" } else { "\n" });
            }
            indent(level, out);
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push_str("{\n");
            for (i, key) in keys.iter().enumerate() {
                indent(level + 1, out);
                string(key, out);
                out.push_str(": ");
                write_value(&map[*key], level + 1, out);
                out.push_str(if i + 1 < keys.len() { ",\n" } else { "\n" });
            }
            indent(level, out);
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn matches_qt_indented() {
        let value = json!({"b": [1.0, 0.3, 0.00001], "a": [], "c": {}, "d": "x\u{1}\"\n中"});
        let expected = "{\n    \"a\": [\n    ],\n    \"b\": [\n        1,\n        0.3,\n        1e-05\n    ],\n    \"c\": {\n    },\n    \"d\": \"x\\u0001\\\"\\n中\"\n}\n";
        assert_eq!(String::from_utf8(super::to_bytes(&value)).unwrap(), expected);
    }
}
