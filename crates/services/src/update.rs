//! 查询 GitHub 上的最新 Release。只提醒，不下载。

use std::cmp::Ordering;
use std::time::Duration;

use serde_json::Value;
use tsm_core::tr;

pub const LATEST_RELEASE_API_URL: &str = "https://api.github.com/repos/cvEvth/telegram-sticker-maker/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/cvEvth/telegram-sticker-maker/releases/latest";
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// "1.2.0"（已去掉标签前的 v）
    pub version: String,
    pub page_url: String,
}

fn strip_v(tag: &str) -> &str {
    let tag = tag.trim();
    tag.strip_prefix(['v', 'V']).unwrap_or(tag)
}

/// 比较 "x.y.z"（可带前缀 v，缺的段和非数字段按 0 算）
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let parts = |v: &str| -> Vec<i32> { strip_v(v).split('.').map(|p| p.trim().parse().unwrap_or(0)).collect() };
    let (a, b) = (parts(a), parts(b));
    (0..a.len().max(b.len()))
        .map(|i| a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0)))
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// 解析 releases/latest 接口的 JSON；草稿 / 预发布或字段缺失时返回 None
pub fn parse_release(json: &[u8]) -> Option<Release> {
    let obj: Value = serde_json::from_slice(json).ok()?;
    if obj["draft"].as_bool() == Some(true) || obj["prerelease"].as_bool() == Some(true) {
        return None;
    }
    let version = strip_v(obj["tag_name"].as_str()?);
    if !version.starts_with(|c: char| c.is_numeric()) {
        return None;
    }
    let page = obj["html_url"].as_str().filter(|p| p.starts_with("https://github.com/")).unwrap_or(RELEASES_PAGE_URL);
    Some(Release { version: version.to_owned(), page_url: page.to_owned() })
}

fn check_at(url: &str, current: &str) -> Result<Option<Release>, String> {
    let mut response = crate::net::agent(url, TIMEOUT)
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let body = response.body_mut().read_to_vec().map_err(|e| e.to_string())?;
    let release = parse_release(&body).ok_or_else(|| tr!("无法识别的版本信息"))?;
    Ok(compare_versions(&release.version, current).is_gt().then_some(release))
}

/// 有比 `current` 新的版本时返回它
pub fn check(current: &str) -> Result<Option<Release>, String> {
    check_at(LATEST_RELEASE_API_URL, current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::fake_api::FakeApi;

    #[test]
    fn versions() {
        assert!(compare_versions("0.1.0", "0.2.0").is_lt());
        assert!(compare_versions("0.10.0", "0.9.1").is_gt());
        assert!(compare_versions("1.0.0", "0.99.99").is_gt());
        assert!(compare_versions("v1.2.0", "1.2.0").is_eq());
        assert!(compare_versions("1.2", "1.2.0").is_eq());
        assert!(compare_versions("1.2.0", "1.2.1").is_lt());
    }

    #[test]
    fn releases() {
        let page = "https://github.com/cvEvth/telegram-sticker-maker/releases/tag/v1.3.0";
        let r = parse_release(format!(r#"{{"tag_name":"v1.3.0","html_url":"{page}"}}"#).as_bytes()).unwrap();
        assert_eq!((r.version.as_str(), r.page_url.as_str()), ("1.3.0", page));
        let odd = parse_release(br#"{"tag_name":"1.3.0","html_url":"https://example.com/x"}"#).unwrap();
        assert_eq!(odd.page_url, RELEASES_PAGE_URL);
        for bad in [
            r#"{"tag_name":"v2.0.0","prerelease":true}"#,
            r#"{"tag_name":"v2.0.0","draft":true}"#,
            r#"{"message":"API rate limit exceeded"}"#,
            "not json",
        ] {
            assert!(parse_release(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn checks_against_fake_server() {
        let newer = r#"{"tag_name":"v9.0.0"}"#.to_owned();
        let api = FakeApi::start(vec![(200, newer.clone()), (200, newer), (403, "{}".into()), (200, "{}".into())]);
        assert_eq!(check_at(&api.url, "0.4.0").unwrap().unwrap().version, "9.0.0");
        assert_eq!(check_at(&api.url, "9.0.0"), Ok(None));
        assert_eq!(check_at(&api.url, "0.4.0"), Err("HTTP 403".to_owned()));
        assert_eq!(check_at(&api.url, "0.4.0"), Err("无法识别的版本信息".to_owned()));
    }
}
