// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The ext4 and VHDX tools the vendor step runs (qemu-img, e2fsprogs): programs of this machine,
//! or on Windows those of a WSL distribution.

use crate::error::{At, Result, fail};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

#[derive(Debug, Clone, Default)]
pub struct Tools {
    /// What runs a program: empty for this machine, `wsl -d <distribution> -e` for a distribution.
    pub prefix: Vec<String>,
    /// Paths are given to the programs as the distribution sees them (`wslpath`).
    pub wsl: bool,
}

impl Tools {
    /// The programs of the PATH, or of a WSL distribution.
    pub fn new(wsl: Option<&str>) -> Self {
        match wsl {
            None => Self::default(),
            Some(distribution) => Self {
                prefix: ["wsl.exe", "-d", distribution, "-e"].map(str::to_owned).to_vec(),
                wsl: true,
            },
        }
    }

    fn command(&self, program: &str, args: &[&str]) -> Command {
        let mut words = self.prefix.iter().map(String::as_str).chain([program]);
        let mut command = Command::new(words.next().unwrap_or(program));
        command.args(words).args(args);
        command
    }

    /// Whether the program can be started (`--help` or an unknown option: any answer will do).
    pub fn have(&self, program: &str) -> bool {
        if self.wsl {
            return self
                .output("sh", &["-c", "command -v \"$0\"", program], b"")
                .is_ok_and(|o| o.status.success());
        }
        self.output(program, &["--help"], b"").is_ok()
    }

    /// A path as the programs read it. The file need not exist; its folder must.
    pub fn path(&self, path: &Path) -> Result<String> {
        let text = |p: &Path| {
            p.to_str()
                .map(str::to_owned)
                .ok_or_else(|| fail(format!("{}: not a Unicode path", p.display())))
        };
        if !self.wsl {
            return text(path);
        }
        let absolute = std::path::absolute(path).at(path)?;
        let (Some(folder), Some(name)) = (absolute.parent(), absolute.file_name()) else {
            return Err(fail(format!("{}: not a file", path.display())));
        };
        let folder = self.run("wslpath", &["-a", "-u", &text(folder)?.replace('\\', "/")])?;
        Ok(format!(
            "{}/{}",
            folder.trim_end().trim_end_matches('/'),
            text(Path::new(name))?
        ))
    }

    /// Runs a program with `input` and takes what it writes.
    pub fn output(&self, program: &str, args: &[&str], input: &[u8]) -> Result<Output> {
        let started = |e| fail(format!("{program}: {e}"));
        let mut child = self
            .command(program, args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(started)?;
        if let Some(mut stdin) = child.stdin.take() {
            // A program that ends without reading its input is judged by what it answers.
            let _ = stdin.write_all(input);
        }
        child.wait_with_output().map_err(started)
    }

    /// Runs a program that must succeed; its standard output.
    pub fn run(&self, program: &str, args: &[&str]) -> Result<String> {
        let output = self.output(program, args, b"")?;
        if !output.status.success() {
            let why = String::from_utf8_lossy(&output.stderr);
            return Err(fail(format!("{program} failed ({}): {}", output.status, why.trim())));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}
