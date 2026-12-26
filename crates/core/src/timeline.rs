//! 时间轴视图状态：总览条与主时间轴共享。修改类方法返回 true 表示状态有变化（需要重绘）。

use std::time::{Duration, Instant};

/// 可视范围的最小跨度（秒）
pub const MIN_SPAN: f64 = 0.12;

const FOLLOW_PAUSE: Duration = Duration::from_millis(1500);
const TICK_STEPS: [f64; 16] = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0];

/// 时间轴上的一个片段
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Span {
    pub start: f64,
    pub end: Option<f64>,
    pub emoji: String,
}

#[derive(Clone, Debug, Default)]
pub struct TimelineState {
    duration: f64,
    playhead: f64,
    view_start: f64,
    view_end: f64,
    spans: Vec<Span>,
    selected: Option<usize>,
    hover: Option<f64>,
    manual_pan: Option<Instant>,
}

/// 赋值并返回是否改变
fn replace<T: PartialEq>(slot: &mut T, value: T) -> bool {
    let changed = *slot != value;
    *slot = value;
    changed
}

impl TimelineState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }
    pub fn playhead(&self) -> f64 {
        self.playhead
    }
    pub fn view_start(&self) -> f64 {
        self.view_start
    }
    pub fn view_end(&self) -> f64 {
        self.view_end
    }
    pub fn view_span(&self) -> f64 {
        self.view_end - self.view_start
    }
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }
    pub fn hover(&self) -> Option<f64> {
        self.hover
    }
    pub fn is_zoomed(&self) -> bool {
        self.view_span() < self.duration - 1e-6
    }

    /// 换素材时长，视图回到整段
    pub fn set_duration(&mut self, seconds: f64) -> bool {
        let duration = 0.0f64.max(seconds);
        let mut changed = replace(&mut self.duration, duration);
        changed |= replace(&mut self.view_start, 0.0);
        changed |= replace(&mut self.view_end, duration);
        let playhead = self.playhead.clamp(0.0, duration);
        changed |= replace(&mut self.playhead, playhead);
        changed
    }

    pub fn set_playhead(&mut self, seconds: f64) -> bool {
        let t = seconds.clamp(0.0, self.duration);
        if (t - self.playhead).abs() < 1e-6 {
            return false;
        }
        self.playhead = t;
        true
    }

    /// 替换全部片段；选中项越界时取消选中
    pub fn set_spans(&mut self, spans: Vec<Span>) -> bool {
        let mut changed = replace(&mut self.spans, spans);
        if self.selected.is_some_and(|i| i >= self.spans.len()) {
            self.selected = None;
            changed = true;
        }
        changed
    }

    pub fn set_selected(&mut self, index: Option<usize>) -> bool {
        let index = index.filter(|&i| i < self.spans.len());
        replace(&mut self.selected, index)
    }

    pub fn set_hover(&mut self, seconds: Option<f64>) -> bool {
        replace(&mut self.hover, seconds)
    }

    /// 设置可视范围，自动限制跨度和边界
    pub fn set_view(&mut self, start: f64, end: f64) -> bool {
        if self.duration <= 0.0 {
            return false;
        }
        let span = (end - start).clamp(MIN_SPAN.min(self.duration), self.duration);
        let mut s = start;
        if end - start < span {
            // 低于最小跨度时以中心扩展
            s = (start + end) / 2.0 - span / 2.0;
        }
        let s = s.clamp(0.0, self.duration - span);
        let changed = replace(&mut self.view_start, s);
        replace(&mut self.view_end, s + span) || changed
    }

    /// 以 `anchor` 为中心缩放，`factor` < 1 放大
    pub fn zoom_around(&mut self, anchor: f64, factor: f64) -> bool {
        let span = self.view_span();
        let new_span = (span * factor).clamp(MIN_SPAN.min(self.duration), self.duration);
        let ratio = if span > 0.0 { (anchor - self.view_start) / span } else { 0.5 };
        let start = anchor - ratio * new_span;
        self.set_view(start, start + new_span)
    }

    pub fn pan_by(&mut self, seconds: f64) -> bool {
        self.set_view(self.view_start + seconds, self.view_end + seconds)
    }

    pub fn center_on(&mut self, seconds: f64) -> bool {
        let span = self.view_span();
        self.set_view(seconds - span / 2.0, seconds + span / 2.0)
    }

    /// 让视图刚好容纳一段范围，两侧留 5% 边距
    pub fn fit_range(&mut self, start: f64, end: f64) -> bool {
        let pad = (end - start).max(MIN_SPAN) * 0.05;
        self.set_view(start - pad, end + pad)
    }

    pub fn show_all(&mut self) -> bool {
        self.set_view(0.0, self.duration)
    }

    /// 用户手动平移后短暂暂停自动跟随
    pub fn notify_manual_pan(&mut self) {
        self.manual_pan = Some(Instant::now());
    }

    /// 播放时视图跟随播放头
    pub fn follow_playhead(&mut self) -> bool {
        if self.manual_pan.is_some_and(|t| t.elapsed() < FOLLOW_PAUSE) {
            return false;
        }
        if self.playhead >= self.view_start && self.playhead <= self.view_end {
            return false;
        }
        let span = self.view_span();
        self.set_view(self.playhead - span * 0.1, self.playhead + span * 0.9)
    }

    /// 命中的片段序号
    pub fn span_at(&self, seconds: f64) -> Option<usize> {
        // 后添加的片段画在上层，优先命中
        self.spans.iter().rposition(|s| seconds >= s.start && seconds <= s.end.unwrap_or(s.start))
    }
}

/// 刻度档位：让可视范围内大约不超过 8 个刻度标签
pub fn tick_step(span: f64) -> f64 {
    TICK_STEPS.into_iter().find(|step| span / step <= 8.0).unwrap_or(600.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 与 QCOMPARE(double) 相同的模糊比较
    #[track_caller]
    fn close(a: f64, b: f64) {
        assert!((a - b).abs() * 1e12 <= a.abs().min(b.abs()), "{a} != {b}");
    }

    fn state(duration: f64) -> TimelineState {
        let mut s = TimelineState::new();
        s.set_duration(duration);
        s
    }

    #[test]
    fn tick_steps() {
        assert_eq!(tick_step(60.0), 10.0);
        assert_eq!(tick_step(8.0), 1.0);
        assert_eq!(tick_step(0.12), 0.02);
        assert_eq!(tick_step(3600.0), 600.0);
        assert_eq!(tick_step(100000.0), 600.0);
    }

    #[test]
    fn view_clamp_and_zoom() {
        let mut s = state(60.0);
        assert!(!s.is_zoomed());
        assert!(s.zoom_around(30.0, 0.5));
        close(s.view_start(), 15.0);
        close(s.view_end(), 45.0);
        assert!(s.is_zoomed());
        s.pan_by(100.0);
        close(s.view_end(), 60.0);
        close(s.view_start(), 30.0);
        assert!(!s.pan_by(100.0)); // 已到边界，没有变化
        s.zoom_around(50.0, 0.0001);
        assert!((s.view_span() - MIN_SPAN).abs() < 1e-9);
        s.show_all();
        close(s.view_span(), 60.0);
        s.fit_range(10.0, 20.0);
        close(s.view_start(), 9.5);
        close(s.view_end(), 20.5);
    }

    #[test]
    fn span_hit_test() {
        let mut s = state(10.0);
        let span = |start, end| Span { start, end, ..Default::default() };
        s.set_spans(vec![span(1.0, Some(3.0)), span(2.0, Some(5.0)), span(7.0, None)]);
        assert_eq!(s.span_at(1.5), Some(0));
        assert_eq!(s.span_at(2.5), Some(1)); // 重叠时后添加的优先
        assert_eq!(s.span_at(6.0), None);
        assert_eq!(s.span_at(7.0), Some(2)); // 未设终点的片段只命中起点
    }

    #[test]
    fn follow_playhead() {
        let mut s = state(60.0);
        s.set_view(0.0, 10.0);
        s.set_playhead(12.0);
        s.follow_playhead();
        assert!(s.view_start() <= 12.0 && s.view_end() >= 12.0);
        s.notify_manual_pan();
        s.set_view(40.0, 50.0);
        s.follow_playhead(); // 手动平移后暂停跟随
        close(s.view_start(), 40.0);
    }
}
