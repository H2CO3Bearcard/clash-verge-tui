//! 数据目录的单实例锁。
//!
//! 两个实例共用一个数据目录时会互相覆盖配置文件，还会争抢同一个内核。
//! 启动时对数据目录里的锁文件加 `flock` 排他锁，进程退出（包括崩溃）时内核自动释放它。

use crate::utils::dirs;
use anyhow::{Context as _, Result};
use std::{
    fs::File,
    io::{Read as _, Seek as _, Write as _},
    os::fd::AsRawFd as _,
    path::Path,
};

/// 持有期间别的实例拿不到锁。文件描述符带 `O_CLOEXEC`，不会被内核进程继承。
pub struct InstanceLock {
    _file: File,
}

/// 持锁的进程在做什么。写在锁文件里，后来的实例据此决定是等待还是退出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 终端界面，一直运行到用户退出
    Tui,
    /// 一次性的订阅更新，几秒到几十秒就结束
    Update,
    /// 一次性的初始化，要下载内核和数据文件，可能持续几分钟
    Init,
}

impl Role {
    const fn name(self) -> &'static str {
        match self {
            Self::Tui => "tui",
            Self::Update => "update",
            Self::Init => "init",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        [Self::Tui, Self::Update, Self::Init]
            .into_iter()
            .find(|role| role.name() == name)
    }
}

/// 锁文件里记的持锁进程。读不出来的部分为 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holder {
    pub pid: Option<u32>,
    pub role: Option<Role>,
}

pub enum Acquired {
    Locked(InstanceLock),
    /// 已有实例在使用这个数据目录
    HeldBy(Holder),
}

/// 对默认或 `CLASH_VERGE_CLI_HOME` 指定的数据目录加锁。目录不存在时先创建。
pub fn acquire(role: Role) -> Result<Acquired> {
    let home = dirs::app_home_dir()?;
    std::fs::create_dir_all(&home).with_context(|| format!("无法创建数据目录 {}", home.display()))?;
    acquire_at(&dirs::lock_path()?, role)
}

fn acquire_at(path: &Path, role: Role) -> Result<Acquired> {
    let mut file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("无法打开锁文件 {}", path.display()))?;
    // SAFETY: `flock` only needs a valid descriptor, which `file` keeps open for the whole call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::WouldBlock {
            return Err(error).with_context(|| format!("无法锁定 {}", path.display()));
        }
        let mut content = String::new();
        let _ = file.read_to_string(&mut content);
        if content.trim().is_empty() {
            // 对方刚拿到锁，还没来得及写下自己的信息。
            std::thread::sleep(std::time::Duration::from_millis(50));
            let _ = file.rewind();
            let _ = file.read_to_string(&mut content);
        }
        let mut words = content.split_whitespace();
        return Ok(Acquired::HeldBy(Holder {
            pid: words.next().and_then(|pid| pid.parse().ok()),
            role: words.next().and_then(Role::from_name),
        }));
    }
    file.set_len(0)?;
    file.rewind()?;
    writeln!(file, "{} {}", std::process::id(), role.name())?;
    Ok(Acquired::Locked(InstanceLock { _file: file }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_holder_is_refused_until_the_first_one_lets_go() -> Result<()> {
        let path = std::env::temp_dir().join(format!("clash-verge-cli-lock-test-{}", std::process::id()));
        let first = acquire_at(&path, Role::Update)?;
        assert!(matches!(first, Acquired::Locked(_)));
        match acquire_at(&path, Role::Tui)? {
            Acquired::HeldBy(holder) => assert_eq!(
                holder,
                Holder {
                    pid: Some(std::process::id()),
                    role: Some(Role::Update),
                }
            ),
            Acquired::Locked(_) => anyhow::bail!("the lock was granted twice"),
        }
        drop(first);
        assert!(matches!(acquire_at(&path, Role::Tui)?, Acquired::Locked(_)));
        std::fs::remove_file(&path)?;
        Ok(())
    }
}
