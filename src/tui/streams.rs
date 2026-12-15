//! 内核的四路实时数据：流量、内存、连接、日志。
//!
//! 每一路由一个常驻任务维护 WebSocket 连接，内核重启或连接断开后自动重连。
//! 收到的数据写进共享状态，界面按帧读取。

use crate::{
    core::{CoreManager, handle::Handle},
    utils::format,
};
use mihomo_api::models::LogLevel;
use parking_lot::Mutex;
use serde::Deserialize;
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, mpsc};

pub(crate) const HISTORY_POINTS: usize = 240;
const MAX_LOGS: usize = 2000;
const RETRY_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Default)]
pub(crate) struct ConnRow {
    pub id: String,
    pub host: String,
    pub download: u64,
    pub upload: u64,
    pub download_speed: u64,
    pub upload_speed: u64,
    pub chains: String,
    pub rule: String,
    pub process: String,
    pub start: String,
    pub source: String,
    pub destination: String,
    pub kind: String,
}

#[derive(Debug, Clone)]
pub(crate) struct LogEntry {
    pub time: String,
    pub level: String,
    pub payload: String,
}

#[derive(Debug, Default)]
pub(crate) struct LiveData {
    pub up: u64,
    pub down: u64,
    pub up_history: VecDeque<u64>,
    pub down_history: VecDeque<u64>,
    pub memory: u64,
    pub upload_total: u64,
    pub download_total: u64,
    pub connections: Vec<ConnRow>,
    pub logs: VecDeque<LogEntry>,
    /// 累计收到的日志条数。`logs` 里第 i 条的序号是 `logs_total - logs.len() + i`，
    /// 日志页用它在旧日志被挤掉后仍然停在同一条上。
    pub logs_total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LogFilter {
    Debug,
    Info,
    Warning,
    Error,
}

impl LogFilter {
    pub(crate) const ALL: [Self; 4] = [Self::Debug, Self::Info, Self::Warning, Self::Error];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Debug => "Debug",
            Self::Info => "Info",
            Self::Warning => "Warn",
            Self::Error => "Error",
        }
    }

    /// 写进 `verge.yaml` 的名字。
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warning => "warn",
            Self::Error => "error",
        }
    }

    pub(crate) fn from_name(name: &str) -> Self {
        match name {
            "debug" => Self::Debug,
            "warn" | "warning" => Self::Warning,
            "error" => Self::Error,
            _ => Self::Info,
        }
    }

    fn api_level(self) -> LogLevel {
        match self {
            Self::Debug => LogLevel::DEBUG,
            Self::Info => LogLevel::INFO,
            Self::Warning => LogLevel::WARNING,
            Self::Error => LogLevel::ERROR,
        }
    }

    fn from_index(index: u8) -> Self {
        Self::ALL[usize::from(index).min(Self::ALL.len() - 1)]
    }

    fn index(self) -> u8 {
        Self::ALL.iter().position(|level| *level == self).unwrap_or(1) as u8
    }

    /// 某个等级的日志在当前等级下是否显示。换等级之前收到的日志也按这个规则筛。
    pub(crate) fn admits(self, level: &str) -> bool {
        Self::from_name(level).index() >= self.index()
    }
}

pub(crate) struct Live {
    pub data: Mutex<LiveData>,
    dirty: AtomicBool,
    log_level: AtomicU8,
    log_level_changed: Notify,
    logs_paused: AtomicBool,
}

impl Live {
    pub(crate) fn new(log_level: LogFilter) -> Arc<Self> {
        Arc::new(Self {
            data: Mutex::new(LiveData::default()),
            dirty: AtomicBool::new(false),
            log_level: AtomicU8::new(log_level.index()),
            log_level_changed: Notify::new(),
            logs_paused: AtomicBool::new(false),
        })
    }

    pub(crate) fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    pub(crate) fn log_level(&self) -> LogFilter {
        LogFilter::from_index(self.log_level.load(Ordering::Acquire))
    }

    /// 换日志等级。日志流会用新的等级重新连接。
    pub(crate) fn set_log_level(&self, level: LogFilter) {
        self.log_level.store(level.index(), Ordering::Release);
        self.log_level_changed.notify_one();
    }

    pub(crate) fn logs_paused(&self) -> bool {
        self.logs_paused.load(Ordering::Acquire)
    }

    pub(crate) fn set_logs_paused(&self, paused: bool) {
        self.logs_paused.store(paused, Ordering::Release);
    }

    pub(crate) fn clear_logs(&self) {
        self.data.lock().logs.clear();
        self.mark_dirty();
    }

    /// 内核停止后清掉瞬时数据，避免界面上留着旧的速度和连接。
    pub(crate) fn core_stopped(&self) {
        let mut data = self.data.lock();
        data.up = 0;
        data.down = 0;
        data.memory = 0;
        data.connections.clear();
        drop(data);
        self.mark_dirty();
    }

    fn on_traffic(&self, text: &str) {
        #[derive(Deserialize)]
        struct Traffic {
            #[serde(default)]
            up: u64,
            #[serde(default)]
            down: u64,
        }
        let Ok(traffic) = serde_json::from_str::<Traffic>(text) else {
            return;
        };
        let mut data = self.data.lock();
        data.up = traffic.up;
        data.down = traffic.down;
        push_point(&mut data.up_history, traffic.up);
        push_point(&mut data.down_history, traffic.down);
        drop(data);
        self.mark_dirty();
    }

    fn on_memory(&self, text: &str) {
        #[derive(Deserialize)]
        struct Memory {
            #[serde(default)]
            inuse: u64,
        }
        let Ok(memory) = serde_json::from_str::<Memory>(text) else {
            return;
        };
        // 内核刚启动时会先报一个 0。
        if memory.inuse > 0 {
            self.data.lock().memory = memory.inuse;
            self.mark_dirty();
        }
    }

    fn on_connections(&self, text: &str) {
        let Ok(snapshot) = serde_json::from_str::<RawConnections>(text) else {
            return;
        };
        let mut data = self.data.lock();
        let previous: HashMap<&str, (u64, u64)> = data
            .connections
            .iter()
            .map(|row| (row.id.as_str(), (row.upload, row.download)))
            .collect();
        let rows = snapshot
            .connections
            .unwrap_or_default()
            .into_iter()
            .map(|raw| {
                let (upload_speed, download_speed) = previous.get(raw.id.as_str()).map_or((0, 0), |(up, down)| {
                    (raw.upload.saturating_sub(*up), raw.download.saturating_sub(*down))
                });
                raw.into_row(upload_speed, download_speed)
            })
            .collect();
        drop(previous);
        data.connections = rows;
        data.upload_total = snapshot.upload_total;
        data.download_total = snapshot.download_total;
        drop(data);
        self.mark_dirty();
    }

    fn on_log(&self, text: &str) {
        #[derive(Deserialize)]
        struct Log {
            #[serde(rename = "type", default)]
            level: String,
            #[serde(default)]
            payload: String,
        }
        if self.logs_paused() {
            return;
        }
        let Ok(log) = serde_json::from_str::<Log>(text) else {
            return;
        };
        let mut data = self.data.lock();
        if data.logs.len() >= MAX_LOGS {
            data.logs.pop_front();
        }
        data.logs.push_back(LogEntry {
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            level: log.level,
            payload: log.payload,
        });
        data.logs_total += 1;
        drop(data);
        self.mark_dirty();
    }
}

fn push_point(history: &mut VecDeque<u64>, value: u64) {
    if history.len() >= HISTORY_POINTS {
        history.pop_front();
    }
    history.push_back(value);
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawConnections {
    download_total: u64,
    upload_total: u64,
    connections: Option<Vec<RawConnection>>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawConnection {
    id: String,
    metadata: RawMetadata,
    upload: u64,
    download: u64,
    start: String,
    chains: Vec<String>,
    rule: String,
    rule_payload: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct RawMetadata {
    network: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "sourceIP")]
    source_ip: String,
    #[serde(rename = "destinationIP")]
    destination_ip: String,
    source_port: String,
    destination_port: String,
    host: String,
    process: String,
    remote_destination: String,
}

fn host_port(host: &str, port: &str) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

impl RawConnection {
    fn into_row(self, upload_speed: u64, download_speed: u64) -> ConnRow {
        let meta = self.metadata;
        let target = if meta.host.is_empty() {
            meta.destination_ip.as_str()
        } else {
            meta.host.as_str()
        };
        let destination = if meta.destination_ip.is_empty() {
            meta.remote_destination.clone()
        } else {
            host_port(&meta.destination_ip, &meta.destination_port)
        };
        // 内核给出的链路是从出口到入口，界面上按入口到出口显示。
        let chains = self
            .chains
            .iter()
            .rev()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" → ");
        let rule = if self.rule_payload.is_empty() {
            self.rule
        } else {
            format!("{}({})", self.rule, self.rule_payload)
        };
        ConnRow {
            id: self.id,
            host: host_port(target, &meta.destination_port),
            download: self.download,
            upload: self.upload,
            download_speed,
            upload_speed,
            chains,
            rule,
            process: meta.process,
            start: self.start,
            source: host_port(&meta.source_ip, &meta.source_port),
            destination,
            kind: format!("{}({})", meta.kind, meta.network),
        }
    }
}

impl ConnRow {
    /// 连接已经持续的时间，如 `12s`、`3m`、`2h`。
    pub(crate) fn age(&self) -> String {
        format::seconds_since(&self.start).map_or_else(String::new, format::duration_short)
    }
}

/// 维护一路 WebSocket。`connect` 拿到的发送端要放进消息回调里：
/// 连接结束时回调被丢弃，接收端随之关闭，这里据此得知需要重连。
async fn run_stream<C, Fut, T>(live: Arc<Live>, name: &'static str, connect: C)
where
    C: Fn(Arc<Live>, mpsc::Sender<()>) -> Fut,
    Fut: Future<Output = mihomo_api::Result<T>>,
{
    loop {
        if Handle::global().is_exiting() {
            return;
        }
        if !CoreManager::global().is_running() {
            tokio::time::sleep(RETRY_DELAY / 2).await;
            continue;
        }
        let (alive, mut closed) = mpsc::channel::<()>(1);
        match connect(Arc::clone(&live), alive).await {
            Ok(_) => {
                let _ = closed.recv().await;
                log::debug!(target: "app", "{name} stream closed");
            }
            Err(error) => log::debug!(target: "app", "{name} stream failed to connect: {error}"),
        }
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

async fn run_log_stream(live: Arc<Live>) {
    loop {
        if Handle::global().is_exiting() {
            return;
        }
        if !CoreManager::global().is_running() {
            tokio::time::sleep(RETRY_DELAY / 2).await;
            continue;
        }
        let (alive, mut closed) = mpsc::channel::<()>(1);
        let sink = Arc::clone(&live);
        let connected = Handle::mihomo()
            .ws_logs(live.log_level().api_level(), move |text| {
                let _alive = &alive;
                sink.on_log(text);
                true
            })
            .await;
        match connected {
            Ok(id) => {
                tokio::select! {
                    _ = closed.recv() => {}
                    () = live.log_level_changed.notified() => {
                        let _ = Handle::mihomo().disconnect(id, Some(200)).await;
                        continue;
                    }
                }
            }
            Err(error) => log::debug!(target: "app", "log stream failed to connect: {error}"),
        }
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

pub(crate) fn spawn(live: &Arc<Live>) {
    tokio::spawn(run_stream(Arc::clone(live), "traffic", |live, alive| async move {
        Handle::mihomo()
            .ws_traffic(move |text| {
                let _alive = &alive;
                live.on_traffic(text);
                true
            })
            .await
    }));
    tokio::spawn(run_stream(Arc::clone(live), "memory", |live, alive| async move {
        Handle::mihomo()
            .ws_memory(move |text| {
                let _alive = &alive;
                live.on_memory(text);
                true
            })
            .await
    }));
    tokio::spawn(run_stream(Arc::clone(live), "connections", |live, alive| async move {
        Handle::mihomo()
            .ws_connections(move |text| {
                let _alive = &alive;
                live.on_connections(text);
                true
            })
            .await
    }));
    tokio::spawn(run_log_stream(Arc::clone(live)));
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = r#"{"downloadTotal":100,"uploadTotal":10,"connections":[
        {"id":"a","upload":10,"download":100,"start":"2026-01-01T00:00:00Z","chains":["Node","Proxy"],
         "rule":"DomainSuffix","rulePayload":"example.com",
         "metadata":{"network":"tcp","type":"HTTPS","sourceIP":"127.0.0.1","sourcePort":"5000",
                     "destinationIP":"1.2.3.4","destinationPort":"443","host":"example.com","process":"curl"}}]}"#;
    const SECOND: &str = r#"{"downloadTotal":400,"uploadTotal":30,"connections":[
        {"id":"a","upload":30,"download":400,"start":"2026-01-01T00:00:00Z","chains":["Node","Proxy"],
         "rule":"Match","rulePayload":"",
         "metadata":{"network":"udp","type":"Socks5","sourceIP":"::1","sourcePort":"5000",
                     "destinationIP":"","destinationPort":"53","host":"","process":""}}]}"#;

    #[test]
    fn connection_speed_is_the_difference_between_two_snapshots() {
        let live = Live::new(LogFilter::Info);
        live.on_connections(FIRST);
        {
            let data = live.data.lock();
            let row = &data.connections[0];
            assert_eq!((row.upload_speed, row.download_speed), (0, 0));
            assert_eq!(row.host, "example.com:443");
            assert_eq!(row.chains, "Proxy → Node");
            assert_eq!(row.rule, "DomainSuffix(example.com)");
            assert_eq!(row.kind, "HTTPS(tcp)");
            assert_eq!(row.destination, "1.2.3.4:443");
        }
        live.on_connections(SECOND);
        let data = live.data.lock();
        let row = &data.connections[0];
        assert_eq!((row.upload_speed, row.download_speed), (20, 300));
        assert_eq!(row.rule, "Match");
        assert_eq!(row.source, "[::1]:5000");
        assert_eq!((data.upload_total, data.download_total), (30, 400));
    }

    #[test]
    fn traffic_history_is_bounded() {
        let live = Live::new(LogFilter::Info);
        for index in 0..HISTORY_POINTS + 10 {
            live.on_traffic(&format!(r#"{{"up":{index},"down":1}}"#));
        }
        let data = live.data.lock();
        assert_eq!(data.up_history.len(), HISTORY_POINTS);
        assert_eq!(data.up_history.front().copied(), Some(10));
        assert_eq!(data.up, (HISTORY_POINTS + 9) as u64);
    }

    #[test]
    fn paused_logs_are_dropped_and_garbage_is_ignored() {
        let live = Live::new(LogFilter::Info);
        live.on_log(r#"{"type":"info","payload":"one"}"#);
        live.on_log("not json");
        live.set_logs_paused(true);
        live.on_log(r#"{"type":"info","payload":"two"}"#);
        let data = live.data.lock();
        assert_eq!(data.logs.len(), 1);
        assert_eq!(data.logs[0].payload, "one");
    }

    #[test]
    fn log_levels_round_trip_through_their_saved_names() {
        for level in LogFilter::ALL {
            assert_eq!(LogFilter::from_name(level.name()), level);
            assert_eq!(LogFilter::from_index(level.index()), level);
        }
        assert_eq!(LogFilter::from_name("nonsense"), LogFilter::Info);
    }

    #[test]
    fn a_log_level_hides_entries_below_it() {
        assert!(LogFilter::Warning.admits("warning"));
        assert!(LogFilter::Warning.admits("error"));
        assert!(!LogFilter::Warning.admits("info"));
        assert!(LogFilter::Debug.admits("debug"));
        assert!(!LogFilter::Error.admits("warning"));
    }
}
