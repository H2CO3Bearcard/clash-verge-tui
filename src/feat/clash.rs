//! 移植自 clash-verge-rev `src-tauri/src/feat/clash.rs`，去掉了托盘刷新和应用重启。

use crate::core::notify::NoticeStatus;
use crate::core::notify::{Refresh, announce};
use crate::{
    config::{Config, lan::local_proxy},
    core::{CoreManager, handle},
    process::AsyncHandler,
    utils,
};
use anyhow::Result;
use bytes::BytesMut;
use clash_verge_logging::{Type, logging};
use serde_yaml_ng::{Mapping, Value};
use std::sync::{Arc, LazyLock};

#[allow(clippy::expect_used)]
static TLS_CONFIG: LazyLock<Arc<rustls::ClientConfig>> =
    LazyLock::new(|| Arc::new(utils::network::build_webpki_rooted_tls_config().expect("Failed to set TLS versions")));

pub async fn restart_clash_core() -> Result<()> {
    match CoreManager::global().restart_core().await {
        Ok(_) => {
            announce(Refresh::Clash);
            Ok(())
        }
        Err(err) => {
            logging!(error, Type::Core, "restart core failed: {err:#}");
            Err(err)
        }
    }
}

pub async fn start_clash_core() -> Result<()> {
    let result = CoreManager::global().start_core().await;
    announce(Refresh::Clash);
    result
}

pub async fn stop_clash_core() -> Result<()> {
    let result = CoreManager::global().stop_core().await;
    announce(Refresh::Clash);
    result
}

fn after_change_clash_mode() {
    AsyncHandler::spawn(move || async {
        if let Err(err) = handle::Handle::mihomo().close_all_connections().await {
            logging!(
                error,
                Type::Core,
                "Failed to close all connections after changing clash mode: {err}"
            );
        }
    });
}

/// 切换代理模式：rule、global 或 direct。
pub async fn change_clash_mode(mode: &str) -> Result<()> {
    let mut mapping = Mapping::new();
    mapping.insert(Value::from("mode"), Value::from(mode));
    let json_value = serde_json::json!({
        "mode": mode
    });
    if let Err(err) = handle::Handle::mihomo().patch_base_config(&json_value).await {
        logging!(error, Type::Core, "change clash mode failed: {err}");
        return Err(err.into());
    }

    if mode == "global"
        && let Err(err) = crate::config::profiles::leave_default_global_exit().await
    {
        logging!(warn, Type::Core, "failed to move GLOBAL off its default: {err:#}");
    }

    let clash = Config::clash().await;
    let save_result = {
        let _config_write = Config::lock_config_write().await;
        clash.edit_draft(|d| d.patch_config(&mapping));
        clash.apply();
        clash.data_arc().save_config().await
    };
    match save_result {
        Ok(()) => announce(Refresh::Clash),
        Err(err) => handle::Handle::notice(NoticeStatus::SetConfigError, format!("{err:#}")),
    }

    let is_auto_close_connection = Config::verge().await.data_arc().auto_close_connection.unwrap_or(false);
    if is_auto_close_connection {
        after_change_clash_mode();
    }

    Ok(())
}

/// 测试到某个网址的延迟。
/// HTTPS 测 TLS 握手耗时，HTTP 测一次 HEAD 往返。
///
/// 上游只在系统代理或 TUN 打开时才经过代理；终端版没有这两个开关，
/// 内核运行时一律经混合端口测试，这样测到的是代理出口的连通性。
pub async fn test_delay(url: &str) -> Result<u32> {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpStream;
    use tokio::time::Instant;

    let parsed = url::Url::parse(url)?;
    let is_https = parsed.scheme() == "https";
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("Invalid URL: no host"))?
        .to_string();
    let port = parsed.port().unwrap_or(if is_https { 443 } else { 80 });

    let proxy = if CoreManager::global().is_running() {
        Some(local_proxy().await)
    } else {
        None
    };

    tokio::time::timeout(Duration::from_secs(10), async {
        let start = Instant::now();
        let mut buf = BytesMut::with_capacity(1024);

        if is_https {
            let stream = match &proxy {
                Some(proxy) => {
                    let mut s = TcpStream::connect(proxy.addr).await?;
                    let auth = proxy.authorization_header();
                    s.write_all(
                        format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n{auth}\r\n").as_bytes(),
                    )
                    .await?;
                    s.read_buf(&mut buf).await?;
                    if !buf.windows(3).any(|w| w == b"200") {
                        return Err(anyhow::anyhow!("Proxy CONNECT failed"));
                    }
                    s
                }
                None => TcpStream::connect(format!("{host}:{port}")).await?,
            };
            let connector = tokio_rustls::TlsConnector::from(Arc::clone(&TLS_CONFIG));
            let server_name = rustls::pki_types::ServerName::try_from(host.as_str())
                .map_err(|_| anyhow::anyhow!("Invalid DNS name: {host}"))?
                .to_owned();
            connector.connect(server_name, stream).await?;
        } else {
            let (mut stream, req) = match &proxy {
                Some(proxy) => (
                    TcpStream::connect(proxy.addr).await?,
                    format!(
                        "HEAD {url} HTTP/1.1\r\nHost: {host}\r\n{}Connection: close\r\n\r\n",
                        proxy.authorization_header()
                    ),
                ),
                None => (
                    TcpStream::connect(format!("{host}:{port}")).await?,
                    format!("HEAD / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
                ),
            };
            stream.write_all(req.as_bytes()).await?;
            let _ = stream.read_buf(&mut buf).await?;
        }

        Ok((start.elapsed().as_millis() as u32).max(1))
    })
    .await
    .unwrap_or(Ok(10000u32))
}
