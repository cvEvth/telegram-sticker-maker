//! 后台线程池。后排队的缩略图先做，这样滚动时眼前的画面最先出来。

use std::sync::Arc;

use parking_lot::{Condvar, Mutex};

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Queue {
    waiting: Vec<Job>,
    closed: bool,
}

pub struct Pool {
    shared: Arc<(Mutex<Queue>, Condvar)>,
}

impl Pool {
    pub fn new(name: &str, threads: usize) -> Self {
        let shared: Arc<(Mutex<Queue>, Condvar)> = Arc::default();
        for i in 0..threads {
            let shared = shared.clone();
            let run = move || {
                loop {
                    let job = {
                        let mut q = shared.0.lock();
                        loop {
                            if q.closed {
                                return;
                            }
                            if let Some(job) = q.waiting.pop() {
                                break job;
                            }
                            shared.1.wait(&mut q);
                        }
                    };
                    job();
                }
            };
            std::thread::Builder::new().name(format!("{name}{i}")).spawn(run).expect("无法创建线程");
        }
        Self { shared }
    }

    pub fn run(&self, job: impl FnOnce() + Send + 'static) {
        self.shared.0.lock().waiting.push(Box::new(job));
        self.shared.1.notify_one();
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shared.0.lock().closed = true;
        self.shared.1.notify_all();
    }
}
