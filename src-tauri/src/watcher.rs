use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use crate::sessions::WatchRoots;
use notify::{RecommendedWatcher, Watcher};
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use crate::backend::BackendState;

const DEBOUNCE: Duration = Duration::from_millis(350);
const MAX_BATCH_WAIT: Duration = Duration::from_secs(2);
/// 刷新收尾时已有事件排队的，等出现这么长的安静窗口再刷新下一次。
const QUIET_WINDOW: Duration = Duration::from_secs(2);
/// 持续写入等不到安静窗口时的上限：会话活跃期间刷新至多每隔这么久一次。
const MAX_QUIET_WAIT: Duration = Duration::from_secs(15);

// 保留去抖，但连续写入也必须定期交付，不能无限等待安静窗口。
fn collect_paths(
    first: PathBuf,
    mut receive: impl FnMut(Duration) -> Option<PathBuf>,
    mut elapsed: impl FnMut() -> Duration,
) -> BTreeSet<PathBuf> {
    let mut paths = BTreeSet::from([first]);
    loop {
        let remaining = MAX_BATCH_WAIT.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        match receive(DEBOUNCE.min(remaining)) {
            Some(path) => {
                paths.insert(path);
            }
            None => break,
        }
    }
    paths
}

/// 刷新期间积压的事件先攒着：写入还在继续时等待，出现安静窗口再交付，
/// 持续写入则最多等 `MAX_QUIET_WAIT`。没有这一步，活跃会话的每次写入都会让
/// 刷新背靠背地排下去。
fn wait_for_quiet(
    first: PathBuf,
    mut receive: impl FnMut(Duration) -> Option<PathBuf>,
    mut elapsed: impl FnMut() -> Duration,
) -> BTreeSet<PathBuf> {
    let mut paths = BTreeSet::from([first]);
    loop {
        let remaining = MAX_QUIET_WAIT.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        let Some(path) = receive(QUIET_WINDOW.min(remaining)) else {
            break;
        };
        paths.insert(path);
    }
    paths
}

pub struct WatcherState {
    sender: mpsc::Sender<PathBuf>,
    watcher: Mutex<Option<(RecommendedWatcher, WatchRoots)>>,
    last_error: Mutex<Option<String>>,
}

impl WatcherState {
    /// 重新注册监听目录。新 watcher 注册成功后才替换旧 watcher，
    /// 失败时保留原有监听不变。
    /// 目录与当前一致时直接跳过，避免重复重建 watcher。
    pub fn rewatch(&self, roots: &WatchRoots) -> Result<(), String> {
        let mut guard = self
            .watcher
            .lock()
            .map_err(|_| "文件监听状态已损坏".to_string())?;
        if let Some((_, watched)) = guard.as_ref()
            && watched == roots
        {
            *self
                .last_error
                .lock()
                .map_err(|_| "文件监听错误状态已损坏".to_string())? = None;
            return Ok(());
        }
        match arm_watcher(&self.sender, roots) {
            Ok(next) => {
                *guard = Some(next);
                *self
                    .last_error
                    .lock()
                    .map_err(|_| "文件监听错误状态已损坏".to_string())? = None;
                Ok(())
            }
            Err(error) => {
                *self
                    .last_error
                    .lock()
                    .map_err(|_| "文件监听错误状态已损坏".to_string())? = Some(error.clone());
                Err(error)
            }
        }
    }

    pub fn status(&self) -> Value {
        let (active, root_count) = self
            .watcher
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|(_, roots)| (true, roots.len())))
            .unwrap_or((false, 0));
        let last_error = self.last_error.lock().ok().and_then(|value| value.clone());
        json!({
            "active": active,
            "root_count": root_count,
            "last_error": last_error,
        })
    }
}

fn arm_watcher(
    sender: &mpsc::Sender<PathBuf>,
    roots: &WatchRoots,
) -> Result<(RecommendedWatcher, WatchRoots), String> {
    let event_sender = sender.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event {
            for path in event.paths {
                let _ = event_sender.send(path);
            }
        }
    })
    .map_err(|error| error.to_string())?;
    for (root, mode) in roots {
        watcher
            .watch(root, *mode)
            .map_err(|error| format!("无法监听会话目录 {}：{error}", root.display()))?;
    }
    Ok((watcher, roots.clone()))
}

/// 启动监听。注册失败只记录告警并返回未 armed 的状态（应用仍可启动，
/// 后续重新保存设置时会再次尝试），避免坏配置让应用无法完成初始化。
pub fn start(app: &AppHandle) -> WatcherState {
    let roots = app
        .state::<BackendState>()
        .watch_roots()
        .unwrap_or_else(|error| {
            eprintln!("获取会话监听目录失败：{error}");
            WatchRoots::new()
        });
    let (sender, receiver) = mpsc::channel();
    let (watcher, last_error) = match arm_watcher(&sender, &roots) {
        Ok(watcher) => (Some(watcher), None),
        Err(error) => {
            eprintln!("启动文件监听失败（会话变更将不会自动刷新）：{error}");
            (None, Some(error))
        }
    };

    let app_handle = app.clone();
    thread::spawn(move || {
        let mut pending = None;
        loop {
            let paths = match pending.take() {
                Some(paths) => paths,
                None => match receiver.recv() {
                    Ok(path) => {
                        let started = Instant::now();
                        collect_paths(
                            path,
                            |timeout| receiver.recv_timeout(timeout).ok(),
                            || started.elapsed(),
                        )
                    }
                    Err(_) => break,
                },
            };
            if let Err(error) = app_handle
                .state::<BackendState>()
                .refresh_paths_and_emit(&app_handle, &paths)
            {
                eprintln!("刷新会话失败：{error}");
            }
            // 刷新期间积压的事件不紧接着再扫：等写入安静下来。
            if let Ok(next) = receiver.try_recv() {
                let waited = Instant::now();
                pending = Some(wait_for_quiet(
                    next,
                    |timeout| receiver.recv_timeout(timeout).ok(),
                    || waited.elapsed(),
                ));
            }
        }
    });
    WatcherState {
        sender,
        watcher: Mutex::new(watcher),
        last_error: Mutex::new(last_error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn 连续事件达到上限即刷新且后续事件留给下一批() {
        let clock = Cell::new(Duration::ZERO);
        let received = Cell::new(0);
        let paths = collect_paths(
            PathBuf::from("first"),
            |timeout| {
                assert!(timeout <= DEBOUNCE);
                clock.set(clock.get() + timeout.min(Duration::from_millis(100)));
                received.set(received.get() + 1);
                Some(PathBuf::from("changed"))
            },
            || clock.get(),
        );
        assert_eq!(clock.get(), MAX_BATCH_WAIT);
        assert_eq!(received.get(), 20);
        assert_eq!(
            paths,
            BTreeSet::from([PathBuf::from("first"), PathBuf::from("changed")])
        );
    }

    #[test]
    fn 安静窗口结束后立即交付首个事件() {
        let paths = collect_paths(
            PathBuf::from("first"),
            |timeout| {
                assert_eq!(timeout, DEBOUNCE);
                None
            },
            || Duration::ZERO,
        );
        assert_eq!(paths, BTreeSet::from([PathBuf::from("first")]));
    }

    #[test]
    fn 刷新后写入安静即交付积压的首个事件() {
        let next = wait_for_quiet(
            PathBuf::from("first"),
            |timeout| {
                assert_eq!(timeout, QUIET_WINDOW);
                None
            },
            || Duration::ZERO,
        );
        assert_eq!(next, BTreeSet::from([PathBuf::from("first")]));
    }

    #[test]
    fn 刷新后持续写入时最多等待上限并保留每条不同路径() {
        let clock = Cell::new(Duration::ZERO);
        let next = wait_for_quiet(
            PathBuf::from("first"),
            |timeout| {
                assert!(timeout <= QUIET_WINDOW);
                clock.set(clock.get() + Duration::from_secs(1));
                Some(PathBuf::from("later"))
            },
            || clock.get(),
        );
        assert_eq!(
            next,
            BTreeSet::from([PathBuf::from("first"), PathBuf::from("later")])
        );
        assert_eq!(clock.get(), MAX_QUIET_WAIT);
    }
}
