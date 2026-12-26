//! 预览的声音输出。画面用系统时钟计时，声音按同一时钟校准。

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;

/// 播放时钟：`base` 是 `since` 时刻的位置
#[derive(Clone, Copy)]
pub struct Clock {
    pub base: f64,
    pub since: Instant,
    pub speed: f64,
    pub running: bool,
}

impl Clock {
    pub fn now(&self) -> f64 {
        if self.running { self.base + self.since.elapsed().as_secs_f64() * self.speed } else { self.base }
    }
}

/// 等待播放的双声道样本（已按倍速处理）
pub struct Queue {
    pub samples: VecDeque<f32>,
    /// 队首样本对应的时钟位置
    pub front: f64,
    pub clock: Clock,
    pub volume: f32,
    pub rate: i32,
}

impl Queue {
    fn step(&self) -> f64 {
        self.clock.speed / f64::from(self.rate)
    }

    /// 队尾之后的时钟位置
    pub fn tail(&self) -> f64 {
        self.front + (self.samples.len() / 2) as f64 * self.step()
    }

    pub fn clear(&mut self) {
        self.samples.clear();
    }

    /// 接上一段声音；与队尾有空隙时补静音，有重叠时丢掉重叠部分
    pub fn append(&mut self, at: f64, samples: &[f32]) {
        if self.samples.is_empty() {
            self.front = at;
        }
        let gap = ((at - self.tail()) / self.step()).round() as i64;
        // 不到 10 毫秒的误差直接接上，听不出来
        let slack = i64::from(self.rate) / 100;
        if gap > slack {
            self.samples.extend(std::iter::repeat_n(0.0, gap.min(i64::from(self.rate) * 2) as usize * 2));
        }
        let skip = if gap < -slack { (-gap) as usize * 2 } else { 0 };
        self.samples.extend(samples.iter().skip(skip));
    }

    /// 填充一段输出；`ahead` 为这段声音离真正响起还有多久
    fn fill(&mut self, out: &mut [f32], channels: usize, ahead: f64) {
        out.fill(0.0);
        if !self.clock.running || self.samples.is_empty() {
            return;
        }
        let due = self.clock.now() + ahead * self.clock.speed;
        let step = self.step();
        let mut offset = 0;
        let late = due - self.front;
        if late > 0.06 {
            let drop = ((late / step) as usize * 2).min(self.samples.len());
            self.samples.drain(..drop);
            self.front += (drop / 2) as f64 * step;
        } else if late < -0.02 {
            offset = (-late / step) as usize;
        }
        for frame in out.chunks_exact_mut(channels).skip(offset) {
            let (Some(l), Some(r)) = (self.samples.pop_front(), self.samples.pop_front()) else { break };
            self.front += step;
            let (l, r) = (l * self.volume, r * self.volume);
            match frame {
                [mono] => *mono = (l + r) / 2.0,
                [a, b, ..] => (*a, *b) = (l, r),
                [] => {}
            }
        }
    }
}

pub struct Speaker {
    pub queue: Arc<Mutex<Queue>>,
    _stream: cpal::Stream,
}

impl Speaker {
    /// 打开默认输出设备；没有声卡时返回 None，画面照常播放
    pub fn open(clock: Clock, volume: f32) -> Option<Self> {
        let device = cpal::default_host().default_output_device()?;
        let supported = device.default_output_config().ok()?;
        let config: cpal::StreamConfig = supported.config();
        let (rate, channels) = (config.sample_rate as i32, config.channels as usize);
        let queue = Arc::new(Mutex::new(Queue { samples: VecDeque::new(), front: 0.0, clock, volume, rate }));
        let shared = queue.clone();
        let stream = device
            .build_output_stream(
                config,
                move |out: &mut [f32], info: &cpal::OutputCallbackInfo| {
                    let stamp = info.timestamp();
                    let ahead = stamp.playback.duration_since(stamp.callback).as_secs_f64();
                    shared.lock().fill(out, channels, ahead.min(0.5));
                },
                |e| log::warn!("声音输出: {e}"),
                None,
            )
            .map_err(|e| log::warn!("无法打开声音设备: {e}"))
            .ok()?;
        stream.play().ok()?;
        Some(Self { queue, _stream: stream })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(running: bool) -> Queue {
        let clock = Clock { base: 0.0, since: Instant::now(), speed: 1.0, running };
        Queue { samples: VecDeque::new(), front: 0.0, clock, volume: 1.0, rate: 1000 }
    }

    #[test]
    fn append_fills_gaps_and_drops_overlap() {
        let mut q = queue(false);
        q.append(1.0, &[1.0; 200]);
        assert!((q.tail() - 1.1).abs() < 1e-9);
        q.append(1.15, &[1.0; 100]); // 50 毫秒空隙
        assert_eq!(q.samples.len(), 200 + 100 + 100);
        q.append(1.18, &[1.0; 100]); // 重叠 20 毫秒
        assert_eq!(q.samples.len(), 400 + 60);
        q.append(q.tail() + 0.004, &[1.0; 2]); // 小误差直接接上
        assert_eq!(q.samples.len(), 462);
    }

    #[test]
    fn fill_waits_and_catches_up() {
        let mut q = queue(false);
        q.append(0.0, &[0.5; 400]);
        let mut out = [9.0; 20];
        q.fill(&mut out, 2, 0.0);
        assert_eq!(out, [0.0; 20], "暂停时输出静音且不消耗");
        assert_eq!(q.samples.len(), 400);

        let mut q = queue(true);
        q.append(0.05, &[0.5; 400]);
        let mut out = [0.0; 200];
        q.fill(&mut out, 2, 0.0);
        assert_eq!(out[0], 0.0, "还没到时间先静音");
        assert_eq!(out[199], 0.5);

        let mut q = queue(true);
        q.append(-0.1, &[0.5; 400]);
        q.fill(&mut [0.0; 2], 2, 0.0);
        assert!(q.samples.len() <= 200, "落后时丢掉过期的声音");
    }
}
