//! AI 匹配 Emoji 的纯逻辑部分

use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;

use crate::tr;

/// 按 UTF-16 码元计
pub const MAX_EMOJI_CHARS: usize = 12;
pub const TIMEOUT_MS: u64 = 25000;
pub const MAX_RETRIES: u32 = 2;
pub const BATCH_GAP_MS: u64 = 200;
/// 回复只有几个字，但会思考的模型把思考也算在内；给少了没答完就被截断，返回空内容
pub const MAX_REPLY_TOKENS: u32 = 2000;

/// 默认提示词：只要表情 / 反应类 Emoji
pub fn default_prompt() -> &'static str {
    "这是一张贴纸（如果是横向排列的多帧，表示同一段动画的先后时刻，以最后一帧的情绪为准）。\
     请结合画面里的文字，判断角色想表达的情绪或反应，只回复 1~3 个表情 / 反应类 Emoji，\
     最贴切的放在第一个，例如 😂 😭 😡 🥺 😴 🤔 👍。\
     不要使用 ✨ 🌟 💫 🎀 💖 这类装饰性符号，除非画面里真的是星星或魔法光效。\
     不要输出任何文字、标点或解释。"
}

/// 片段内的取帧时刻（相对片段起点，秒）：≥1.5s 取 20%/50%/80%；0.6~1.5s 取 0.1s 与 60%；更短取一帧
pub fn sample_times(d: f64) -> Vec<f64> {
    if d >= 1.5 {
        vec![d * 0.2, d * 0.5, d * 0.8]
    } else if d >= 0.6 {
        vec![0.1, d * 0.6]
    } else {
        vec![(d / 2.0).max(0.0)]
    }
}

fn is_emoji_code_point(c: char) -> bool {
    matches!(u32::from(c),
        0x1F000..=0x1FAFF      // 表情、符号、旗帜、扩展
        | 0x2600..=0x27BF      // 杂项符号、装饰符号
        | 0x2300..=0x23FF      // ⌚ ⏰ 等
        | 0x2B00..=0x2BFF      // ⭐ ⬆ 等
        | 0x25A0..=0x25FF      // ▶ ◾ 等
        | 0x2190..=0x21FF      // 箭头
        | 0x203C | 0x2049 | 0x00A9 | 0x00AE | 0x2122 | 0x3030 | 0x303D)
}

// 一个字形簇是否是 Emoji（含 ❤️、👍🏻、👨‍👩‍👧、1️⃣ 这类组合；键帽靠 U+20E3 识别，ℹ️ ㊗️ 这类靠变体符 U+FE0F）
fn is_emoji_cluster(cluster: &str) -> bool {
    cluster.chars().next().is_some_and(|first| is_emoji_code_point(first) || cluster.contains(['\u{20E3}', '\u{FE0F}']))
}

fn is_decorative(cluster: &str) -> bool {
    matches!(cluster.replace('\u{FE0F}', "").as_str(), "✨" | "🌟" | "💫")
}

/// 只提取 Emoji（最多 12 个字符，不截断组合 Emoji）。
/// `drop_decorative`：AI 回复里同时有表情和 ✨🌟💫 时去掉装饰符号；手动输入时传 false
pub fn extract_emoji(reply: &str, drop_decorative: bool) -> String {
    let mut clusters: Vec<&str> = reply.graphemes(true).filter(|c| is_emoji_cluster(c)).collect();
    if drop_decorative && clusters.iter().any(|c| !is_decorative(c)) {
        clusters.retain(|c| !is_decorative(c));
    }
    let mut result = String::new();
    let mut length = 0;
    for c in clusters {
        let size = c.encode_utf16().count();
        if length + size > MAX_EMOJI_CHARS {
            break;
        }
        length += size;
        result.push_str(c);
    }
    result
}

fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { char::from(TABLE[(n >> (18 - 6 * i)) as usize & 63]) } else { '=' });
        }
    }
    out
}

/// Chat Completions 请求体（文字提示 + 一张 JPEG）
pub fn build_request(model: &str, prompt: &str, jpeg: &[u8]) -> Vec<u8> {
    let data_url = format!("data:image/jpeg;base64,{}", base64(jpeg));
    json!({
        "model": model,
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": prompt},
            {"type": "image_url", "image_url": {"url": data_url}},
        ]}],
        "max_tokens": MAX_REPLY_TOKENS,
        "temperature": 0.2,
    })
    .to_string()
    .into_bytes()
}

/// 回复里既没有内容也没有 error.message 时 [`parse_reply`] 给出的提示
pub fn invalid_reply_text() -> String {
    tr!("接口返回格式无效")
}

/// 取 choices[0].message.content；格式不对时返回原因（优先用接口的 error.message）
pub fn parse_reply(body: &[u8]) -> Result<String, String> {
    let doc: Value = serde_json::from_slice(body).map_err(|_| invalid_reply_text())?;
    if let Some(content) = doc["choices"][0]["message"]["content"].as_str() {
        return Ok(content.to_owned());
    }
    match doc["error"]["message"].as_str() {
        Some(message) if !message.is_empty() => Err(message.to_owned()),
        _ => Err(invalid_reply_text()),
    }
}

/// "https://api.openai.com/v1" → ".../v1/chat/completions"
pub fn endpoint_for(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/chat/completions") { base.to_owned() } else { format!("{base}/chat/completions") }
}

/// 取 URL 里的主机名（小写，IPv6 不带方括号）；没有 "//" 部分时为空
pub fn url_host(url: &str) -> String {
    let url = url.trim();
    let rest = match url.split_once("//") {
        Some((scheme, rest)) if scheme.is_empty() || scheme.ends_with(':') => rest,
        _ => return String::new(),
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let host = match host_port.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host_port.split(':').next().unwrap_or_default(),
    };
    host.to_lowercase()
}

/// Base URL 指向本机时允许不填 Key
pub fn is_local_base_url(base_url: &str) -> bool {
    matches!(url_host(base_url).as_str(), "localhost" | "127.0.0.1" | "::1")
}

/// 429、5xx、网络错误重试；400/401/403/404 等直接放弃。`http_status` 为 0 表示没有收到响应
pub fn is_retryable(http_status: u16, network_error: bool) -> bool {
    match http_status {
        429 | 500..=599 => true,
        0 => network_error,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract() {
        assert_eq!(extract_emoji("😂🤣", true), "😂🤣");
        assert_eq!(extract_emoji("好的：😂 ✨，就这个", true), "😂");
        assert_eq!(extract_emoji("✨🌟", true), "✨🌟");
        assert_eq!(extract_emoji("😂 ✨", false), "😂✨");
        assert_eq!(extract_emoji("👍🏻 ❤️", true), "👍🏻❤️");
        assert_eq!(extract_emoji("👍🏻 👨‍👩‍👧", true), "👍🏻👨‍👩‍👧");
        assert_eq!(extract_emoji("👍🏻 ❤️ 👨‍👩‍👧", true), "👍🏻❤️");
        assert_eq!(extract_emoji("没有合适的", true), "");
        assert_eq!(extract_emoji("123 abc", true), "");
        assert_eq!(extract_emoji("按 1️⃣", true), "1️⃣");
        let many = extract_emoji("😂😭😡🥺😴🤔👍😂😭😡", true);
        assert!(many.encode_utf16().count() <= MAX_EMOJI_CHARS);
        assert_eq!(many, "😂😭😡🥺😴🤔");
    }

    #[test]
    fn sampling() {
        let same = |a: Vec<f64>, b: &[f64]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9);
        assert!(same(sample_times(3.0), &[0.6, 1.5, 2.4]));
        assert!(same(sample_times(1.0), &[0.1, 0.6]));
        assert_eq!(sample_times(0.4).len(), 1);
    }

    #[test]
    fn request_helpers() {
        assert_eq!(endpoint_for("https://api.openai.com/v1/"), "https://api.openai.com/v1/chat/completions");
        assert_eq!(endpoint_for("http://x/v1/chat/completions"), "http://x/v1/chat/completions");
        assert!(is_local_base_url("http://localhost:11434/v1"));
        assert!(is_local_base_url("http://127.0.0.1:8080"));
        assert!(is_local_base_url("http://[::1]:8080/v1"));
        assert!(!is_local_base_url("https://api.deepseek.com"));
        assert!(!is_local_base_url("http://localhost@evil.com/"));
        assert!(is_retryable(429, false));
        assert!(is_retryable(503, false));
        assert!(is_retryable(0, true));
        for s in [400, 401, 403, 404] {
            assert!(!is_retryable(s, false));
        }

        let req: Value = serde_json::from_slice(&build_request("m", "p", b"JPG")).unwrap();
        assert_eq!(req["model"], "m");
        // 会思考的模型光思考就要几百个，给少了会返回空内容
        assert!(req["max_tokens"].as_u64().unwrap() >= 1000);
        assert_eq!(req["messages"][0]["content"][0]["text"], "p");
        assert_eq!(req["messages"][0]["content"][1]["image_url"]["url"], "data:image/jpeg;base64,SlBH");
        assert_eq!([base64(b""), base64(b"f"), base64(b"fo"), base64(b"foob")], ["", "Zg==", "Zm8=", "Zm9vYg=="]);

        let ok = br#"{"choices":[{"message":{"content":"\ud83d\ude02"}}]}"#;
        assert_eq!(parse_reply(ok), Ok("😂".to_owned()));
        assert_eq!(parse_reply(br#"{"error":{"message":"bad key"}}"#), Err("bad key".to_owned()));
        assert_eq!(parse_reply(b"{}"), Err("接口返回格式无效".to_owned()));
    }
}
