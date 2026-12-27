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

/// 决策模型能选的表情。接口每题最多 255 项，挑的是聊天里最常用的
const CHOICES: &str = "\
    😀 😄 😁 😆 😅 😂 🤣 🙂 🙃 🫠 😉 😊 😇 🥰 😍 🤩 😘 😚 🥲 😋 😜 🤪 😝 🤑 🤗 🤭 🫢 🫣 🤫 🤔 \
    🫡 🤐 🤨 😐 😑 😶 🫥 😏 😒 🙄 😬 😮‍💨 🤥 🫨 😌 😔 😪 🤤 😴 😷 🤒 🤕 🤢 🤮 🤧 🥵 🥶 🥴 😵 😵‍💫 \
    🤯 🤠 🥳 🥸 😎 🤓 🧐 😕 😟 ☹️ 😮 😲 😳 🥺 🥹 😨 😰 😥 😢 😭 😱 😖 😣 😞 😓 😩 😫 🥱 😤 😡 \
    😠 🤬 😈 👿 💀 💩 🤡 👻 👽 🤖 😹 😻 😼 🙀 😿 😾 🙈 🙉 🙊 \
    👋 ✋ 👌 🤏 ✌️ 🤞 🫰 🤟 🤘 👉 ☝️ 👍 👎 ✊ 👊 👏 🙌 🫶 🤝 🙏 ✍️ 💅 🤳 💪 👀 💋 \
    👶 👼 🙅 🙆 💁 🙋 🙇 🤦 🤷 💆 🚶 🏃 💃 🕺 🧘 🛌 🧑‍💻 🧑‍🍳 🦸 🎅 💏 🫂 \
    ❤️ 💙 🖤 💔 💕 💖 💘 ❤️‍🔥 💌 💯 💢 💥 💦 💨 💤 ❓ ❗ ✅ ❌ 🚫 🆗 🔥 ✨ ⭐ 🎵 \
    🐶 🐱 🐹 🐰 🐻 🐼 🐷 🐸 🐵 🐔 🐧 🐤 🦆 🦄 🐟 🐢 🐉 \
    🌹 🌸 💐 🍀 🌈 ☀️ 🌙 ☔ ⚡ ❄️ ⛄ \
    🍉 🍋 🍔 🍜 🍚 🍗 🍿 🎂 🍰 🍵 ☕ 🧋 🍺 🍻 🥂 \
    🎉 🎁 🧧 🎄 🏆 👑 🎮 🎤 🎧 📱 💻 📚 💼 💰 💸 🔪 💊 🚀 ✈️ 🏠 ⏰ 💡 🔒 🎯";
/// 决策模型给出的第二、三个表情，概率够高才一起用
const EXTRA_MIN: f64 = 0.15;
const EXTRA_RATIO: f64 = 0.3;
const GEMINI_HOST: &str = "generativelanguage.googleapis.com";

/// 接口类型，由模型名称决定
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    /// OpenAI Chat Completions
    Chat,
    /// Gemini 决策模型：不写文字，给每个候选表情一个概率
    Decision,
}

impl Api {
    /// 中转站的模型名称带前缀，如 "google/gemini-decision-2"
    pub fn of(model: &str) -> Self {
        let name = model.trim().rsplit('/').next().unwrap_or_default();
        if name.to_ascii_lowercase().starts_with("gemini-decision") { Self::Decision } else { Self::Chat }
    }
}

pub fn choices() -> impl Iterator<Item = &'static str> {
    CHOICES.split_whitespace()
}

/// 接口不收带连接符的选项名（😮‍💨 这类组合表情），去掉后再发
fn choice_key(emoji: &str) -> String {
    emoji.replace('\u{200D}', "")
}

/// 默认提示词：按什么标准选表情。用户能看到，也能改成自己的
pub fn default_prompt() -> String {
    tr!("按以下顺序判断它想表达的意思：\n\
         1. 文字：画面里有文字时（任何语言），以文字的意思为主。\n\
         2. 动作和手势：如挥手 👋、竖拇指 👍、吃东西 😋、睡觉 😴。\n\
         3. 表情：判断角色的情绪和强烈程度，如 😂 😭 😡 🥺 😳 😱 🤔。腮红是常见画法，单凭腮红不算害羞；不看角色是什么动物。\n\
         4. 画面里没有角色时，按画的东西选。\n\
         不要使用 ✨ 🌟 💫 🎀 💖 这类装饰性符号。")
}

/// 实际发送的提示词。图片的拼法和回复格式由程序决定，固定加在前后，自定义的部分写成什么样都能用
pub fn full_prompt(api: Api, custom: &str) -> String {
    let custom = custom.trim();
    let rules = if custom.is_empty() { default_prompt() } else { custom.to_owned() };
    let intro = "为这张聊天贴纸选择 Emoji。如果是横向排列的多帧，表示同一段动画的先后时刻，以最后的情绪为准。";
    match api {
        Api::Decision => format!("{intro}\n{rules}"),
        Api::Chat => {
            format!("{intro}\n{rules}\n只回复 Emoji，最多 3 个，最贴切的放在第一个，不确定的不写。不要输出任何文字或解释。")
        }
    }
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
/// `drop_decorative`：AI 回复里同时有表情和 ✨🌟💫 时去掉装饰符号；手动输入或用了自定义提示词时传 false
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

/// OpenAI 的推理模型（gpt-5 及以后、o 系列）：官方接口不收 max_tokens，温度只能用默认值
fn is_openai_reasoning(model: &str) -> bool {
    let name = model.trim().rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
    let number = |s: &str| s.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().ok();
    name.strip_prefix("gpt-").and_then(number).is_some_and(|n| n >= 5) || name.strip_prefix('o').and_then(number).is_some()
}

/// 请求体（文字提示 + 一张 JPEG）
pub fn build_request(api: Api, model: &str, prompt: &str, jpeg: &[u8]) -> Vec<u8> {
    let data = base64(jpeg);
    if api == Api::Decision {
        let criteria: serde_json::Map<String, Value> = choices().map(|e| (choice_key(e), "".into())).collect();
        return json!({
            "model": model,
            "input": [{"type": "image", "data": data, "mime_type": "image/jpeg"}],
            "questions": {"mood": {"type": "choice", "instructions": prompt, "criteria": criteria}},
        })
        .to_string()
        .into_bytes();
    }
    let data_url = format!("data:image/jpeg;base64,{data}");
    let mut body = json!({
        "model": model,
        "messages": [{"role": "user", "content": [
            {"type": "text", "text": prompt},
            {"type": "image_url", "image_url": {"url": data_url}},
        ]}],
    });
    if is_openai_reasoning(model) {
        body["max_completion_tokens"] = MAX_REPLY_TOKENS.into();
    } else {
        body["max_tokens"] = MAX_REPLY_TOKENS.into();
        body["temperature"] = 0.2.into();
    }
    body.to_string().into_bytes()
}

/// 回复里既没有内容也没有 error.message 时 [`parse_reply`] 给出的提示
pub fn invalid_reply_text() -> String {
    tr!("接口返回格式无效")
}

/// 决策模型的回答里最合适的 1~3 个表情
fn best_choices(answer: &Value) -> Option<String> {
    let mut scores: Vec<(&str, f64)> = answer["probabilities"]
        .as_object()?
        .iter()
        .filter_map(|(key, p)| Some((choices().find(|e| choice_key(e) == *key)?, p.as_f64()?)))
        .collect();
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    let floor = EXTRA_MIN.max(scores.first()?.1 * EXTRA_RATIO);
    Some(scores.iter().take(3).enumerate().filter(|(i, s)| *i == 0 || s.1 >= floor).map(|(_, s)| s.0).collect())
}

/// 取出回复里的表情（聊天接口可能夹着别的文字）；格式不对时返回原因（优先用接口的 error.message）
pub fn parse_reply(api: Api, body: &[u8]) -> Result<String, String> {
    let doc: Value = serde_json::from_slice(body).map_err(|_| invalid_reply_text())?;
    let content = match api {
        Api::Chat => doc["choices"][0]["message"]["content"].as_str().map(str::to_owned),
        Api::Decision => best_choices(&doc["answers"]["mood"]),
    };
    if let Some(content) = content {
        return Ok(content);
    }
    match doc["error"]["message"].as_str() {
        Some(message) if !message.is_empty() => Err(message.to_owned()),
        _ => Err(invalid_reply_text()),
    }
}

/// "https://api.openai.com/v1" → ".../v1/chat/completions" 或 ".../v1/decisions"
pub fn endpoint_for(api: Api, base_url: &str) -> String {
    const CHAT: &str = "/chat/completions";
    let base = base_url.trim().trim_end_matches('/');
    match api {
        Api::Chat if base.ends_with(CHAT) => base.to_owned(),
        Api::Chat => format!("{base}{CHAT}"),
        Api::Decision if base.ends_with("/decisions") => base.to_owned(),
        Api::Decision => {
            let base = base.trim_end_matches(CHAT);
            // Gemini 官方的 OpenAI 兼容地址多一层 /openai，决策接口在它外面
            let base = if url_host(base) == GEMINI_HOST { base.trim_end_matches("/openai") } else { base };
            format!("{base}/decisions")
        }
    }
}

/// 列出可用模型的地址
pub fn models_endpoint(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let base = base.trim_end_matches("/chat/completions").trim_end_matches("/decisions");
    // Gemini 官方只有 OpenAI 兼容的那一层才用同样的格式
    let layer = if url_host(base) == GEMINI_HOST && !base.ends_with("/openai") { "/openai" } else { "" };
    format!("{base}{layer}/models")
}

/// 模型列表的回复 → 排好序的模型名称；格式不对时返回原因
pub fn parse_models(body: &[u8]) -> Result<Vec<String>, String> {
    let doc: Value = serde_json::from_slice(body).map_err(|_| invalid_reply_text())?;
    let Some(items) = doc["data"].as_array() else {
        return Err(doc["error"]["message"].as_str().filter(|m| !m.is_empty()).map_or_else(invalid_reply_text, str::to_owned));
    };
    // Gemini 官方返回的名称带 "models/" 前缀，调用时可以不写
    let ids = items.iter().filter_map(|m| m["id"].as_str()).map(|id| id.trim_start_matches("models/").to_owned());
    let mut names: Vec<String> = ids.filter(|id| !id.is_empty()).collect();
    names.sort_by_cached_key(|n| (n.to_lowercase(), n.clone()));
    names.dedup();
    Ok(names)
}

/// 按输入筛选模型：空格隔开的每一段都要出现，不分大小写
pub fn filter_models<'a>(names: &'a [String], query: &str) -> Vec<&'a str> {
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let hit = |name: &str| {
        let name = name.to_lowercase();
        words.iter().all(|w| name.contains(w))
    };
    names.iter().map(String::as_str).filter(|n| hit(n)).collect()
}

/// 放密钥的请求头；Gemini 官方的决策接口不用 Bearer
pub fn auth_header(api: Api, endpoint: &str, key: &str) -> (&'static str, String) {
    if api == Api::Decision && url_host(endpoint) == GEMINI_HOST {
        ("x-goog-api-key", key.to_owned())
    } else {
        ("Authorization", format!("Bearer {key}"))
    }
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
        assert_eq!(endpoint_for(Api::Chat, "https://api.openai.com/v1/"), "https://api.openai.com/v1/chat/completions");
        assert_eq!(endpoint_for(Api::Chat, "http://x/v1/chat/completions"), "http://x/v1/chat/completions");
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

        let req: Value = serde_json::from_slice(&build_request(Api::Chat, "m", "p", b"JPG")).unwrap();
        assert_eq!(req["model"], "m");
        // 会思考的模型光思考就要几百个，给少了会返回空内容
        assert!(req["max_tokens"].as_u64().unwrap() >= 1000);
        assert_eq!(req["messages"][0]["content"][0]["text"], "p");
        for model in ["gpt-6-luna", "openai/gpt-5.6-luna", "o4-mini"] {
            let req: Value = serde_json::from_slice(&build_request(Api::Chat, model, "p", b"JPG")).unwrap();
            assert!(req["max_completion_tokens"].is_u64() && req["max_tokens"].is_null() && req["temperature"].is_null(), "{model}");
        }
        for model in ["gpt-4o-mini", "gpt-oss-120b", "openai/", "claude-haiku-5-5", "opus"] {
            assert!(!is_openai_reasoning(model), "{model}");
        }
        assert_eq!(req["messages"][0]["content"][1]["image_url"]["url"], "data:image/jpeg;base64,SlBH");
        assert_eq!([base64(b""), base64(b"f"), base64(b"fo"), base64(b"foob")], ["", "Zg==", "Zm8=", "Zm9vYg=="]);

        let ok = br#"{"choices":[{"message":{"content":"\ud83d\ude02"}}]}"#;
        assert_eq!(parse_reply(Api::Chat, ok), Ok("😂".to_owned()));
        assert_eq!(parse_reply(Api::Chat, br#"{"error":{"message":"bad key"}}"#), Err("bad key".to_owned()));
        assert_eq!(parse_reply(Api::Chat, b"{}"), Err("接口返回格式无效".to_owned()));
    }

    #[test]
    fn model_list() {
        assert_eq!(models_endpoint(" https://x/v1/ "), "https://x/v1/models");
        assert_eq!(models_endpoint("https://x/v1/chat/completions"), "https://x/v1/models");
        assert_eq!(models_endpoint("https://x/v1/decisions"), "https://x/v1/models");
        let official = "https://generativelanguage.googleapis.com/v1beta/openai/models";
        assert_eq!(models_endpoint("https://generativelanguage.googleapis.com/v1beta/openai/"), official);
        assert_eq!(models_endpoint("https://generativelanguage.googleapis.com/v1beta"), official);

        let body = br#"{"data":[{"id":"openai/gpt-6"},{"id":"models/gemini-3"},{"id":"Claude-5"},{"id":"openai/gpt-6"},{"x":1}]}"#;
        let names = parse_models(body).unwrap();
        assert_eq!(names, ["Claude-5", "gemini-3", "openai/gpt-6"]);
        assert_eq!(parse_models(br#"{"data":[]}"#), Ok(Vec::new()));
        assert_eq!(parse_models(br#"{"error":{"message":"bad key"}}"#), Err("bad key".to_owned()));
        assert_eq!(parse_models(b"<html>"), Err("接口返回格式无效".to_owned()));

        assert_eq!(filter_models(&names, " "), ["Claude-5", "gemini-3", "openai/gpt-6"]);
        assert_eq!(filter_models(&names, "GPT open"), ["openai/gpt-6"]);
        assert_eq!(filter_models(&names, "claude"), ["Claude-5"]);
        assert!(filter_models(&names, "gpt claude").is_empty());
    }

    #[test]
    fn prompts() {
        let chat = full_prompt(Api::Chat, " \n");
        assert_eq!(chat, full_prompt(Api::Chat, &default_prompt()));
        assert_eq!(chat.lines().count(), default_prompt().lines().count() + 2);
        let mine = full_prompt(Api::Chat, " 只用猫的表情 ");
        assert!(mine.contains("\n只用猫的表情\n只回复") && !mine.contains(&default_prompt()));
        // 决策模型不写文字，不需要说明回复格式
        assert!(full_prompt(Api::Decision, "只用猫的表情").ends_with("只用猫的表情"));
    }

    #[test]
    fn decision_model() {
        assert_eq!(Api::of("gemini-decision-2"), Api::Decision);
        assert_eq!(Api::of(" google/Gemini-Decision-2 "), Api::Decision);
        assert_eq!(Api::of("google/gemini-3.8-flash"), Api::Chat);

        let d = |url| endpoint_for(Api::Decision, url);
        assert_eq!(d("https://x/v1/"), "https://x/v1/decisions");
        assert_eq!(d("https://x/v1/decisions"), "https://x/v1/decisions");
        assert_eq!(d("https://x/v1/chat/completions"), "https://x/v1/decisions");
        let official = "https://generativelanguage.googleapis.com/v1beta/decisions";
        assert_eq!(d("https://generativelanguage.googleapis.com/v1beta/openai/"), official);
        assert_eq!(auth_header(Api::Decision, official, "k"), ("x-goog-api-key", "k".to_owned()));
        assert_eq!(auth_header(Api::Decision, "https://x/v1/decisions", "k"), ("Authorization", "Bearer k".to_owned()));
        assert_eq!(auth_header(Api::Chat, official, "k").0, "Authorization");

        let req: Value = serde_json::from_slice(&build_request(Api::Decision, "m", "p", b"JPG")).unwrap();
        assert_eq!(req["input"][0], json!({"type": "image", "data": "SlBH", "mime_type": "image/jpeg"}));
        assert_eq!(req["questions"]["mood"]["instructions"], "p");
        // 接口的限制：2~255 项，选项名不能有连接符；重名的会在这里合并掉
        let keys = req["questions"]["mood"]["criteria"].as_object().unwrap();
        assert_eq!(keys.len(), choices().count());
        assert!((2..=255).contains(&keys.len()));
        assert!(keys.keys().all(|k| !k.contains('\u{200D}')));
        assert!(choices().all(|e| extract_emoji(e, false) == e));
    }

    #[test]
    fn decision_reply() {
        let parse = |p: Value| parse_reply(Api::Decision, json!({"answers": {"mood": {"probabilities": p}}}).to_string().as_bytes());
        assert_eq!(parse(json!({"😊": 0.1, "😂": 0.8, "🤣": 0.1})), Ok("😂".to_owned()));
        assert_eq!(parse(json!({"😂": 0.35, "🤣": 0.45, "😆": 0.15, "😄": 0.05})), Ok("🤣😂😆".to_owned()));
        // 哪个都不突出时也给最可能的一个
        assert_eq!(parse(json!({"😂": 0.02, "🤣": 0.03})), Ok("🤣".to_owned()));
        assert_eq!(parse(json!({"😮💨": 0.9, "没见过": 0.95})), Ok("😮‍💨".to_owned()));
        assert_eq!(parse(json!({})), Err("接口返回格式无效".to_owned()));
        assert_eq!(parse_reply(Api::Decision, br#"{"error":{"message":"blocked"}}"#), Err("blocked".to_owned()));
    }
}
