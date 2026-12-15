//! 下载内核用的 GeoData 文件。上游把它们打包在安装包里，这里在初始化时下载到数据目录。
//!
//! 只下载 mihomo 默认配置会用到的两个：`geoip.metadb` 和 `GeoSite.dat`。
//! 文件名和下载地址与内核的默认值相同（`reference/mihomo/constant_path.go`、`config_config.go` 的 `GeoXUrl`），
//! 内核启动后看到它们已经存在，就不会再自己下载。界面里的“更新 GeoData”仍由内核完成。

use crate::utils::{
    dirs,
    network::{NetworkManager, ProxyType},
};
use anyhow::{Context as _, Result, bail};
use std::path::{Path, PathBuf};

const BASE_URL: &str = "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest";
const TIMEOUT_SECS: u64 = 300;
/// 目前最大的文件不到 20 MB。上限防止错误的响应占满内存。
const MAX_BYTES: usize = 128 * 1024 * 1024;
/// 真实的数据文件有几 MB。比这还小的响应多半是错误页面。
const MIN_BYTES: usize = 1024;

pub struct GeoFile {
    /// 写进数据目录时用的文件名
    pub name: &'static str,
    /// 内核也认的其他文件名。数据目录里已经有其中一个时就不用再下载
    accepted: &'static [&'static str],
    asset: &'static str,
}

pub const FILES: [GeoFile; 2] = [
    GeoFile {
        name: "geoip.metadb",
        accepted: &["Country.mmdb", "geoip.db"],
        asset: "geoip.metadb",
    },
    GeoFile {
        name: "GeoSite.dat",
        accepted: &[],
        asset: "geosite.dat",
    },
];

impl GeoFile {
    fn matches(&self, file_name: &str) -> bool {
        std::iter::once(self.name)
            .chain(self.accepted.iter().copied())
            .any(|name| name.eq_ignore_ascii_case(file_name))
    }

    fn url(&self) -> String {
        format!("{BASE_URL}/{}", self.asset)
    }
}

/// 数据目录里已有的这个文件。内核按不区分大小写的文件名查找，这里也一样。
pub fn existing(file: &GeoFile) -> Option<PathBuf> {
    find_in(&dirs::app_home_dir().ok()?, file)
}

fn find_in(home: &Path, file: &GeoFile) -> Option<PathBuf> {
    std::fs::read_dir(home)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .find(|entry| file.matches(&entry.file_name().to_string_lossy()))
        .map(|entry| entry.path())
}

/// 下载一个文件到数据目录，返回它的大小。按 `routes` 的顺序尝试，用第一个成功的途径。
///
/// 先写到同目录的临时文件再改名，下载中断不会留下半个文件。
pub async fn download(file: &GeoFile, routes: &[ProxyType]) -> Result<usize> {
    let url = file.url();
    let mut last_error = None;
    for route in routes.iter().copied() {
        match NetworkManager::new()
            .get_bytes(&url, route, Some(TIMEOUT_SECS), MAX_BYTES)
            .await
        {
            Ok(body) => return save(file, &body).await,
            Err(error) => last_error = Some(error.context(format!("{route:?} could not download {url}"))),
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("no route to download {url}")))
}

async fn save(file: &GeoFile, body: &[u8]) -> Result<usize> {
    if body.len() < MIN_BYTES {
        bail!("{} is only {} bytes, not a data file", file.name, body.len());
    }
    let home = dirs::app_home_dir()?;
    // 覆盖已有的文件时沿用它的名字，否则目录里会有两个内核都认的文件。
    let target = find_in(&home, file).unwrap_or_else(|| home.join(file.name));
    let staging = home.join(format!(".{}.{}.tmp", file.name, std::process::id()));
    let written = async {
        tokio::fs::write(&staging, body).await?;
        tokio::fs::rename(&staging, &target).await
    }
    .await;
    if let Err(error) = written {
        let _ = dirs::remove_if_exists(&staging).await;
        return Err(error).with_context(|| format!("failed to write {}", target.display()));
    }
    Ok(body.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_files_are_found_the_way_the_core_looks_for_them() -> Result<()> {
        let home = std::env::temp_dir().join(format!("clash-verge-cli-geodata-test-{}", std::process::id()));
        std::fs::create_dir_all(home.join("GeoSite.dat"))?;
        let [mmdb, geosite] = &FILES;
        assert_eq!(find_in(&home, mmdb), None);
        // 同名的目录不算。
        assert_eq!(find_in(&home, geosite), None);

        std::fs::write(home.join("country.MMDB"), b"x")?;
        std::fs::write(home.join("geosite.dat"), b"x")?;
        std::fs::write(home.join("geoip.dat"), b"x")?;
        assert_eq!(find_in(&home, mmdb), Some(home.join("country.MMDB")));
        assert_eq!(find_in(&home, geosite), Some(home.join("geosite.dat")));

        std::fs::remove_dir_all(&home)?;
        Ok(())
    }

    #[test]
    fn download_addresses_match_the_core_defaults() {
        let urls: Vec<String> = FILES.iter().map(GeoFile::url).collect();
        assert_eq!(
            urls,
            [
                "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geoip.metadb",
                "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geosite.dat",
            ]
        );
    }
}
