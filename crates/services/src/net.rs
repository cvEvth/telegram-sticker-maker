//! HTTP 客户端：走系统代理，访问本机时直连。

use std::time::Duration;

use tsm_core::ai_emoji::is_local_base_url;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Proxy};

pub const USER_AGENT: &str = concat!("TelegramStickerMaker/", env!("CARGO_PKG_VERSION"));

// Windows 的 ProxyServer 值："host:port" 或 "http=a:1;https=b:2"
#[cfg_attr(not(windows), allow(dead_code))]
fn pick_proxy(server: &str, https: bool) -> Option<String> {
    let want = if https { "https" } else { "http" };
    let parts = server.split(';').map(str::trim).filter(|p| !p.is_empty());
    let address = if server.contains('=') {
        parts.filter_map(|p| p.split_once('=')).find(|(k, _)| k.trim().eq_ignore_ascii_case(want))?.1.trim()
    } else {
        server.trim()
    };
    if address.is_empty() {
        return None;
    }
    Some(if address.contains("://") { address.to_owned() } else { format!("http://{address}") })
}

#[cfg(windows)]
fn system_proxy(url: &str) -> Option<Proxy> {
    let key = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    let enabled: u32 = key.get_value("ProxyEnable").ok()?;
    if enabled == 0 {
        return None;
    }
    let server: String = key.get_value("ProxyServer").ok()?;
    let https = url.trim_start().to_ascii_lowercase().starts_with("https:");
    Proxy::new(&pick_proxy(&server, https)?).ok()
}

#[cfg(not(windows))]
fn system_proxy(_url: &str) -> Option<Proxy> {
    Proxy::try_from_env()
}

/// 访问 `url` 用的客户端；非 2xx 状态不当作错误返回
pub fn agent(url: &str, timeout: Duration) -> Agent {
    let proxy = if is_local_base_url(url) { None } else { system_proxy(url) };
    // 用系统证书库：抓包 / 公司代理常装自己的根证书
    let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
    Agent::config_builder()
        .proxy(proxy)
        .tls_config(tls)
        .user_agent(USER_AGENT)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_server_forms() {
        assert_eq!(pick_proxy("127.0.0.1:7890", true).as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(pick_proxy("http=a:1;https=b:2", true).as_deref(), Some("http://b:2"));
        assert_eq!(pick_proxy("http=a:1;https=b:2", false).as_deref(), Some("http://a:1"));
        assert_eq!(pick_proxy("http=a:1", true), None);
        assert_eq!(pick_proxy("", true), None);
    }
}
