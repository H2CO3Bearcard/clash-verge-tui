//! 读取和保存订阅目录里的文件：订阅本身，以及它的覆写配置、脚本、规则、节点、代理组。
//!
//! 保存流程移植自 clash-verge-rev `src-tauri/src/cmd/save_profile.rs`：
//! 先写入新内容并校验，文件影响当前运行时配置时再让内核应用，任何一步没通过都恢复原内容。
//! 上游的自动备份没有移植。

use super::validate::{ValidationNoticeTarget, handle_validation_notice};
use crate::{
    config::{
        Config, IProfiles,
        profiles::{PROFILE_WRITE_LOCK, validate_profile_file},
    },
    core::{
        CoreManager, handle,
        validate::{CoreConfigValidator, ValidationOutcome},
    },
    utils::dirs,
};
use anyhow::{Context as _, Result, bail};
use clash_verge_config_render::SeqMap;
use clash_verge_logging::{Type, logging};
use serde_yaml_ng::Value;
use std::path::{Path, PathBuf};
use tokio::fs;

/// 订阅目录里一个文件的位置和种类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileFile {
    pub path: PathBuf,
    /// 文件名，不含目录
    pub name: String,
    kind: Kind,
    affects_runtime: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// 订阅的配置文件
    Profile,
    Merge,
    Script,
    /// 规则、节点、代理组的增删列表
    Sequence,
}

/// 保存 `index` 是否需要让内核重新加载配置。
///
/// 上游只看当前订阅和它引用的五个增强文件。全局的覆写配置和脚本在渲染时总会应用，
/// 所以只要有当前订阅，改动它们也算。
fn profile_affects_runtime(profiles: &IProfiles, index: &str) -> bool {
    let Some(current_uid) = profiles.current.as_ref() else {
        return false;
    };
    if current_uid == index || matches!(index, "Merge" | "Script") {
        return true;
    }
    let Ok(item) = profiles.get_item(current_uid) else {
        return false;
    };
    [
        item.current_merge().map_or("Merge", |uid| uid.as_str()),
        item.current_script().map_or("Script", |uid| uid.as_str()),
        item.current_rules().map_or("Rules", |uid| uid.as_str()),
        item.current_proxies().map_or("Proxies", |uid| uid.as_str()),
        item.current_groups().map_or("Groups", |uid| uid.as_str()),
    ]
    .contains(&index)
}

fn locate_in(profiles: &IProfiles, uid: &str, directory: &Path) -> Result<ProfileFile> {
    let item = profiles.get_item(uid)?;
    let name = item.file.as_ref().context("这个条目没有对应的文件")?.to_string();
    validate_profile_file(&name)?;
    let kind = match item.itype.as_deref() {
        Some("merge") => Kind::Merge,
        Some("script") => Kind::Script,
        Some("rules" | "proxies" | "groups") => Kind::Sequence,
        _ if name.ends_with(".js") => Kind::Script,
        _ => Kind::Profile,
    };
    Ok(ProfileFile {
        path: directory.join(&name),
        name,
        kind,
        affects_runtime: profile_affects_runtime(profiles, uid),
    })
}

/// 找到 `uid` 对应的文件。
pub async fn locate(uid: &str) -> Result<ProfileFile> {
    let profiles = Config::profiles().await.latest_arc();
    locate_in(&profiles, uid, &dirs::app_profiles_dir()?)
}

/// 读取文件内容。文件还不存在时当作空文件。
pub async fn read(file: &ProfileFile) -> Result<String> {
    match fs::read_to_string(&file.path).await {
        Ok(content) => Ok(content),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error).with_context(|| format!("无法读取 {}", file.path.display())),
    }
}

/// 内核只会静默忽略格式不对的增强文件，所以保存前先检查结构。
fn check_structure(kind: Kind, content: &str) -> Result<()> {
    match kind {
        Kind::Sequence => {
            serde_yaml_ng::from_str::<SeqMap>(content).context("内容应包含 prepend、append、delete 三个列表")?;
        }
        Kind::Merge => {
            let value: Value = serde_yaml_ng::from_str(content).context("YAML 语法错误")?;
            if !matches!(value, Value::Null | Value::Mapping(_)) {
                bail!("覆写配置的最外层应是键值映射");
            }
        }
        Kind::Profile | Kind::Script => {}
    }
    Ok(())
}

async fn restore(path: &Path, original: Option<&str>) {
    let result = match original {
        Some(content) => fs::write(path, content).await,
        None => fs::remove_file(path).await,
    };
    if let Err(error) = result {
        logging!(
            error,
            Type::Config,
            "failed to restore {} after a rejected edit: {error}",
            path.display()
        );
    }
}

/// 把 `content` 保存为 `uid` 对应的文件。校验或应用没通过时文件恢复原样，原因经通知通道发给界面。
pub async fn save(uid: &str, content: &str) -> Result<ValidationOutcome> {
    let _profile_write = PROFILE_WRITE_LOCK.lock().await;
    let file = locate(uid).await?;
    check_structure(file.kind, content)?;

    let original = match fs::read_to_string(&file.path).await {
        Ok(content) => Some(content),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("无法读取 {}", file.path.display())),
    };
    fs::write(&file.path, content)
        .await
        .with_context(|| format!("无法写入 {}", file.path.display()))?;

    let (target, file_type) = match file.kind {
        Kind::Script => (ValidationNoticeTarget::Script, "脚本文件"),
        Kind::Merge => (ValidationNoticeTarget::Merge, "合并配置文件"),
        Kind::Profile | Kind::Sequence => (ValidationNoticeTarget::Runtime, "YAML配置文件"),
    };
    // 增强文件只查语法；订阅文件交给内核检查。
    let syntax_only = matches!(file.kind, Kind::Merge | Kind::Sequence);
    let path = file.path.to_string_lossy();
    match CoreConfigValidator::validate_config_file_outcome(&path, Some(syntax_only)).await {
        Ok(outcome) if outcome.is_valid() => {}
        Ok(outcome) => {
            logging!(warn, Type::Config, "[cmd配置save] 文件验证失败: {}", outcome);
            restore(&file.path, original.as_deref()).await;
            handle_validation_notice(&outcome, target, file_type);
            return Ok(outcome);
        }
        Err(error) => {
            logging!(error, Type::Config, "[cmd配置save] 验证过程发生错误: {error:#}");
            restore(&file.path, original.as_deref()).await;
            return Err(error);
        }
    }

    if !file.affects_runtime {
        return Ok(ValidationOutcome::Valid);
    }
    logging!(
        info,
        Type::Config,
        "[cmd配置save] 保存项影响当前运行时配置，开始统一应用"
    );
    match CoreManager::global().update_config_forced().await {
        Ok(outcome) if outcome.is_valid() => {
            handle::Handle::refresh_clash();
            Ok(ValidationOutcome::Valid)
        }
        Ok(outcome) => {
            logging!(warn, Type::Config, "[cmd配置save] 运行时配置应用失败: {}", outcome);
            restore(&file.path, original.as_deref()).await;
            if !matches!(outcome, ValidationOutcome::Busy) {
                handle_validation_notice(&outcome, ValidationNoticeTarget::Runtime, "运行时配置");
            }
            Ok(outcome)
        }
        Err(error) => {
            logging!(error, Type::Config, "[cmd配置save] 运行时配置应用错误: {error:#}");
            restore(&file.path, original.as_deref()).await;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{PrfItem, PrfOption};

    fn item(uid: &str, itype: &str, file: &str) -> PrfItem {
        PrfItem {
            uid: Some(uid.into()),
            itype: Some(itype.into()),
            file: Some(file.into()),
            ..PrfItem::default()
        }
    }

    fn profiles(current: Option<&str>) -> IProfiles {
        let mut active = item("active", "remote", "active.yaml");
        active.option = Some(PrfOption {
            merge: Some("m1".into()),
            rules: Some("r1".into()),
            ..PrfOption::default()
        });
        IProfiles {
            current: current.map(Into::into),
            items: Some(vec![
                active,
                item("other", "local", "other.yaml"),
                item("m1", "merge", "m1.yaml"),
                item("m2", "merge", "m2.yaml"),
                item("r1", "rules", "r1.yaml"),
                item("Merge", "merge", "Merge.yaml"),
                item("Script", "script", "Script.js"),
            ]),
        }
    }

    #[test]
    fn only_files_behind_the_current_profile_reach_the_core() {
        let active = profiles(Some("active"));
        for uid in ["active", "m1", "r1", "Merge", "Script"] {
            assert!(profile_affects_runtime(&active, uid), "{uid}");
        }
        for uid in ["other", "m2"] {
            assert!(!profile_affects_runtime(&active, uid), "{uid}");
        }
        let idle = profiles(None);
        for uid in ["active", "m1", "Merge", "Script"] {
            assert!(!profile_affects_runtime(&idle, uid), "{uid}");
        }
    }

    #[test]
    fn files_are_classified_by_item_type_and_stay_inside_the_directory() -> Result<()> {
        let mut all = profiles(Some("active"));
        let directory = Path::new("/data/profiles");
        assert_eq!(locate_in(&all, "active", directory)?.kind, Kind::Profile);
        assert_eq!(locate_in(&all, "m1", directory)?.kind, Kind::Merge);
        assert_eq!(locate_in(&all, "r1", directory)?.kind, Kind::Sequence);
        let script = locate_in(&all, "Script", directory)?;
        assert_eq!(script.kind, Kind::Script);
        assert_eq!(script.path, directory.join("Script.js"));
        assert!(locate_in(&all, "missing", directory).is_err());

        all.items
            .get_or_insert_default()
            .push(item("escape", "local", "../config.yaml"));
        assert!(locate_in(&all, "escape", directory).is_err());
        Ok(())
    }

    #[test]
    fn enhancement_files_must_have_the_shape_the_renderer_reads() {
        assert!(check_structure(Kind::Sequence, "prepend: []\nappend: []\ndelete: []\n").is_ok());
        assert!(check_structure(Kind::Sequence, "prepend: [a]\n").is_err());
        assert!(check_structure(Kind::Sequence, "- a\n").is_err());
        assert!(check_structure(Kind::Merge, "# only a comment\n").is_ok());
        assert!(check_structure(Kind::Merge, "dns: {enable: true}\n").is_ok());
        assert!(check_structure(Kind::Merge, "- a\n").is_err());
        assert!(check_structure(Kind::Merge, "a: [\n").is_err());
        assert!(check_structure(Kind::Script, "anything").is_ok());
    }
}
