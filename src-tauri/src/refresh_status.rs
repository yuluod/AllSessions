//! 刷新期间向界面公布的状态。
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::backend::lock_error;

/// 一轮刷新期间向界面公布的状态：`scanning` 随搜索结果返回，`progress` 由前端
/// 轮询 `index-status` 读取。
///
/// 全量刷新一开始就公布「扫描中」。监听触发的局部刷新先不公布，超过阈值仍在
/// 进行才公布：会话文件的每次写入都会触发局部刷新，短刷新不值得让进度条闪一下。
/// 两者收尾相同，都回到「就绪」或「出错」。
///
/// 同时涉及标志与进度的写入都在同一把进度锁内完成，所以公布线程与收尾无论谁
/// 先拿到锁，最终状态都由收尾决定，不会留下「已就绪却仍在扫描」。
#[derive(Clone)]
pub(crate) struct RefreshStatus {
    scanning: Arc<AtomicBool>,
    progress: Arc<Mutex<Value>>,
}

/// 一轮局部刷新的收尾标记：公布线程据此判断本轮是否仍在进行。
#[derive(Clone)]
pub(crate) struct RefreshTicket {
    status: RefreshStatus,
    finished: Arc<AtomicBool>,
}

impl Default for RefreshStatus {
    fn default() -> Self {
        Self {
            scanning: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Mutex::new(json!({"phase":"ready"}))),
        }
    }
}

impl RefreshStatus {
    /// 应用启动、首次扫描尚未结束时的状态。
    pub fn scanning() -> Self {
        Self {
            scanning: Arc::new(AtomicBool::new(true)),
            progress: Arc::new(Mutex::new(json!({"phase":"scanning"}))),
        }
    }

    pub fn is_scanning(&self) -> bool {
        self.scanning.load(Ordering::SeqCst)
    }

    /// 进度句柄，供 MCP 原型直接读取。
    #[cfg(feature = "mcp-prototype")]
    pub fn progress_handle(&self) -> Arc<Mutex<Value>> {
        Arc::clone(&self.progress)
    }

    pub fn progress(&self) -> Result<Value, String> {
        self.progress
            .lock()
            .map(|progress| progress.clone())
            .map_err(lock_error)
    }

    /// 全量刷新：立即公布「扫描中」。
    pub(crate) fn announce_full(&self) -> Result<(), String> {
        let mut progress = self.progress.lock().map_err(lock_error)?;
        self.scanning.store(true, Ordering::SeqCst);
        *progress = json!({"phase":"scanning"});
        Ok(())
    }

    /// 局部刷新开始：先不公布，只登记本轮。
    pub(crate) fn ticket(&self) -> RefreshTicket {
        RefreshTicket {
            status: self.clone(),
            finished: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 写索引进度。调用方先确认本轮已公布，未公布的短刷新不产生状态变化。
    pub(crate) fn set_progress(&self, progress: Value) -> Result<(), String> {
        *self.progress.lock().map_err(lock_error)? = progress;
        Ok(())
    }

    /// 本轮仍在进行才公布「扫描中」；判断与写入在同一把锁内。
    fn announce_unless(&self, finished: &AtomicBool) -> bool {
        let Ok(mut progress) = self.progress.lock() else {
            return false;
        };
        if finished.load(Ordering::SeqCst) {
            return false;
        }
        self.scanning.store(true, Ordering::SeqCst);
        *progress = json!({"phase":"scanning"});
        true
    }

    /// 收尾：清标志、写最终状态、标记本轮结束。三步在同一把锁内完成——公布
    /// 线程要么先于收尾拿到锁（随后被整体覆盖），要么看到标记后不再写入。
    /// 标志若在锁外先清，公布线程可能夹在中间把它重新置位而无人再清。
    pub(crate) fn finish(
        &self,
        ticket: Option<&RefreshTicket>,
        error: Option<&str>,
        elapsed: Duration,
    ) -> Result<bool, String> {
        let mut progress = self.progress.lock().map_err(lock_error)?;
        let was_scanning = self.scanning.swap(false, Ordering::SeqCst);
        *progress = json!({
            "phase": if error.is_some() { "error" } else { "ready" },
            "error": error,
            "elapsed_ms": elapsed.as_millis()
        });
        if let Some(ticket) = ticket {
            ticket.finished.store(true, Ordering::SeqCst);
        }
        Ok(was_scanning)
    }
}

impl RefreshTicket {
    /// 在另一线程上等到 `started + slow`，届时本轮尚未收尾才公布「扫描中」。
    pub(crate) fn announce_after(
        self,
        started: Instant,
        slow: Duration,
        on_announce: impl FnOnce() + Send + 'static,
    ) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            let remaining = slow.saturating_sub(started.elapsed());
            if !remaining.is_zero() {
                thread::sleep(remaining);
            }
            let Self { status, finished } = self;
            if status.announce_unless(&finished) {
                on_announce();
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn phase(status: &RefreshStatus) -> String {
        status.progress().unwrap()["phase"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn 全量刷新立即公布并在收尾时回到就绪() {
        let status = RefreshStatus::scanning();
        assert!(status.is_scanning());
        status.announce_full().unwrap();
        assert_eq!(phase(&status), "scanning");
        status
            .set_progress(json!({"phase":"indexing","processed":1,"total":2}))
            .unwrap();
        assert_eq!(phase(&status), "indexing");
        status.finish(None, None, Duration::from_millis(5)).unwrap();
        assert!(!status.is_scanning());
        let progress = status.progress().unwrap();
        assert_eq!(progress["phase"], "ready");
        assert_eq!(progress["elapsed_ms"], 5);
    }

    #[test]
    fn 局部刷新收尾先于公布时公布不再生效() {
        let status = RefreshStatus::default();
        let ticket = status.ticket();
        assert!(!status.is_scanning());
        status.finish(Some(&ticket), None, Duration::ZERO).unwrap();
        assert!(!status.announce_unless(&ticket.finished));
        assert!(!status.is_scanning());
        assert_eq!(phase(&status), "ready");
    }

    #[test]
    fn 局部刷新超过阈值后公布并由收尾覆盖() {
        let status = RefreshStatus::default();
        let ticket = status.ticket();
        let (sender, receiver) = mpsc::channel();
        ticket
            .clone()
            .announce_after(Instant::now(), Duration::from_millis(20), move || {
                sender.send(()).unwrap();
            });
        receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(status.is_scanning());
        assert_eq!(phase(&status), "scanning");
        assert!(status.finish(Some(&ticket), None, Duration::ZERO).unwrap());
        assert!(!status.is_scanning());
        assert_eq!(phase(&status), "ready");
    }

    #[test]
    fn 局部刷新在阈值内收尾则始终不公布() {
        let status = RefreshStatus::default();
        let ticket = status.ticket();
        assert!(!status.finish(Some(&ticket), None, Duration::ZERO).unwrap());
        ticket
            .announce_after(Instant::now(), Duration::ZERO, || {
                panic!("已收尾的局部刷新不应发送通知");
            })
            .join()
            .unwrap();
        assert!(!status.is_scanning());
        assert_eq!(phase(&status), "ready");
    }

    #[test]
    fn 收尾带错误时公布错误而不停留在扫描中() {
        let status = RefreshStatus::scanning();
        status
            .finish(None, Some("磁盘已满"), Duration::ZERO)
            .unwrap();
        assert!(!status.is_scanning());
        let progress = status.progress().unwrap();
        assert_eq!(progress["phase"], "error");
        assert_eq!(progress["error"], "磁盘已满");
    }

    #[test]
    fn 收尾拿到进度锁之前不清扫描标志() {
        let status = RefreshStatus::default();
        let ticket = status.ticket();
        status.announce_unless(&ticket.finished);
        // 模拟公布线程正持有进度锁：收尾只能等锁，标志不能被提前清掉。
        let held = status.progress.lock().unwrap();
        let (sender, receiver) = mpsc::channel();
        let other = status.clone();
        let other_ticket = ticket.clone();
        thread::spawn(move || {
            let _ = other.finish(Some(&other_ticket), None, Duration::ZERO);
            let _ = sender.send(());
        });
        assert!(receiver.recv_timeout(Duration::from_millis(50)).is_err());
        assert!(status.is_scanning());
        drop(held);
        receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!status.is_scanning());
        assert_eq!(phase(&status), "ready");
    }

    #[test]
    fn 延迟公布线程与收尾并发时不留下扫描中() {
        for _ in 0..50 {
            let status = RefreshStatus::default();
            let ticket = status.ticket();
            let timer = ticket
                .clone()
                .announce_after(Instant::now(), Duration::ZERO, || {});
            status.finish(Some(&ticket), None, Duration::ZERO).unwrap();
            timer.join().unwrap();
            assert!(!status.is_scanning());
            assert_eq!(phase(&status), "ready");
        }
    }
}
