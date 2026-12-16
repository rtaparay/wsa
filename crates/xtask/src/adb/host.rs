// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the commands need of this machine: adb, WSA's start and stop, its windows and the clock.
//! The tests put a fake in its place.

use super::time::LocalTime;
use crate::error::{Result, fail};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What an adb run answered.
#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

pub trait Host {
    /// Runs adb and waits for it.
    fn adb(&self, args: &[&str]) -> Result<Answer>;
    /// Stops WSA and waits until its virtual machine is gone.
    fn stop_wsa(&self) -> Result<()>;
    /// Opens a `wsa://` address, which starts WSA.
    fn open(&self, uri: &str) -> Result<()>;
    /// Whether WSA shows a window of the Android app on the desktop.
    fn window_shown(&self, package: &str) -> Result<bool>;
    fn sleep(&self, time: Duration);
    /// Time that only goes forward, from any start.
    fn clock(&self) -> Duration;
    fn local_time(&self) -> Result<LocalTime>;
}

/// One Android over adb.
#[derive(Clone, Copy)]
pub struct Android<'a> {
    pub host: &'a dyn Host,
    pub serial: &'a str,
}

impl Android<'_> {
    /// `adb connect`; whether it worked shows in what comes after it.
    pub fn connect(&self) -> Result<()> {
        self.host.adb(&["connect", self.serial]).map(drop)
    }

    /// `adb -s <serial> ...`, whatever its exit code.
    pub fn ask(&self, args: &[&str]) -> Result<Answer> {
        self.host.adb(&[&["-s", self.serial], args].concat())
    }

    /// `adb -s <serial> ...`, which must succeed; its output.
    pub fn run(&self, args: &[&str]) -> Result<String> {
        let answer = self.ask(args)?;
        if !answer.ok {
            let why = format!("{}{}", answer.out, answer.err);
            return Err(fail(format!("adb {}: {}", args.join(" "), why.trim())));
        }
        Ok(answer.out)
    }

    /// A command of Android's shell, which must succeed; its output.
    pub fn shell(&self, command: &str) -> Result<String> {
        self.run(&["shell", command])
    }

    /// The output of a command of Android's shell, whatever becomes of it: its lines, joined.
    pub fn try_shell(&self, command: &str) -> Result<String> {
        let answer = self.ask(&["shell", command])?;
        Ok(answer.out.lines().collect::<Vec<_>>().join("\n"))
    }
}

/// This machine.
#[derive(Debug)]
pub struct Machine {
    adb: PathBuf,
    start: Instant,
}

impl Machine {
    /// Finds adb: on the PATH, or in Android Studio's SDK.
    pub fn new() -> Result<Self> {
        let name = format!("adb{}", std::env::consts::EXE_SUFFIX);
        let on_path = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join(&name));
        let sdk = std::env::var_os("LOCALAPPDATA")
            .map(|local| PathBuf::from(local).join(r"Android\Sdk\platform-tools").join(&name));
        let adb = on_path
            .chain(sdk)
            .find(|adb| adb.is_file())
            .ok_or_else(|| fail("adb not found: install Google's SDK Platform-Tools or put adb on PATH."))?;
        Ok(Self {
            adb,
            start: Instant::now(),
        })
    }
}

impl Host for Machine {
    fn adb(&self, args: &[&str]) -> Result<Answer> {
        let output = Command::new(&self.adb)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| fail(format!("{}: {e}", self.adb.display())))?;
        Ok(Answer {
            ok: output.status.success(),
            out: String::from_utf8_lossy(&output.stdout).into_owned(),
            err: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn stop_wsa(&self) -> Result<()> {
        wsa::stop(self)
    }

    fn open(&self, uri: &str) -> Result<()> {
        wsa::open(uri)
    }

    fn window_shown(&self, package: &str) -> Result<bool> {
        wsa::window_shown(package)
    }

    fn sleep(&self, time: Duration) {
        std::thread::sleep(time);
    }

    fn clock(&self) -> Duration {
        self.start.elapsed()
    }

    fn local_time(&self) -> Result<LocalTime> {
        LocalTime::now()
    }
}

#[cfg(windows)]
mod wsa {
    use super::{Host, Machine};
    use crate::error::{Result, fail};
    use std::time::Duration;
    use wsa_win::wmi::Service;

    /// Ends WsaClient, stops WsaService, and waits until the virtual machine's process is gone: it
    /// can outlive the service briefly. Unlike the script, gives up if it stays: the disks of a
    /// running Android must not be replaced.
    pub fn stop(machine: &Machine) -> Result<()> {
        stop_with(machine).map_err(|e| fail(format!("WSA cannot be stopped: {e}")))?
    }

    fn stop_with(machine: &Machine) -> wsa_win::Result<Result<()>> {
        const SERVICE: &str = "SELECT * FROM Win32_Service WHERE Name = 'WsaService'";
        let cim = Service::connect(r"ROOT\CIMV2")?;
        end_processes(&cim, "WsaClient.exe")?;
        for service in cim.query(SERVICE)? {
            let _ = cim.call(&service.get_string("__RELPATH"), "StopService", None);
        }
        for _ in 0..30 {
            let machines = cim.query("SELECT * FROM Win32_Process WHERE Name = 'vmmemWSA' OR Name = 'vmmemWSA.exe'")?;
            let stopped = cim.query(SERVICE)?.iter().all(|s| s.get_string("State") == "Stopped");
            if machines.is_empty() && stopped {
                return Ok(Ok(()));
            }
            machine.sleep(Duration::from_secs(1));
        }
        Ok(Err(fail(
            "WSA is still running (is this console an administrator's?); nothing was replaced",
        )))
    }

    fn end_processes(cim: &Service, program: &str) -> wsa_win::Result<()> {
        for process in cim.query(&format!("SELECT * FROM Win32_Process WHERE Name = '{program}'"))? {
            // One that has just ended by itself is fine as well.
            let _ = cim.call(&process.get_string("__RELPATH"), "Terminate", None);
        }
        Ok(())
    }

    /// Through Explorer, so that WSA does not run with this console's administrator rights.
    #[allow(clippy::unnecessary_wraps)] // the other systems' one fails
    pub fn open(uri: &str) -> Result<()> {
        wsa_win::browser::open_in_browser(uri);
        Ok(())
    }

    /// WsaClient's window for an Android app has the app's package name as its class.
    #[allow(clippy::unnecessary_wraps)]
    pub fn window_shown(package: &str) -> Result<bool> {
        Ok(wsa_win::windows_list::window_shown(package, "WsaClient.exe"))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::process::{Command, Stdio};

        /// With a copy of cmd.exe under a name of its own, waiting for input.
        #[test]
        fn ends_the_processes_of_a_program() {
            let name = format!("xtask-adb-{}.exe", std::process::id());
            let program = std::env::temp_dir().join(&name);
            std::fs::copy(std::env::var("ComSpec").unwrap(), &program).unwrap();
            let mut child = Command::new(&program)
                .arg("/q")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let cim = Service::connect(r"ROOT\CIMV2").unwrap();
            end_processes(&cim, "no such program.exe").unwrap();
            assert!(child.try_wait().unwrap().is_none());
            end_processes(&cim, &name).unwrap();
            assert_eq!(child.wait().unwrap().code(), Some(0));
            let _ = std::fs::remove_file(&program);
        }
    }
}

#[cfg(not(windows))]
mod wsa {
    use super::Machine;
    use crate::error::{Result, fail};

    fn windows_only<T>() -> Result<T> {
        Err(fail("WSA runs on Windows: run this command there"))
    }

    pub fn stop(_: &Machine) -> Result<()> {
        windows_only()
    }

    pub fn open(_: &str) -> Result<()> {
        windows_only()
    }

    pub fn window_shown(_: &str) -> Result<bool> {
        windows_only()
    }
}
