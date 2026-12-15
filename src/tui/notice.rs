//! 通知的等级和文案。文案取自 clash-verge-rev 的中文语言包。

use crate::core::notify::NoticeStatus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    Info,
    Success,
    Warn,
    Error,
}

fn with_detail(prefix: &str, separator: &str, message: &str) -> String {
    if message.trim().is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix}{separator}{message}")
    }
}

/// 把后端的通知状态翻译成界面上显示的文字。
pub(crate) fn backend_text(status: NoticeStatus, message: &str) -> (Level, String) {
    use NoticeStatus as S;
    let reverted = |what: &str| with_detail(&format!("{what}，变更已撤销"), "：", message);
    match status {
        S::SetConfigError => (Level::Error, with_detail("配置保存失败", "：", message)),
        S::CoreExited => (Level::Error, with_detail("内核意外退出", "：", message)),
        S::DnsOverrideAutoDisabled => (
            Level::Warn,
            "检测到当前订阅包含自定义 DNS 配置，已自动关闭 DNS 覆写。".to_owned(),
        ),
        S::EnhanceDiscardedKeys => (
            Level::Warn,
            format!("扩展配置或脚本写入了由应用设置接管的字段 {message}，这些值已被丢弃"),
        ),
        S::UpdateWithClashProxy => (Level::Success, with_detail("使用 Clash 代理更新成功", " ", message)),
        S::UpdateFailedEvenWithClash => (Level::Error, with_detail("使用 Clash 代理更新失败", " ", message)),
        S::UpdateFailed => (Level::Error, with_detail("更新订阅失败", "：", message)),
        S::ConfigValidateBootError => (
            Level::Error,
            format!("启动订阅配置校验失败，已使用默认配置启动；请检查订阅配置文件，错误详情：{message}"),
        ),
        S::ConfigValidateError => (
            Level::Error,
            format!("订阅配置校验失败，请检查订阅配置文件，变更已撤销，错误详情：{message}"),
        ),
        S::ConfigValidateProcessTerminated => (
            Level::Error,
            "验证进程被终止，请检查是否有安全软件阻止了内核运行，或电脑 CPU/运行环境是否支持该内核程序。".to_owned(),
        ),
        S::ConfigValidateScriptSyntaxError => (Level::Error, reverted("脚本语法错误")),
        S::ConfigValidateScriptMissingMain => (Level::Error, reverted("脚本错误")),
        S::ConfigValidateScriptError => (Level::Error, reverted("脚本文件错误")),
        S::ConfigValidateFileNotFound => (Level::Error, reverted("文件丢失")),
        S::ConfigValidateYamlSyntaxError => (Level::Error, reverted("YAML 语法错误")),
        S::ConfigValidateYamlReadError => (Level::Error, reverted("YAML 读取错误")),
        S::ConfigValidateYamlMappingError => (Level::Error, reverted("YAML 映射错误")),
        S::ConfigValidateMergeSyntaxError => (Level::Error, reverted("覆写文件语法错误")),
        S::ConfigValidateMergeMappingError => (Level::Error, reverted("覆写文件映射错误")),
    }
}

/// 内核的报错是整段日志。只留下 `level=error` 那几行的 `msg`，与上游 DNS 设置弹窗的处理相同。
pub(crate) fn clean_core_error(message: &str) -> String {
    if !message.contains("level=error") {
        return message.to_owned();
    }
    let lines: Vec<&str> = message
        .lines()
        .filter(|line| line.contains("level=error") || line.contains("level=fatal") || line.contains("failed"))
        .collect();
    if lines.is_empty() {
        return message.to_owned();
    }
    lines
        .into_iter()
        .map(|line| {
            line.split_once("msg=\"")
                .and_then(|(_, rest)| rest.split('"').next())
                .unwrap_or(line)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_errors_are_reduced_to_their_messages() {
        let log = "time=1 level=info msg=\"start\"\ntime=2 level=error msg=\"dns: bad server\"\n";
        assert_eq!(clean_core_error(log), "dns: bad server");
        assert_eq!(clean_core_error("plain failure"), "plain failure");
    }

    #[test]
    fn an_empty_detail_leaves_no_dangling_separator() {
        let (level, text) = backend_text(NoticeStatus::CoreExited, "");
        assert_eq!((level, text.as_str()), (Level::Error, "内核意外退出"));
        let (_, text) = backend_text(NoticeStatus::ConfigValidateYamlSyntaxError, "line 3");
        assert_eq!(text, "YAML 语法错误，变更已撤销：line 3");
    }
}
