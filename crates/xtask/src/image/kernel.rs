// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WSA-Rust's kernel and the modules it ships, and their smoke test (ports of
//! `scripts/android/kernel/build-kernel.sh` and `test-usbip.sh`).

use super::files::{self, copy, make_dir, repository, vermagic};
use super::{KERNEL_FILES, guest, process};
use crate::error::{At, Result, fail, usage};
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Target {
    arch: &'static str,
    goal: &'static str,
    image: &'static str,
    /// More variables for KernelSU-Next's build.
    extra: &'static [&'static str],
}

const X64: Target = Target {
    arch: "x86_64",
    goal: "bzImage",
    image: "arch/x86/boot/bzImage",
    extra: &["CONFIG_KSU_X86_PATCH_SYSCALL_DISPATCHER=y"],
};
const ARM64: Target = Target {
    arch: "arm64",
    goal: "Image",
    image: "arch/arm64/boot/Image",
    extra: &[],
};

/// What the configuration must still have after `olddefconfig`.
const REQUIRED: [&str; 9] = [
    "CONFIG_USBIP_CORE=m",
    "CONFIG_USBIP_VHCI_HCD=m",
    "CONFIG_USBIP_VHCI_NR_HCS=1",
    "CONFIG_USBIP_VHCI_HC_PORTS=8",
    "CONFIG_HYPERV_VSOCKETS=y",
    "CONFIG_RANDOMIZE_KSTACK_OFFSET_DEFAULT=y",
    "CONFIG_SLAB_FREELIST_HARDENED=y",
    "CONFIG_SLAB_FREELIST_RANDOM=y",
    "CONFIG_BPF_UNPRIV_DEFAULT_OFF=y",
];

/// `kernel x64|arm64 <kernel tree> <kernelsu-next tree> <build folder>`: the kernel, USB/IP's import
/// modules and KernelSU-Next, all linked against this very build (modversions).
pub fn build(args: &[String]) -> Result<()> {
    let usage = || usage("kernel x64|arm64 <kernel tree> <kernelsu-next tree> <build folder>");
    let [arch, kernel, ksu, out] = args else {
        return Err(usage());
    };
    let target = match arch.as_str() {
        "x64" => X64,
        "arm64" => ARM64,
        _ => return Err(usage()),
    };
    let tree = |path: &str, what: &str, known: &dyn Fn(&Path) -> bool| {
        let real = Path::new(path).canonicalize().ok().filter(|p| known(p));
        real.ok_or_else(|| fail(format!("not a {what} tree: {path}")))
    };
    let kernel = tree(kernel, "kernel", &|p| {
        p.join("Makefile").is_file() && p.join("kernel").is_dir()
    })?;
    let ksu = tree(ksu, "KernelSU-Next", &|p| p.join("kernel/Kbuild").is_file())?;
    make_dir(Path::new(out))?;
    let out = Path::new(out).canonicalize().at(Path::new(out))?;

    let llvm = match std::env::var_os("LLVM").filter(|l| !l.is_empty()) {
        Some(llvm) => llvm,
        None => newest_llvm(Path::new("/usr/lib")).unwrap_or_else(|| "1".into()),
    };
    let jobs = std::thread::available_parallelism().map_or(1, usize::from);
    let make = |args: &[String]| {
        let mut make = process::command("make");
        make.arg("-C").arg(&kernel);
        make.arg(variable("O", &out)).arg(format!("ARCH={}", target.arch));
        make.arg(variable("LLVM", Path::new(&llvm))).arg(format!("-j{jobs}"));
        process::run(make.args(args))
    };

    // The complete configuration of the released kernel; copied only when it differs, so that an
    // unchanged one does not make the whole kernel build again.
    let released = repository()?.join(format!("android/tools/kernel/config-6.18-{}", target.arch));
    let config = out.join(".config");
    if !files::same(&released, &config) {
        copy(&released, &config)?;
    }
    make(&["olddefconfig".to_owned()])?;
    let text = fs::read_to_string(&config).at(&config)?;
    for flag in REQUIRED {
        if !text.lines().any(|line| line == flag) {
            return Err(fail(format!("missing {flag}")));
        }
    }
    // In-tree modpost writes Module.symvers for the external KernelSU-Next build too.
    make(&[target.goal.to_owned(), "modules".to_owned()])?;

    // KernelSU-Next's Kbuild numbers the module by counting the commits of its git tree, which our
    // patches on top would change: the number is the upstream tag's, the one its ksud expects.
    let git = |args: &[&str]| process::text(process::command("git").arg("-C").arg(&ksu).args(args));
    let tag = git(&["describe", "--tags", "--abbrev=0"])?;
    let count = git(&["rev-list", "--count", &tag])?;
    let version = count.parse::<u64>().ok().and_then(|c| c.checked_add(30_000));
    let version = version.ok_or_else(|| fail(format!("git rev-list --count {tag}: {count}")))?;
    let mut of_ksu = vec![
        format!("M={}", ksu.join("kernel").display()),
        format!("MO={}", out.join("kernelsu").display()),
        "CONFIG_KSU=m".to_owned(),
        "GIT_ROOT=".to_owned(),
        "KSU_GIT_VERSION_VALID=1".to_owned(),
        format!("KSU_GIT_VERSION={count}"),
        format!("KSU_GIT_TAG={tag}"),
    ];
    of_ksu.extend(target.extra.iter().map(|e| (*e).to_owned()));
    of_ksu.push("modules".to_owned());
    make(&of_ksu)?;

    // All three modules must name this kernel release.
    let release = out.join("include/config/kernel.release");
    let release = fs::read_to_string(&release).at(&release)?;
    let release = release.trim_end_matches('\n');
    let modules = [
        out.join("kernelsu/kernelsu.ko"),
        out.join("drivers/usb/usbip/usbip-core.ko"),
        out.join("drivers/usb/usbip/vhci-hcd.ko"),
    ];
    for module in &modules {
        let magic = vermagic(module)?;
        if !magic.starts_with(&format!("{release} ")) {
            let module = module.display();
            return Err(fail(format!("{module} is for '{magic}', the kernel is {release}")));
        }
    }

    let pair = out.join("wsa-rust");
    make_dir(&pair)?;
    let image = out.join(target.image);
    for (from, name) in std::iter::once(&image).chain(&modules).zip(KERNEL_FILES) {
        copy(from, &pair.join(name))?;
    }
    // The KernelSU-Next release the module is from: its manager and ksud must be the same one
    // (`package --kernelsu`).
    let put = |name: &str, text: &str| fs::write(pair.join(name), text).at(&pair.join(name));
    put("kernelsu.txt", &format!("{tag} {version}\n"))?;
    let sums = files::sha256sum(&pair, &KERNEL_FILES)?;
    put("SHA256SUMS", &sums)?;
    print!("kernel {release}, KernelSU-Next {tag} {version}:\n{sums}");
    Ok(())
}

/// `NAME=path`, whatever bytes the path has.
fn variable(name: &str, path: &Path) -> OsString {
    let mut text = OsString::from(format!("{name}="));
    text.push(path);
    text
}

/// The `LLVM=` of the newest `llvm-*/bin` of a folder that has clang and ld.lld.
fn newest_llvm(lib: &Path) -> Option<OsString> {
    let mut found: Vec<(Vec<u64>, PathBuf)> = fs::read_dir(lib)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let version = name.strip_prefix("llvm-")?;
            let version = version.split(|c: char| !c.is_ascii_digit());
            let version = version.map(|n| n.parse().unwrap_or(0)).collect();
            Some((version, entry.path().join("bin")))
        })
        .filter(|(_, bin)| executable(&bin.join("clang")) && executable(&bin.join("ld.lld")))
        .collect();
    found.sort();
    let mut bin = found.pop()?.1.into_os_string();
    bin.push("/");
    Some(bin)
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    return fs::metadata(path)
        .is_ok_and(|m| m.is_file() && std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0);
    #[cfg(not(unix))]
    path.is_file()
}

/// `usbip-test <wsa-rust folder> [qemu args...]`: a diskless x86_64 guest that loads both USB/IP modules
/// and imports a synthetic device. No Windows host, network device or USB hardware.
pub fn test_usbip(args: &[String]) -> Result<()> {
    let Some((pair, more)) = args.split_first() else {
        return Err(usage(
            "usbip-test <the x64 wsa-rust kernel output folder> [qemu args...]",
        ));
    };
    let pair = Path::new(pair).canonicalize().at(Path::new(pair))?;
    let root = files::Temporary::new()?;
    make_dir(&root.join("sys"))?;
    guest::usbip_init(&repository()?, &root.join("init"))?;
    for name in ["usbip-core.ko", "vhci-hcd.ko"] {
        copy(&pair.join(name), &root.join(name))?;
    }
    let initrd = root.join("ramfs");
    let mut cpio = process::command("cpio");
    cpio.args(["-o", "-H", "newc", "--owner=0:0"]).current_dir(&*root);
    let archive = filter(&mut cpio, b"init\nsys\nusbip-core.ko\nvhci-hcd.ko\n", false)?;
    fs::write(&initrd, archive).at(&initrd)?;

    let mut qemu = process::command("timeout");
    qemu.args(["60", "qemu-system-x86_64"]);
    qemu.args("-accel tcg -cpu max -m 1024 -smp 2 -nodefaults".split(' '));
    qemu.args("-display none -serial stdio -no-reboot -nic none".split(' '));
    qemu.arg("-kernel").arg(pair.join("kernel")).arg("-initrd").arg(&initrd);
    qemu.args(["-append", "console=ttyS0 rdinit=/init panic=1 loglevel=6"]);
    let console = filter(qemu.args(more), b"", true)?;
    if console
        .split(|b| *b == b'\n')
        .any(|line| line.starts_with(b"WSA_VSOCK_VHCI_OK"))
    {
        Ok(())
    } else {
        Err(fail("the guest did not say WSA_VSOCK_VHCI_OK"))
    }
}

/// Runs a program that must succeed with `input`; what it writes, also to the console if `show`.
fn filter(command: &mut Command, input: &[u8], show: bool) -> Result<Vec<u8>> {
    let program = command.get_program().to_string_lossy().into_owned();
    let broken = |e| fail(format!("{program}: {e}"));
    command.stdin(if input.is_empty() {
        Stdio::null()
    } else {
        Stdio::piped()
    });
    let mut child = command.stdout(Stdio::piped()).spawn().map_err(broken)?;
    if let Some(mut stdin) = child.stdin.take() {
        // A few names: they fit in the pipe. A program that does not read them says so when it ends.
        let _ = stdin.write_all(input);
    }
    let mut written = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let mut buffer = [0u8; 4096];
        loop {
            let n = stdout.read(&mut buffer).map_err(broken)?;
            if n == 0 {
                break;
            }
            written.extend_from_slice(&buffer[..n]);
            if show {
                let mut console = std::io::stdout().lock();
                let _ = console.write_all(&buffer[..n]).and_then(|()| console.flush());
            }
        }
    }
    let status = child.wait().map_err(broken)?;
    if status.success() {
        Ok(written)
    } else {
        Err(process::failed(&program, status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_complete_llvm() {
        let lib = files::Temporary::new().unwrap();
        assert_eq!(newest_llvm(&lib), None);
        for (version, programs) in [("9", 2), ("21", 2), ("22", 1), ("3.8", 2)] {
            let bin = lib.join(format!("llvm-{version}/bin"));
            make_dir(&bin).unwrap();
            for program in &["clang", "ld.lld"][..programs] {
                fs::write(bin.join(program), "").unwrap();
                files::set_mode(&bin.join(program), 0o755).unwrap();
            }
        }
        let mut expected = lib.join("llvm-21").join("bin").into_os_string();
        expected.push("/");
        assert_eq!(newest_llvm(&lib), Some(expected));
    }

    #[test]
    fn a_wrong_command_line() {
        let args = |list: &[&str]| list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        assert_eq!(build(&args(&["x86", "a", "b", "c"])).unwrap_err().code, 2);
        assert_eq!(build(&args(&["x64", "a", "b"])).unwrap_err().code, 2);
        assert_eq!(build(&args(&["x64", "a", "b", "c"])).unwrap_err().code, 1);
    }
}
