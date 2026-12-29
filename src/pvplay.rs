//! Runs pvplay alongside itmpd. pvplay is a separate program that follows
//! MPD on its own; itmpd only starts and stops it.

use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

pub struct Pvplay {
    child: Option<Child>,
    pub log: PathBuf,
}

/// What happened when starting or checking pvplay, for the bottom bar.
pub type Note = Option<String>;

impl Pvplay {
    /// Starts `pvplay` from `PATH`, unless one is already running. Its
    /// output goes to a log file so it can't draw over the interface.
    pub fn start() -> (Self, Note) {
        let log = std::env::temp_dir().join("itmpd-pvplay.log");
        let idle = |note: Note, log| (Self { child: None, log }, note);

        let already_running = Command::new("pgrep")
            .args(["-x", "pvplay"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if already_running {
            return idle(None, log);
        }

        let file = match OpenOptions::new().create(true).append(true).open(&log) {
            Ok(file) => file,
            Err(e) => return idle(Some(format!("pvplay not started: {e}")), log),
        };
        let stderr = match file.try_clone() {
            Ok(file) => file,
            Err(e) => return idle(Some(format!("pvplay not started: {e}")), log),
        };

        // Its own process group, so stopping it also stops the mpv it runs.
        let spawned = Command::new("pvplay")
            .stdin(Stdio::null())
            .stdout(file)
            .stderr(stderr)
            .process_group(0)
            .spawn();
        match spawned {
            Ok(child) => (
                Self {
                    child: Some(child),
                    log,
                },
                None,
            ),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                idle(Some("pvplay not found on PATH".into()), log)
            }
            Err(e) => idle(Some(format!("pvplay not started: {e}")), log),
        }
    }

    /// Reports once if pvplay has exited.
    pub fn check(&mut self) -> Note {
        let child = self.child.as_mut()?;
        let status = child.try_wait().ok()??;
        self.child = None;
        Some(format!(
            "pvplay exited ({status}); log: {}",
            self.log.display()
        ))
    }

    /// Stops pvplay and its mpv, if itmpd started them.
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if let Ok(group) = libc::pid_t::try_from(child.id()) {
                // SAFETY: plain signal send to the group pvplay leads.
                unsafe { libc::killpg(group, libc::SIGTERM) };
            }
            let _ = child.wait();
        }
    }
}

impl Drop for Pvplay {
    fn drop(&mut self) {
        self.stop();
    }
}
