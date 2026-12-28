//! 批量 AI 匹配 Emoji：多个请求并发；超时 25 秒；429 / 5xx / 网络错误最多重试 2 次（等 1s、2s），
//! 其他 HTTP 错误直接放弃；收到 429 时全体暂停该次退避时间。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tsm_core::ai_emoji as core;
use tsm_core::model::StickerTask;
use tsm_core::tr;

pub const DEFAULT_CONCURRENCY: usize = 4;
const POLL: Duration = Duration::from_millis(30);

#[derive(Clone, Debug)]
pub struct AiConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    /// 自定义提示词，为空时用默认的
    pub prompt: String,
    /// 重试等待的基数
    pub retry_base: Duration,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
            prompt: String::new(),
            retry_base: Duration::from_secs(1),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AiSummary {
    pub matched: usize,
    pub empty: usize,
    pub failed: usize,
    pub cancelled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AiEvent {
    Started {
        task_id: String,
    },
    /// Ok("") 表示回复里没有合适的 Emoji
    Finished {
        task_id: String,
        result: Result<String, String>,
    },
    Done(AiSummary),
}

/// 取图闭包：返回该贴纸最终画面的 JPEG
pub type GrabFn<'a> = dyn Fn(&StickerTask) -> Result<Vec<u8>, String> + Sync + 'a;

fn validate_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    let http = url.split_once("://").is_some_and(|(s, _)| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"));
    if !http || core::url_host(url).is_empty() || url.contains(char::is_whitespace) {
        return Err(tr!("Base URL 无效，请在 AI 设置中检查"));
    }
    Ok(())
}

fn validate_key(url: &str, key: &str) -> Result<(), String> {
    if key.trim().is_empty() && !core::is_local_base_url(url) {
        return Err(tr!("请先在 AI 设置中填写 API Key"));
    }
    Ok(())
}

/// 检查配置；不可用时返回原因
pub fn validate(config: &AiConfig) -> Result<(), String> {
    validate_url(&config.base_url)?;
    if config.model.trim().is_empty() {
        return Err(tr!("请先在 AI 设置中填写模型名称"));
    }
    validate_key(&config.base_url, &config.api_key)
}

/// 向接口要它提供的全部模型名称；失败时返回原因
pub fn list_models(base_url: &str, api_key: &str) -> Result<Vec<String>, String> {
    validate_url(base_url)?;
    validate_key(base_url, api_key)?;
    let endpoint = core::models_endpoint(base_url);
    let mut request = crate::net::agent(&endpoint, Duration::from_millis(core::TIMEOUT_MS)).get(&endpoint);
    let key = api_key.trim();
    if !key.is_empty() {
        let (name, value) = core::auth_header(core::Api::Chat, &endpoint, key);
        request = request.header(name, value);
    }
    let reply = Reply::from(request.call());
    match (reply.error, core::parse_models(&reply.body)) {
        (Some(error), _) => Err(error),
        (None, Ok(names)) if (200..300).contains(&reply.status) => Ok(names),
        (None, Err(message)) if message != core::invalid_reply_text() => Err(format!("HTTP {}: {message}", reply.status)),
        (None, _) if (200..300).contains(&reply.status) => Err(core::invalid_reply_text()),
        (None, _) => Err(format!("HTTP {}", reply.status)),
    }
}

struct Shared<'a> {
    config: &'a AiConfig,
    api: core::Api,
    prompt: String,
    endpoint: String,
    cancel: &'a AtomicBool,
    pause_until: Mutex<Instant>,
}

struct Reply {
    status: u16,
    body: Vec<u8>,
    /// 网络层错误；有它时 status 为 0
    error: Option<String>,
}

impl From<Result<ureq::http::Response<ureq::Body>, ureq::Error>> for Reply {
    fn from(outcome: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Self {
        match outcome.and_then(|mut r| Ok((r.status().as_u16(), r.body_mut().read_to_vec()?))) {
            Ok((status, body)) => Reply { status, body, error: None },
            Err(ureq::Error::Timeout(_)) => {
                Reply {
                    status: 0, body: Vec::new(), error: Some(tr!("请求超时（{seconds} 秒）", seconds = core::TIMEOUT_MS / 1000))
                }
            }
            Err(e) => Reply { status: 0, body: Vec::new(), error: Some(e.to_string()) },
        }
    }
}

fn send_once(agent: &ureq::Agent, api: core::Api, endpoint: &str, key: &str, body: &[u8]) -> Reply {
    let mut request = agent.post(endpoint).header("Content-Type", "application/json");
    if !key.is_empty() {
        let (name, value) = core::auth_header(api, endpoint, key);
        request = request.header(name, value);
    }
    Reply::from(request.send(body))
}

impl Shared<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    // 等到指定时刻且没有全局暂停；取消时返回 false
    fn wait_until(&self, at: Instant) -> bool {
        loop {
            if self.cancelled() {
                return false;
            }
            let pause = *self.pause_until.lock().unwrap_or_else(|e| e.into_inner());
            let left = at.max(pause).saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(POLL));
        }
    }

    // 阻塞请求没法中途打断，放到独立线程里，取消时直接丢下不管（最多活到超时）
    fn send(&self, agent: &ureq::Agent, body: &Arc<Vec<u8>>) -> Option<Reply> {
        let (tx, rx) = mpsc::channel();
        let (agent, endpoint, body) = (agent.clone(), self.endpoint.clone(), body.clone());
        let (api, key) = (self.api, self.config.api_key.trim().to_owned());
        std::thread::spawn(move || {
            let _ = tx.send(send_once(&agent, api, &endpoint, &key, &body));
        });
        loop {
            if self.cancelled() {
                return None;
            }
            match rx.recv_timeout(POLL) {
                Ok(reply) => return Some(reply),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    // 返回 None 表示已取消
    fn recognize(&self, agent: &ureq::Agent, jpeg: &[u8]) -> Option<Result<String, String>> {
        let body = Arc::new(core::build_request(self.api, self.config.model.trim(), &self.prompt, jpeg));
        let mut attempt = 0;
        let mut not_before = Instant::now();
        loop {
            if !self.wait_until(not_before) {
                return None;
            }
            let reply = self.send(agent, &body)?;
            let status = reply.status;
            if (200..300).contains(&status) {
                // 自定义的提示词可能就是要装饰符号
                let drop_decorative = self.config.prompt.trim().is_empty();
                return Some(core::parse_reply(self.api, &reply.body).map(|c| core::extract_emoji(&c, drop_decorative)));
            }
            if core::is_retryable(status, reply.error.is_some()) && attempt < core::MAX_RETRIES {
                attempt += 1;
                not_before = Instant::now() + self.config.retry_base * attempt;
                if status == 429 {
                    let mut pause = self.pause_until.lock().unwrap_or_else(|e| e.into_inner());
                    *pause = (*pause).max(not_before);
                }
                continue;
            }
            return Some(Err(match reply.error {
                Some(error) => error,
                None => match core::parse_reply(self.api, &reply.body) {
                    Err(message) if message != core::invalid_reply_text() => format!("HTTP {status}: {message}"),
                    _ => format!("HTTP {status}"),
                },
            }));
        }
    }
}

fn worker(shared: &Shared, tasks: &[StickerTask], next: &AtomicUsize, grab: &GrabFn, events: &Sender<AiEvent>) {
    let agent = crate::net::agent(&shared.endpoint, Duration::from_millis(core::TIMEOUT_MS));
    while !shared.cancelled() {
        let Some(task) = tasks.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
        let _ = events.send(AiEvent::Started { task_id: task.id.clone() });
        let grabbed = grab(task);
        if shared.cancelled() {
            break;
        }
        let result = match grabbed {
            Ok(jpeg) => match shared.recognize(&agent, &jpeg) {
                Some(result) => result,
                None => break,
            },
            Err(error) => Err(error),
        };
        let _ = events.send(AiEvent::Finished { task_id: task.id.clone(), result });
    }
}

/// 识别一批贴纸；事件在调用线程上依次回调，最后一个是 [`AiEvent::Done`]。调用前先用 [`validate`] 检查配置
pub fn match_batch(
    tasks: &[StickerTask],
    config: &AiConfig,
    grab: &GrabFn,
    concurrency: usize,
    cancel: &AtomicBool,
    on_event: &mut dyn FnMut(AiEvent),
) -> AiSummary {
    let api = core::Api::of(&config.model);
    let prompt = core::full_prompt(api, &config.prompt);
    let endpoint = core::endpoint_for(api, &config.base_url);
    let shared = Shared { config, api, prompt, endpoint, cancel, pause_until: Mutex::new(Instant::now()) };
    let next = AtomicUsize::new(0);
    let mut summary = AiSummary::default();
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..concurrency.clamp(1, tasks.len().max(1)) {
            let tx = tx.clone();
            let (shared, next) = (&shared, &next);
            scope.spawn(move || worker(shared, tasks, next, grab, &tx));
        }
        drop(tx);
        for event in rx {
            if let AiEvent::Finished { result, .. } = &event {
                match result {
                    Err(_) => summary.failed += 1,
                    Ok(emoji) if emoji.is_empty() => summary.empty += 1,
                    Ok(_) => summary.matched += 1,
                }
            }
            on_event(event);
        }
    });
    summary.cancelled = cancel.load(Ordering::Relaxed);
    on_event(AiEvent::Done(summary));
    summary
}

#[cfg(test)]
pub(crate) mod fake_api {
    //! 极简 HTTP 服务：按顺序返回预设的响应，记录收到的请求

    use std::collections::{HashMap, VecDeque};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    pub struct Request {
        pub head: String,
        pub body: Vec<u8>,
        pub at: Instant,
    }

    #[derive(Clone)]
    pub struct FakeApi {
        pub url: String,
        pub requests: Arc<Mutex<Vec<Request>>>,
    }

    impl FakeApi {
        /// 响应用完后挂住连接不回复
        pub fn start(responses: Vec<(u16, String)>) -> Self {
            Self::start_raw(responses.into_iter().map(|(status, body)| (status, body.into_bytes())).collect())
        }

        pub fn start_raw(responses: Vec<(u16, Vec<u8>)>) -> Self {
            let responses = Mutex::new(VecDeque::from(responses));
            Self::serve(move |_| responses.lock().unwrap().pop_front())
        }

        /// 按路径返回响应，没有列出的返回 404；请求的先后不确定时用
        pub fn start_routes(routes: Vec<(&str, Vec<u8>)>) -> Self {
            let routes: HashMap<String, Vec<u8>> = routes.into_iter().map(|(path, body)| (path.to_owned(), body)).collect();
            Self::serve(move |path| Some(routes.get(path).map_or((404, Vec::new()), |body| (200, body.clone()))))
        }

        /// `answer` 按路径给出响应，返回 None 时挂住连接；内容里的 `{self}` 换成本机地址，重定向时内容是新地址
        fn serve(answer: impl Fn(&str) -> Option<(u16, Vec<u8>)> + Send + Sync + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let requests = Arc::new(Mutex::new(Vec::new()));
            let answer = Arc::new(answer);
            let seen = requests.clone();
            let own = url.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { break };
                    let (seen, answer, own) = (seen.clone(), answer.clone(), own.clone());
                    std::thread::spawn(move || {
                        let mut data = Vec::new();
                        let mut chunk = [0; 4096];
                        let (head, body) = loop {
                            let n = stream.read(&mut chunk).unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            data.extend_from_slice(&chunk[..n]);
                            let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                            let head = String::from_utf8_lossy(&data[..end]).into_owned();
                            let length: usize = head
                                .lines()
                                .filter_map(|l| l.split_once(':'))
                                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                .map_or(0, |(_, v)| v.trim().parse().unwrap());
                            if data.len() >= end + 4 + length {
                                break (head, data[end + 4..end + 4 + length].to_vec());
                            }
                        };
                        let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                        seen.lock().unwrap().push(Request { head, body, at: Instant::now() });
                        let Some((status, body)) = answer(&path) else {
                            std::thread::sleep(std::time::Duration::from_secs(30));
                            return;
                        };
                        let body = String::from_utf8(body).map_or_else(|e| e.into_bytes(), |s| s.replace("{self}", &own).into_bytes());
                        let location =
                            if status == 302 { format!("Location: {}\r\n", String::from_utf8_lossy(&body)) } else { String::new() };
                        let reply = format!(
                            "HTTP/1.1 {status} X\r\n{location}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(&[reply.as_bytes(), &body].concat());
                    });
                }
            });
            Self { url, requests }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake_api::FakeApi;
    use super::*;

    fn chat(content: &str) -> (u16, String) {
        (200, serde_json::json!({"choices": [{"message": {"role": "assistant", "content": content}}]}).to_string())
    }

    fn config(api: &FakeApi) -> AiConfig {
        AiConfig {
            base_url: format!("{}/v1", api.url),
            model: "vision-model".into(),
            retry_base: Duration::from_millis(10),
            ..Default::default()
        }
    }

    fn tasks(n: usize) -> Vec<StickerTask> {
        (0..n).map(|i| StickerTask { id: i.to_string(), ..Default::default() }).collect()
    }

    fn run(tasks: &[StickerTask], config: &AiConfig, concurrency: usize) -> (AiSummary, Vec<Result<String, String>>) {
        let grab = |t: &StickerTask| {
            if t.id == "2" { Err("源文件不存在".to_owned()) } else { Ok(b"jpg".to_vec()) }
        };
        let mut results = vec![Ok("unset".to_owned()); tasks.len()];
        let summary = match_batch(tasks, config, &grab, concurrency, &AtomicBool::new(false), &mut |e| {
            if let AiEvent::Finished { task_id, result } = e {
                results[task_id.parse::<usize>().unwrap()] = result;
            }
        });
        (summary, results)
    }

    #[test]
    fn config_validation() {
        let mut c = AiConfig { base_url: "https://api.openai.com/v1".into(), model: "gpt-4o-mini".into(), ..Default::default() };
        assert!(validate(&c).unwrap_err().contains("API Key"));
        c.base_url = "http://localhost:1234/v1".into();
        assert!(validate(&c).is_ok());
        c.model = " ".into();
        assert!(validate(&c).unwrap_err().contains("模型"));
        for bad in ["", "ftp://x/", "localhost:1234", "http://"] {
            c.base_url = bad.into();
            assert!(validate(&c).unwrap_err().contains("Base URL"), "{bad}");
        }
    }

    #[test]
    fn retries_and_overwrites() {
        let api = FakeApi::start(vec![(500, "{}".into()), chat("😂 ✨"), chat("没有合适的")]);
        let (summary, results) = run(&tasks(3), &config(&api), 1);
        assert_eq!(summary, AiSummary { matched: 1, empty: 1, failed: 1, cancelled: false });
        assert_eq!(results, [Ok("😂".to_owned()), Ok(String::new()), Err("源文件不存在".to_owned())]);
        let requests = api.requests.lock().unwrap();
        assert_eq!(requests.len(), 3); // 500 后重试一次
        assert!(requests[0].head.starts_with("POST /v1/chat/completions"));
        let head = requests[0].head.to_lowercase();
        assert!(!head.contains("authorization")); // 本机且没填 Key
        assert!(head.contains("user-agent: telegramstickermaker/"));
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["model"], "vision-model");
    }

    #[test]
    fn decision_model_uses_its_own_api() {
        let answer = serde_json::json!({"answers": {"mood": {"type": "choice", "choice": "😂", "probabilities": {"😂": 0.9, "😊": 0.1}}}});
        let api = FakeApi::start(vec![(200, answer.to_string()), (400, r#"{"error":{"code":"safety","message":"blocked"}}"#.into())]);
        let c = AiConfig { api_key: "sk-test".into(), model: "google/gemini-decision-2".into(), ..config(&api) };
        let (_, results) = run(&tasks(2), &c, 1);
        assert_eq!(results, [Ok("😂".to_owned()), Err("HTTP 400: blocked".to_owned())]);
        let requests = api.requests.lock().unwrap();
        assert!(requests[0].head.starts_with("POST /v1/decisions"));
        assert!(requests[0].head.contains("Bearer sk-test"));
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["questions"]["mood"]["type"], "choice");
    }

    #[test]
    fn custom_prompt() {
        let reply = r#"{"choices":[{"message":{"content":"😂✨"}}]}"#;
        let api = FakeApi::start(vec![(200, reply.into()), (200, reply.into())]);
        let (_, results) = run(&tasks(1), &config(&api), 1);
        assert_eq!(results, [Ok("😂".to_owned())]);
        let c = AiConfig { prompt: "多用星星".into(), ..config(&api) };
        let (_, results) = run(&tasks(1), &c, 1);
        assert_eq!(results, [Ok("😂✨".to_owned())]);
        let sent = |i: usize| {
            let body: serde_json::Value = serde_json::from_slice(&api.requests.lock().unwrap()[i].body).unwrap();
            body["messages"][0]["content"][0]["text"].as_str().unwrap().to_owned()
        };
        assert_eq!(sent(0), core::full_prompt(core::Api::Chat, ""));
        assert!(sent(1).contains("\n多用星星\n"));
    }

    #[test]
    fn lists_models() {
        let api = FakeApi::start(vec![
            (200, r#"{"object":"list","data":[{"id":"b"},{"id":"a"}]}"#.into()),
            (401, r#"{"error":{"message":"bad key"}}"#.into()),
            (404, "<html>".into()),
            (200, "<html>".into()),
        ]);
        let url = format!("{}/v1/", api.url);
        assert_eq!(list_models(&url, " sk-test "), Ok(vec!["a".to_owned(), "b".to_owned()]));
        assert_eq!(list_models(&url, "x"), Err("HTTP 401: bad key".to_owned()));
        assert_eq!(list_models(&url, ""), Err("HTTP 404".to_owned()));
        assert_eq!(list_models(&url, ""), Err("接口返回格式无效".to_owned()));
        let requests = api.requests.lock().unwrap();
        assert!(requests[0].head.starts_with("GET /v1/models "));
        assert!(requests[0].head.contains("Bearer sk-test"));
        assert!(!requests[2].head.to_lowercase().contains("authorization"));
        assert!(list_models("https://example.com/v1", "").unwrap_err().contains("API Key"));
        assert!(list_models("example.com", "k").unwrap_err().contains("Base URL"));
    }

    #[test]
    fn gives_up_on_client_errors() {
        let api = FakeApi::start(vec![(401, r#"{"error":{"message":"bad key"}}"#.into())]);
        let c = AiConfig { api_key: "sk-test".into(), ..config(&api) };
        let (_, results) = run(&tasks(1), &c, 4);
        assert_eq!(results, [Err("HTTP 401: bad key".to_owned())]);
        let requests = api.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].head.contains("Bearer sk-test"));
    }

    #[test]
    fn gives_up_after_two_retries() {
        let api = FakeApi::start(vec![(429, "{}".into()), (502, "{}".into()), (503, "{}".into())]);
        let (_, results) = run(&tasks(1), &config(&api), 1);
        assert_eq!(api.requests.lock().unwrap().len(), 3);
        assert_eq!(results, [Err("HTTP 503".to_owned())]);
    }

    #[test]
    fn rate_limit_pauses_everyone() {
        let api = FakeApi::start(vec![(429, "{}".into()), chat("😂"), chat("😂")]);
        let c = AiConfig { retry_base: Duration::from_millis(400), ..config(&api) };
        // 第二个任务在 429 之后才取到图，也要等暂停结束
        let grab = |t: &StickerTask| {
            if t.id == "1" {
                while api.requests.lock().unwrap().is_empty() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(Vec::new())
        };
        let summary = match_batch(&tasks(2), &c, &grab, 2, &AtomicBool::new(false), &mut |_| {});
        assert_eq!(summary.matched, 2);
        let requests = api.requests.lock().unwrap();
        for r in &requests[1..] {
            assert!(r.at - requests[0].at >= Duration::from_millis(390));
        }
    }

    #[test]
    fn runs_concurrently_and_cancels_promptly() {
        let api = FakeApi::start(Vec::new()); // 从不回复
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let mut events = Vec::new();
        let summary = std::thread::scope(|scope| {
            scope.spawn(|| {
                while api.requests.lock().unwrap().len() < DEFAULT_CONCURRENCY && started.elapsed() < Duration::from_secs(5) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                cancel.store(true, Ordering::Relaxed);
            });
            let grab = |_: &StickerTask| Ok(Vec::new());
            match_batch(&tasks(6), &config(&api), &grab, DEFAULT_CONCURRENCY, &cancel, &mut |e| events.push(e))
        });
        assert!(summary.cancelled);
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(api.requests.lock().unwrap().len(), DEFAULT_CONCURRENCY);
        assert_eq!(events.len(), DEFAULT_CONCURRENCY + 1);
        assert_eq!(events.last(), Some(&AiEvent::Done(summary)));
    }
}
