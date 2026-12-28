//! HTTP 客户端：走系统代理，访问本机时直连。

use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tempfile::NamedTempFile;
use tsm_core::ai_emoji::is_local_base_url;
use tsm_core::tr;
use ureq::config::ConfigBuilder;
use ureq::http::Response;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::typestate::AgentScope;
use ureq::{Agent, Body, Proxy};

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

fn config(url: &str) -> ConfigBuilder<AgentScope> {
    let proxy = if is_local_base_url(url) { None } else { system_proxy(url) };
    // 用系统证书库：抓包 / 公司代理常装自己的根证书
    let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
    Agent::config_builder().proxy(proxy).tls_config(tls).user_agent(USER_AGENT).http_status_as_error(false)
}

/// 访问 `url` 用的客户端；非 2xx 状态不当作错误返回
pub fn agent(url: &str, timeout: Duration) -> Agent {
    config(url).timeout_global(Some(timeout)).build().into()
}

/// 下载到一半的文件和文件夹，名字都以它开头
pub(crate) const PART: &str = ".part-";
const TRIES: u32 = 3;
const RETRY_PAUSE: Duration = Duration::from_millis(400);

/// 同时下载的个数
pub(crate) const PARALLEL: usize = 6;

/// 下载用的客户端，连续请求同一网站时复用连接。不限总时长，但每一步都有时限，网络断了不会一直等
pub(crate) struct Client(Agent);

impl Client {
    /// `url` 用来判断要不要走代理
    pub fn new(url: &str) -> Self {
        Self::with_redirects(url, 10)
    }

    /// 遇到跳转时不跟过去，直接返回跳转的响应
    pub fn without_redirects(url: &str) -> Self {
        Self::with_redirects(url, 0)
    }

    fn with_redirects(url: &str, limit: u32) -> Self {
        let config = config(url)
            .max_redirects(limit)
            .max_redirects_will_error(limit > 0)
            .max_idle_connections_per_host(PARALLEL)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(20)))
            .timeout_per_read(Some(Duration::from_secs(15)));
        Self(config.build().into())
    }

    /// GET 请求。断线和服务器出错时重试
    pub fn get(&self, url: &str, referer: Option<&str>, cancel: &AtomicBool) -> Result<Response<Body>, String> {
        let mut attempt = 1;
        loop {
            let mut request = self.0.get(url);
            if let Some(referer) = referer {
                request = request.header("Referer", referer);
            }
            let outcome = request.call();
            if cancel.load(Ordering::Relaxed) {
                return Err(tr!("已取消"));
            }
            match outcome {
                Ok(r) if r.status().is_server_error() && attempt < TRIES => {}
                Ok(r) => return Ok(r),
                Err(_) if attempt < TRIES => {}
                Err(e) => return Err(tr!("网络请求失败: {error}", error = e)),
            }
            std::thread::sleep(RETRY_PAUSE * attempt);
            attempt += 1;
        }
    }

    /// 下载到 `dir` 里的临时文件，同时返回内容类型；中途断开时从头重试
    pub fn download(
        &self,
        url: &str,
        referer: Option<&str>,
        dir: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f64),
    ) -> Result<(NamedTempFile, String), String> {
        let mut attempt = 1;
        loop {
            let response = self.get(url, referer, cancel)?;
            if !response.status().is_success() {
                return Err(format!("HTTP {}", response.status().as_u16()));
            }
            let kind = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_ascii_lowercase();
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let mut file = tempfile::Builder::new().prefix(PART).tempfile_in(dir).map_err(|e| e.to_string())?;
            match save(response.into_body(), &mut file, cancel, progress)? {
                Ok(()) => {
                    crate::set_shared_permissions(file.as_file()).map_err(|e| e.to_string())?;
                    return Ok((file, kind));
                }
                Err(e) if attempt >= TRIES => return Err(tr!("网络请求失败: {error}", error = e)),
                Err(_) => std::thread::sleep(RETRY_PAUSE * attempt),
            }
            attempt += 1;
        }
    }
}

// 外层的错误（取消、写不进磁盘）不值得重试，内层的是网络断开
fn save(body: Body, file: &mut NamedTempFile, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<std::io::Result<()>, String> {
    let total = body.content_length().unwrap_or(0);
    let mut reader = body.into_reader();
    let (mut buffer, mut done) = (vec![0; 1 << 16], 0u64);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(tr!("已取消"));
        }
        let n = match reader.read(&mut buffer) {
            Ok(0) => return Ok(Ok(())),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Ok(Err(e)),
        };
        file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
        done += n as u64;
        if total > 0 {
            progress((done as f64 / total as f64).min(1.0));
        }
    }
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
