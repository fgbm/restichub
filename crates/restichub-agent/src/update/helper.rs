use std::{fs, path::PathBuf, process::Command};

use crate::paths;
use anyhow::{Result, ensure};

pub(super) fn directory() -> PathBuf {
    if cfg!(windows) {
        paths::program_dir().with_file_name("Updater")
    } else {
        paths::program_dir().join("updater")
    }
}

pub(super) fn executable() -> PathBuf {
    directory().join(format!("restichub-update{}", std::env::consts::EXE_SUFFIX))
}

fn run(command: &mut Command) -> Result<()> {
    let status = command.status()?;
    ensure!(
        status.success(),
        "cannot change the agent update service: {status}"
    );
    Ok(())
}

pub(crate) fn install() -> Result<()> {
    if crate::program_repair::manual_start()? {
        return Ok(());
    }
    if super::release_key().is_err() {
        return uninstall();
    }
    ensure!(!super::pending(), "an agent update is in progress");
    paths::ensure_program_dir(&directory())?;
    crate::self_install::write_file(&fs::read(paths::agent_exe())?, &executable())?;
    crate::service::check_location(&executable(), &paths::agent_exe())?;
    platform::install()
}

pub(crate) fn uninstall() -> Result<()> {
    if executable().try_exists()? {
        ensure!(!super::pending(), "an agent update is in progress");
        platform::uninstall()?;
        fs::remove_file(executable())?;
    }
    Ok(())
}

pub(super) use platform::start;

#[cfg(not(windows))]
mod platform {
    use super::*;
    const UNIT: &str = "restichub-update.service";
    const FILE: &str = "/etc/systemd/system/restichub-update.service";

    pub(super) fn install() -> Result<()> {
        fs::write(
            FILE,
            format!(
                "[Unit]\nDescription=ResticHub agent update\nConditionPathExists={}\nAfter=network-online.target\n\n[Service]\nType=oneshot\nExecStart={} apply-update\nTimeoutStartSec=20min\nUMask=0077\n\n[Install]\nWantedBy=multi-user.target\n",
                paths::config_dir().join(super::super::PENDING).display(),
                executable().display()
            ),
        )?;
        run(Command::new("systemctl").args(["daemon-reload"]))?;
        run(Command::new("systemctl").args(["enable", UNIT]))
    }

    pub(crate) fn start() -> Result<()> {
        run(Command::new("systemctl").args(["--no-block", "start", UNIT]))
    }

    pub(super) fn uninstall() -> Result<()> {
        run(Command::new("systemctl").args(["disable", UNIT]))?;
        fs::remove_file(FILE)?;
        run(Command::new("systemctl").arg("daemon-reload"))
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    const TASK: &str = "ResticHubAgentUpdate";

    fn task() -> Command {
        Command::new(
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default())
                .join("System32")
                .join("schtasks.exe"),
        )
    }

    pub(super) fn install() -> Result<()> {
        run(task()
            .args([
                "/Create", "/F", "/TN", TASK, "/SC", "ONSTART", "/RU", "SYSTEM", "/TR",
            ])
            .arg(format!("\"{}\" apply-update", executable().display())))
    }

    pub(crate) fn start() -> Result<()> {
        run(task().args(["/Run", "/TN", TASK]))
    }

    pub(super) fn uninstall() -> Result<()> {
        run(task().args(["/Delete", "/F", "/TN", TASK]))
    }
}
