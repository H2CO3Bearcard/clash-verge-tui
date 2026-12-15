//! 用外部编辑器修改订阅目录里的文件。
//!
//! 编辑的是 `<数据目录>/edit/` 下的工作副本。编辑器退出后，内容有变化才交给
//! `feat::profile_file::save` 校验和保存，没通过校验的内容不会碰到正在使用的文件。
//! 编辑器运行期间终端归它使用，挂起和恢复界面由事件循环负责。

use crate::{feat::profile_file, utils::dirs};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{fs, process::Command};

/// 没有设置 `VISUAL` 和 `EDITOR` 时依次尝试的编辑器。
const FALLBACK_EDITORS: [&str; 5] = ["sensible-editor", "editor", "vim", "vi", "nano"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditRequest {
    pub uid: String,
    /// 显示在通知和确认框里的名称，如“编辑规则 · 我的订阅”
    pub title: String,
    /// 上一次没通过校验的内容。有它时从它开始编辑，否则从文件现在的内容开始。
    pub draft: Option<String>,
}

impl EditRequest {
    pub(crate) fn new(uid: &str, title: &str) -> Self {
        Self {
            uid: uid.to_owned(),
            title: title.to_owned(),
            draft: None,
        }
    }
}

pub(crate) enum Edited {
    /// 内容有变化，`draft` 是改过的内容
    Changed(EditRequest),
    Unchanged(EditRequest),
    Failed(String),
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| is_executable(&dir.join(program))))
}

/// 用户指定的编辑器优先，其次是系统里找得到的第一个。
fn pick_editor(configured: [Option<String>; 2], installed: impl Fn(&str) -> bool) -> Option<String> {
    configured
        .into_iter()
        .flatten()
        .map(|value| value.trim().to_owned())
        .find(|value| !value.is_empty())
        .or_else(|| {
            FALLBACK_EDITORS
                .into_iter()
                .find(|name| installed(name))
                .map(str::to_owned)
        })
}

const TERMINAL_SIGNALS: [libc::c_int; 2] = [libc::SIGINT, libc::SIGQUIT];

/// 存在期间本进程忽略终端发来的 SIGINT 和 SIGQUIT，销毁时恢复原来的处理方式。
struct IgnoredSignals {
    previous: [libc::sighandler_t; 2],
}

impl IgnoredSignals {
    fn new() -> Self {
        Self {
            // SAFETY: `signal` only swaps the process-wide disposition; SIG_IGN is a valid handler value.
            previous: TERMINAL_SIGNALS.map(|signal| unsafe { libc::signal(signal, libc::SIG_IGN) }),
        }
    }
}

impl Drop for IgnoredSignals {
    fn drop(&mut self) {
        for (signal, previous) in TERMINAL_SIGNALS.into_iter().zip(self.previous) {
            if previous != libc::SIG_ERR {
                // SAFETY: `previous` is the disposition `signal` returned for this same signal number.
                unsafe { libc::signal(signal, previous) };
            }
        }
    }
}

pub(crate) struct Session {
    request: EditRequest,
    path: PathBuf,
    /// 交给编辑器时的内容，用来判断有没有改动
    initial: String,
    editor: String,
}

impl Session {
    /// 找到编辑器并写出工作副本。这一步还没有动终端。
    pub(crate) async fn prepare(request: EditRequest) -> Result<Self, String> {
        let editor = pick_editor([std::env::var("VISUAL").ok(), std::env::var("EDITOR").ok()], on_path)
            .ok_or_else(|| "没有找到可用的编辑器，请设置环境变量 EDITOR，例如 EDITOR=vim".to_owned())?;
        let prepared: anyhow::Result<(PathBuf, String)> = async {
            let file = profile_file::locate(&request.uid).await?;
            let initial = match &request.draft {
                Some(draft) => draft.clone(),
                None => profile_file::read(&file).await?,
            };
            let directory = dirs::app_edit_dir()?;
            fs::create_dir_all(&directory).await?;
            let path = directory.join(&file.name);
            fs::write(&path, &initial).await?;
            Ok((path, initial))
        }
        .await;
        let (path, initial) = prepared.map_err(|error| format!("无法打开 {}: {error:#}", request.title))?;
        Ok(Self {
            request,
            path,
            initial,
            editor,
        })
    }

    /// 运行编辑器并等它退出。调用前终端要已经交还给普通模式。
    pub(crate) async fn run(&self) -> Result<(), String> {
        // 编辑器的值可以带参数，如 `code -w`，所以交给 shell 解析；文件路径作为位置参数传入，不经过 shell 的解析。
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(format!("{} \"$1\"", self.editor))
            .arg("sh")
            .arg(&self.path)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|error| format!("无法启动编辑器 {}: {error}", self.editor))?;
        // 终端这时不在 raw 模式，Ctrl+C 会把 SIGINT 发给整个前台进程组。
        // 编辑器启动后本进程先忽略它，按键只交给编辑器处理，做法与 git 相同。
        let ignored = IgnoredSignals::new();
        let status = child.wait().await;
        drop(ignored);
        let status = status.map_err(|error| format!("等待编辑器 {} 退出时出错: {error}", self.editor))?;
        match status.code() {
            Some(0) => Ok(()),
            Some(126 | 127) => Err(format!(
                "无法启动编辑器 {}，请检查环境变量 VISUAL 和 EDITOR",
                self.editor
            )),
            Some(code) => Err(format!("编辑器以状态 {code} 退出，修改没有保存")),
            None => Err("编辑器被信号终止，修改没有保存".to_owned()),
        }
    }

    /// 读回工作副本并删掉它。
    pub(crate) async fn finish(self, ran: Result<(), String>) -> Edited {
        let content = fs::read_to_string(&self.path).await;
        if let Err(error) = fs::remove_file(&self.path).await {
            log::warn!(target: "app", "failed to remove the working copy {}: {error}", self.path.display());
        }
        if let Some(directory) = self.path.parent() {
            // 目录里还有别的文件时删除会失败，这正是想要的。
            let _ = fs::remove_dir(directory).await;
        }
        if let Err(message) = ran {
            return Edited::Failed(message);
        }
        match content {
            Ok(content) if content == self.initial => Edited::Unchanged(self.request),
            Ok(content) => Edited::Changed(EditRequest {
                draft: Some(content),
                ..self.request
            }),
            Err(error) => Edited::Failed(format!("无法读回编辑后的内容: {error}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(visual: Option<&str>, editor: Option<&str>, installed: &[&str]) -> Option<String> {
        pick_editor([visual.map(str::to_owned), editor.map(str::to_owned)], |name| {
            installed.contains(&name)
        })
    }

    #[test]
    fn the_configured_editor_wins_over_installed_ones() {
        assert_eq!(
            pick(Some("code -w"), Some("vim"), &["nano"]).as_deref(),
            Some("code -w")
        );
        assert_eq!(pick(None, Some(" emacs "), &["vim"]).as_deref(), Some("emacs"));
        assert_eq!(pick(Some("  "), None, &["vi", "nano"]).as_deref(), Some("vi"));
        assert_eq!(pick(None, None, &["nano", "editor"]).as_deref(), Some("editor"));
        assert_eq!(pick(None, None, &["ed"]), None);
    }
}
