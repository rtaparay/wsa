// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Whole releases from small synthetic components, and the comparison with the shell script.

use crate::check::check;
use crate::device_host::{Known, known, patch};
use crate::error::Result;
use crate::package::{Arch, Options, package};
use crate::tools::Tools;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use wsa_manifest::Sha256Digest;

/// A folder of its own for a test, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `size` bytes, half of them noise.
fn bytes(seed: u64, size: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..size)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            if i / 512 % 2 == 0 { x as u8 } else { 0x41 }
        })
        .collect()
}

fn digest(bytes: &[u8]) -> Sha256Digest {
    Sha256Digest(Sha256::digest(bytes).into())
}

/// A PE file with one section at RVA 0x1000, file offset 0x400.
fn device_host() -> (Vec<u8>, Known) {
    let mut data = vec![0u8; 0x600];
    let mut put = |at: usize, value: &[u8]| data[at..at + value.len()].copy_from_slice(value);
    put(0x3c, &0x80u32.to_le_bytes());
    put(0x86, &1u16.to_le_bytes());
    put(0x94, &0xf0u16.to_le_bytes());
    let section = 0x80 + 24 + 0xf0;
    for (i, value) in [0x200u32, 0x1000, 0x200, 0x400].into_iter().enumerate() {
        put(section + 8 + 4 * i, &value.to_le_bytes());
    }
    put(0x410, &[0x55]);
    let before = digest(&data);
    let mut patched = data.clone();
    patched[0x410] = 0xc3;
    let known = Known {
        before,
        after: digest(&patched),
        patches: vec![(0x1010, vec![0x55], vec![0xc3])],
    };
    (data, known)
}

const LONG: &str =
    "Assets/a-folder-with-quite-a-long-name/another-folder-with-quite-a-long-name/and-then-a-file-with-a-long-name.png";

/// Images, an unpacked WSA package and an overlay in `folder`.
fn inputs(folder: &Folder) -> Options {
    for (seed, name) in ["system", "system_ext", "product"].into_iter().enumerate() {
        folder.write(
            &format!("images/{name}.vhdx"),
            bytes(seed as u64, 300_000 + 1000 * seed),
        );
    }
    let (dll, known) = device_host();
    folder.write("wsa/wsldevicehost.dll", dll);
    folder.write("wsa/AppxManifest.xml", "<Package/>\n");
    folder.write("wsa/WsaClient/WsaClient.exe", bytes(10, 5000));
    folder.write("wsa/WsaClient/libGLESv2.dll", bytes(11, 512));
    folder.write("wsa/empty.txt", "");
    // The order of names: "a-b", "a" and what it holds, "a.txt" sort by the bytes of each name.
    for name in [
        "a/z.txt",
        "a/b/c.txt",
        "a-b",
        "a.txt",
        "B.txt",
        "Assets/zażółć.txt",
        LONG,
    ] {
        folder.write(&format!("wsa/{name}"), name);
    }
    for name in [
        "Tools/kernel",
        "Tools/other",
        "pri/x.pri",
        "xml/x.xml",
        "Install.ps1",
        "Run.bat",
        "vendor.vhdx",
        "metadata.vhdx",
        "userdata.vhdx",
    ] {
        folder.write(&format!("wsa/{name}"), bytes(name.len() as u64, 70_000));
    }
    let overlay = bytes(12, 900);
    folder.write("overlay/WsaClient/libGLESv2.dll", &overlay);
    folder.write(
        "overlay/SHA256SUMS.txt",
        // Without the end of the last line: the script passed such a file over once.
        format!("{}  WsaClient/libGLESv2.dll", digest(&overlay)),
    );
    Options {
        images: folder.0.join("images"),
        wsa: folder.0.join("wsa"),
        initrd: folder.write("initrd.img", bytes(13, 40_000)),
        kernel: None,
        out: folder.0.join("out"),
        version: "15.0.1".into(),
        android: "Android 15".into(),
        variant: "Google Play".into(),
        base_url: String::new(),
        wsapatch: Some(folder.write("WSAPatch.exe", bytes(14, 3000))),
        overlay: Some(folder.0.join("overlay")),
        arch: Arch::X64,
        vendor_audio: None,
        kernelsu: Some(("v3.4.2".into(), 33355)),
        vendor_as_is: true,
        tools: Tools {
            prefix: vec!["no-such-program-of-xtask".into()],
            ..Tools::default()
        },
        device_hosts: vec![known],
    }
}

fn run(options: &Options) -> Result<String> {
    let lines = RefCell::new(String::new());
    let result = package(options, &|line| lines.borrow_mut().push_str(&format!("{line}\n")));
    result.map(|()| lines.into_inner())
}

fn problems(dir: &Path) -> String {
    check(dir, true, &|_| {}).unwrap().join("\n")
}

fn words(text: &[&str]) -> Vec<String> {
    text.iter().map(|&s| s.to_owned()).collect()
}

/// The unpacked bytes of a stream.
fn unpacked(path: &Path) -> Vec<u8> {
    let mut out = Vec::new();
    let file = fs::File::open(path).unwrap();
    std::io::Read::read_to_end(&mut wsa_unpack::zstd::ZstdDecoder::new(file), &mut out).unwrap();
    out
}

#[test]
fn a_release_reads_back() {
    let folder = Folder::new("release");
    let mut options = inputs(&folder);
    let log = run(&options).unwrap();
    assert!(log.contains("windows: WsaClient/libGLESv2.dll from overlay"), "{log}");
    assert!(log.contains("vendor image used as unpacked"), "{log}");
    assert!(!options.out.join(".work").exists());
    assert_eq!(problems(&options.out), "");

    let manifest = crate::app::read(&fs::read(options.out.join("manifest.json")).unwrap()).unwrap();
    let ids: Vec<&str> = manifest.components.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "system",
            "system_ext",
            "product",
            "vendor",
            "kernel",
            "initrd",
            "windows",
            "metadata",
            "userdata",
            "wsapatch"
        ]
    );
    assert!(manifest.find("wsapatch").unwrap().optional);
    assert_eq!(manifest.kernelsu.as_ref().unwrap().version, 33355);

    // The Windows part as the product unpacks it: the overlay's file, the patched device host, and
    // nothing of what has its own component.
    let root = folder.0.join("installed");
    let zst = fs::File::open(options.out.join("windows.tar.zst")).unwrap();
    let mut sink = wsa_unpack::FsSink::new(&root);
    wsa_unpack::unpack_archive(zst, &mut sink, &wsa_unpack::SafeRelPath::root(), None).unwrap();
    sink.into_staged().commit().unwrap();
    assert_eq!(fs::read(root.join("WsaClient/libGLESv2.dll")).unwrap(), bytes(12, 900));
    assert_eq!(fs::read(root.join("wsldevicehost.dll")).unwrap()[0x410], 0xc3);
    assert_eq!(fs::read(root.join(LONG)).unwrap(), LONG.as_bytes());
    assert!(root.join("Assets/zażółć.txt").is_file());
    for name in [
        "Tools",
        "pri",
        "xml",
        "Install.ps1",
        "Run.bat",
        "vendor.vhdx",
        "metadata.vhdx",
    ] {
        assert!(!root.join(name).exists(), "{name}");
    }

    // Again: nothing is compressed twice, and only what changed is.
    let before = fs::read(options.out.join("manifest.json")).unwrap();
    let log = run(&options).unwrap();
    assert_eq!(log.matches(": unchanged").count(), 10, "{log}");
    assert_eq!(fs::read(options.out.join("manifest.json")).unwrap(), before);
    folder.write("images/product.vhdx", bytes(99, 1234));
    options.version = "15.0.2".into();
    let log = run(&options).unwrap();
    assert_eq!(log.matches(": unchanged").count(), 9, "{log}");
    assert!(log.contains("product: compressing 1.3K"), "{log}");
    assert_eq!(problems(&options.out), "");
    let sources = fs::read_to_string(options.out.join(".sources")).unwrap();
    assert_eq!(sources.lines().count(), 10);
}

#[test]
fn refuses_what_does_not_belong_together() {
    let folder = Folder::new("refuses");
    let options = inputs(&folder);
    let error = |o: &Options| run(o).unwrap_err().to_string();

    let mut o = options.clone();
    o.vendor_as_is = false;
    assert!(error(&o).contains("--vendor-as-is"));
    o = options.clone();
    o.arch = Arch::Arm64;
    assert!(error(&o).contains("--vendor-audio"));
    o = options.clone();
    o.device_hosts = known();
    assert!(error(&o).contains("not a known WSA 2407 file"));

    // The kernel and system_ext of one build.
    o = options.clone();
    o.kernel = Some(folder.write("kernel/kernel", "new"));
    folder.write("kernel/SHA256SUMS", "00  vhci-hcd.ko\n");
    assert!(error(&o).contains("missing system_ext.vhdx.pair"));
    let system_ext = digest(&fs::read(folder.0.join("images/system_ext.vhdx")).unwrap());
    let pair = format!("{system_ext}  system_ext.vhdx\n{}  kernel\n", digest(b"new"));
    folder.write("images/system_ext.vhdx.pair", &pair);
    run(&o).unwrap();
    assert!(error(&options).contains("Tools/kernel does not match the system_ext kernel pair"));
    fs::remove_file(folder.0.join("images/system_ext.vhdx.pair")).unwrap();

    // The overlay: a last line without its end counts too, names stay inside, sums match.
    folder.write("overlay/stray.dll", "x");
    folder.write("overlay/SHA256SUMS.txt", format!("{} *stray.dll", digest(b"x")));
    assert!(error(&options).contains("stray.dll replaces nothing"));
    folder.write("overlay/SHA256SUMS.txt", format!("{}  ../initrd.img\r\n", digest(b"x")));
    assert!(error(&options).contains("not a checksum line"));
    folder.write("overlay/SHA256SUMS.txt", format!("{}  a.txt\r\n", digest(b"y")));
    folder.write("overlay/a.txt", "x");
    assert!(error(&options).contains("do not match"));
}

#[test]
fn command_lines() {
    let parse = |text: &[&str]| Options::parse(&words(text));
    let base = [
        "--images",
        "i",
        "--wsa",
        "w",
        "--initrd",
        "r",
        "--out",
        "o",
        "--version",
        "1",
    ];
    let with = |more: &[&str]| parse(&[base.as_slice(), more].concat());
    let o = with(&[]).unwrap();
    assert_eq!((o.android.as_str(), o.variant.as_str()), ("Android 15", "Google Play"));
    assert_eq!(
        with(&["--kernelsu", "v3.4.2 33355"]).unwrap().kernelsu.unwrap().1,
        33355
    );
    for bad in ["3.4.2 1", "v 1", "v3.4.2", "v3.4.2 x", "v3.4.2  1", "v3;x 1"] {
        assert_eq!(with(&["--kernelsu", bad]).unwrap_err().code, 2, "{bad}");
    }
    assert_eq!(with(&["--arch", "arm"]).unwrap_err().code, 2);
    assert_eq!(with(&["--out"]).unwrap_err().code, 2);
    assert_eq!(with(&["--nothing"]).unwrap_err().code, 2);
    assert_eq!(parse(&base[2..]).unwrap_err().to_string(), "--images is required");
}

#[test]
fn check_finds_damage() {
    let folder = Folder::new("damage");
    let options = inputs(&folder);
    run(&options).unwrap();
    let out = &options.out;
    let manifest = fs::read_to_string(out.join("manifest.json")).unwrap();

    let product = fs::read(out.join("product.vhdx.zst")).unwrap();
    fs::write(out.join("product.vhdx.zst"), &product[1..]).unwrap();
    fs::remove_file(out.join("kernel.zst")).unwrap();
    let found = problems(out);
    assert!(found.contains("product: ") && found.contains("bytes packed"), "{found}");
    assert!(found.contains("kernel: "), "{found}");
    assert_eq!(found.lines().count(), 2, "{found}");
    fs::write(out.join("product.vhdx.zst"), &product).unwrap();

    // The stream is the listed one, but the manifest lies about what is inside.
    run(&options).unwrap();
    let listed = digest(&fs::read(folder.0.join("images/product.vhdx")).unwrap()).to_hex();
    fs::write(out.join("manifest.json"), manifest.replace(&listed, &"0".repeat(64))).unwrap();
    assert!(problems(out).contains("product: The component does not match the release"));
    let size = format!("\"size\": {}", unpacked(&out.join("windows.tar.zst")).len());
    assert!(manifest.contains(&size));
    fs::write(out.join("manifest.json"), manifest.replace(&size, "\"size\": 9999999")).unwrap();
    assert!(problems(out).contains("instead of 9999999"));
}

#[test]
fn the_setup_in_the_manifest() {
    let folder = Folder::new("app");
    let options = inputs(&folder);
    run(&options).unwrap();
    let manifest = options.out.join("manifest.json");
    let packaged = fs::read_to_string(&manifest).unwrap();
    let msi = folder.write("out/WSA-Rust.msi", "not a Setup");
    let other = folder.write("out/WSA-Next.msi", "not a Setup");
    let app = |msi: &Path, more: &[&str]| {
        let paths = ["--manifest", manifest.to_str().unwrap(), "--msi", msi.to_str().unwrap()];
        crate::app::command(&words(&[paths.as_slice(), more].concat()))
    };
    let error = app(&msi, &["--version", "0.5.0"]).unwrap_err().to_string();
    assert!(error.contains("--allow-unsigned"), "{error}");
    assert_eq!(
        app(&other, &["--version", "0.5.0", "--allow-unsigned"])
            .unwrap_err()
            .code,
        2
    );
    assert_eq!(
        app(&msi, &["--version", "v0.5", "--allow-unsigned"]).unwrap_err().code,
        2
    );
    let newer = ["--version", "0.5.0", "--minimum", "0.6.0", "--allow-unsigned"];
    assert_eq!(app(&msi, &newer).unwrap_err().code, 2);
    assert_eq!(fs::read_to_string(&manifest).unwrap(), packaged);

    app(&msi, &["--version", "0.5.0", "--minimum", "0.4.9", "--allow-unsigned"]).unwrap();
    let written = fs::read_to_string(&manifest).unwrap();
    assert!(written.starts_with(packaged.strip_suffix("\n}\n").unwrap()));
    assert_eq!(problems(&options.out), "");
    let strict = check(&options.out, false, &|_| {}).unwrap();
    assert_eq!(strict.len(), 1, "{strict:?}");
    fs::write(&msi, "another").unwrap();
    assert!(problems(&options.out).contains("app: the Setup is not the one"));
}

#[cfg(windows)]
#[test]
fn own_setup_is_the_products() {
    let read = crate::app::read;
    let text = |url: &str| {
        format!(
            "{{\"format\":1,\"version\":\"1\",\"components\":[{{\"id\":\"a\",\"kind\":\"file\",\"target\":\"a\",\
             \"url\":\"a\",\"packedSize\":1,\"packedSha256\":\"{0}\"}}],\
             \"app\":{{\"version\":\"1\",\"url\":\"{url}\",\"size\":1,\"sha256\":\"{0}\"}}}}",
            "0".repeat(64)
        )
    };
    for url in [
        "WSA-Rust.msi",
        "wsa-rust-arm64.MSI",
        "https://x/y/WSA-Rust.msi?a=b#c",
        "WSA-Next.msi",
        "https://x/WSA-Next.msi?WSA-Rust.msi",
        "WSA-Rust.exe",
        "WSA-Rust.msi/x",
        "x",
    ] {
        let app = read(text(url).as_bytes()).unwrap().app.unwrap();
        assert_eq!(crate::app::own_setup(url), wsa_core::update::own_setup(&app), "{url}");
    }
}

#[cfg(windows)]
#[test]
fn the_catalog_lists_the_manifest() {
    let folder = Folder::new("a catalog's folder");
    let options = inputs(&folder);
    run(&options).unwrap();
    let manifest = options.out.join("manifest.json");
    crate::catalog::command(&words(&["--manifest", manifest.to_str().unwrap()])).unwrap();
    assert_eq!(problems(&options.out), "");
    let strict = check(&options.out, false, &|_| {}).unwrap();
    assert_eq!(strict, ["manifest.cat: not signed by the publisher"]);
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push('\n');
    fs::write(&manifest, text).unwrap();
    assert!(problems(&options.out).contains("it does not list this manifest"));
}

#[test]
fn patches_the_device_host_once() {
    let (mut data, known) = device_host();
    let known = [known];
    assert!(patch(&mut data, &known).unwrap().contains("patched ("));
    assert_eq!(data[0x410], 0xc3);
    assert!(patch(&mut data, &known).unwrap().contains("already"));
    data[0] = 1;
    assert!(patch(&mut data, &known).is_err());
    assert!(patch(&mut [], &known).is_err());
    // Known bytes, another place: not patched.
    let (mut data, mut other) = device_host();
    other.patches[0].0 = 0x9000;
    assert!(patch(&mut data, &[other]).is_err());
}

#[test]
fn sizes_as_numfmt_prints_them() {
    for (bytes, text) in [
        (0, "0"),
        (1023, "1023"),
        (1024, "1.0K"),
        (1025, "1.1K"),
        (10_000, "9.8K"),
        (10_240, "10K"),
        (10_241, "11K"),
        (1_048_575, "1.0M"),
        (5_000_000_000, "4.7G"),
    ] {
        assert_eq!(crate::hash::iec(bytes), text, "{bytes}");
    }
}

/// The distribution and the folder of extra tools the comparisons use.
fn wsl() -> (String, String) {
    let var = |name| std::env::var(name).unwrap_or_default();
    (var("XTASK_WSL"), var("XTASK_WSL_TOOLS"))
}

/// Runs a shell script in the distribution, with the extra tools in its PATH.
fn shell(script: &str, args: &[&str]) -> String {
    let tools = wsl_tools();
    let output = tools
        .output("bash", &[&["-c", script, "bash"], args].concat(), b"")
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr).into_owned() + &String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    text
}

fn wsl_tools() -> Tools {
    let (distribution, extra) = wsl();
    let mut tools = Tools::new(Some(&distribution));
    tools.prefix.extend([
        "env".to_owned(),
        format!("PATH={extra}/usr/bin:/usr/sbin:/usr/bin:/sbin:/bin"),
        format!("LD_LIBRARY_PATH={extra}/usr/lib/x86_64-linux-gnu"),
    ]);
    tools
}

/// The shell script on the inputs of `folder`, copied to the distribution's own file system (a
/// Windows drive has no modes there); its output folder, copied back.
fn script(folder: &Folder, more: &str) -> PathBuf {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/android");
    let text = fs::read_to_string(repository.join("package-release.sh")).unwrap();
    folder.write("script/package-release.sh", text);
    // The real patch script, knowing the synthetic file.
    let python = fs::read_to_string(repository.join("patch-wsldevicehost.py")).unwrap();
    let (_, known) = device_host();
    let entry = format!(
        "KNOWN = {{\n    \"{}\": (\"{}\", [(0x1010, b\"\\x55\", RET_X64)]),\n",
        known.before, known.after
    );
    folder.write(
        "script/patch-wsldevicehost.py",
        python.replacen("KNOWN = {\n", &entry, 1),
    );
    let run = format!(
        "set -euo pipefail; umask 022; here=$1; d=$(mktemp -d); trap 'rm -rf \"$d\"' EXIT\n\
         for i in images wsa overlay initrd.img WSAPatch.exe audio; do\n\
           if [[ -e $here/$i ]]; then cp -r --no-preserve=mode \"$here/$i\" \"$d/\"; fi\n\
         done\n\
         bash \"$here/script/package-release.sh\" --images \"$d/images\" --wsa \"$d/wsa\" --initrd \"$d/initrd.img\" \
           --out \"$d/out\" --version 15.0.1 --wsapatch \"$d/WSAPatch.exe\" --overlay \"$d/overlay\" \
           --kernelsu 'v3.4.2 33355' {more}\n\
         cp -r \"$d/out\" \"$here/script-out\""
    );
    let here = wsl_tools().path(&folder.0.join("x")).unwrap();
    println!("{}", shell(&run, &[here.strip_suffix("/x").unwrap()]));
    folder.0.join("script-out")
}

/// A manifest without what depends on the version of zstd.
fn without_packed(dir: &Path) -> String {
    let text = fs::read_to_string(dir.join("manifest.json")).unwrap();
    text.lines()
        .map(|line| line.split("packedS").next().unwrap().to_owned() + "\n")
        .collect()
}

/// `XTASK_WSL=Ubuntu XTASK_WSL_TOOLS=<folder with usr/bin/zstd, usr/bin/qemu-img>`
#[test]
#[ignore = "needs WSL with the script's tools (XTASK_WSL, XTASK_WSL_TOOLS)"]
fn the_same_release_as_the_script() {
    let folder = Folder::new("compare");
    let mut options = inputs(&folder);
    // A vendor image that needs no cleaning and is a real VHDX for qemu-img.
    vendor_image(&folder, false);
    options.tools = wsl_tools();
    options.vendor_as_is = false;
    let theirs = script(&folder, "");
    println!("{}", run(&options).unwrap());
    same_release(&options.out, &theirs, true);
    // The script's output folder is taken over as it is: nothing is compressed again.
    options.out = theirs;
    assert_eq!(run(&options).unwrap().matches(": unchanged").count(), 10);
}

fn same_release(ours: &Path, theirs: &Path, sources: bool) {
    assert_eq!(problems(theirs), "");
    assert_eq!(problems(ours), "");
    assert_eq!(without_packed(ours), without_packed(theirs));
    for name in [
        "windows.tar.zst",
        "system.vhdx.zst",
        "initrd.img.zst",
        "WSAPatch.exe.zst",
    ] {
        let (a, b) = (unpacked(&ours.join(name)), unpacked(&theirs.join(name)));
        let differs = a.iter().zip(&b).position(|(a, b)| a != b);
        assert_eq!((a.len(), differs), (b.len(), None), "{name}");
        let same = fs::read(ours.join(name)).unwrap() == fs::read(theirs.join(name)).unwrap();
        println!(
            "{name}: the zstd streams are {}",
            if same { "identical" } else { "different" }
        );
    }
    if sources {
        let read = |dir: &Path| fs::read_to_string(dir.join(".sources")).unwrap();
        assert_eq!(read(ours), read(theirs));
    }
}

/// `wsa/vendor.vhdx`: an ext4 image laid out like Microsoft's, with what the cleaning changes.
fn vendor_image(folder: &Folder, dirty: bool) {
    const MAKE: &str = r#"set -euo pipefail; here=$1; dirty=$2; d=$(mktemp -d); trap 'rm -rf "$d"' EXIT
v=$d/v; mkdir -p $v/etc/init $v/etc/vintf/manifest $v/bin/hw
for a in arm64 x86_64; do
  echo "on early-init" > $v/etc/init/init.windows_$a.rc
  [[ $dirty == 1 ]] && echo "on fs" > $v/etc/init/init.windows_$a.rc.backup
done
echo 32-bit > $v/bin/hw/android.hardware.audio.service
echo omx > $v/etc/init/android.hardware.media.omx@1.0-service.rc
echo cas > $v/etc/init/android.hardware.cas@1.2-service.rc
echo cas > $v/etc/vintf/manifest/android.hardware.cas@1.2-service.xml
echo other > $v/etc/init/other.rc
printf 'ro.a=1\ndebug.stagefright.ccodec=0\nro.b=2\n' > $v/build.prop
printf '%s\n' '<manifest version="1.0" type="device">' '    <hal format="hidl">' \
  '        <name>android.hardware.media.omx</name>' '    </hal>' '    <hal format="hidl">' \
  '        <name>android.hardware.drm</name>' '    </hal>' '</manifest>' > $v/etc/vintf/manifest.xml
mke2fs -q -t ext4 -b 4096 -d $v $d/vendor.img 24M
printf 'u:object_r:audio_exec:s0\0' > $d/l1; printf 'u:object_r:vendor_file:s0\0' > $d/l2
debugfs -w -f - $d/vendor.img > /dev/null 2>&1 << EOF
ea_set -f $d/l1 /bin/hw/android.hardware.audio.service security.selinux
sif /bin/hw/android.hardware.audio.service mode 0100755
sif /bin/hw/android.hardware.audio.service gid 2000
ea_set -f $d/l2 /etc/vintf/manifest.xml security.selinux
ea_set -f $d/l2 /build.prop security.selinux
sif /build.prop mode 0100600
sif /etc/init/init.windows_x86_64.rc uid 1001
sif /etc/init/init.windows_arm64.rc uid 1001
EOF
qemu-img convert -f raw -O vhdx -o subformat=dynamic $d/vendor.img $d/vendor.vhdx
cp $d/vendor.vhdx "$here/wsa/vendor.vhdx""#;
    let here = wsl_tools().path(&folder.0.join("x")).unwrap();
    shell(MAKE, &[here.strip_suffix("/x").unwrap(), if dirty { "1" } else { "0" }]);
}

/// What a cleaned image holds: every file with its mode, owner, label and contents.
fn vendor_contents(folder: &Folder, out: &str) -> String {
    const LIST: &str = r#"set -euo pipefail; d=$(mktemp -d); trap 'rm -rf "$d"' EXIT
qemu-img convert -f vhdx -O raw "$1" $d/vendor.img; e2fsck -fn $d/vendor.img > /dev/null 2>&1; stat -c %s $d/vendor.img
for f in /build.prop /etc/vintf/manifest.xml /bin/hw/android.hardware.audio.service \
  /etc/init/init.windows_{x86_64,arm64}.rc{,.backup} /etc/init/other.rc \
  /etc/init/android.hardware.{media.omx@1.0,cas@1.2}-service.rc /etc/vintf/manifest/android.hardware.cas@1.2-service.xml; do
  echo "== $f"; debugfs -R "stat $f" $d/vendor.img 2>/dev/null | grep -oE '(Mode|User|Group|Size): +[0-9]+' || true
  debugfs -R "ea_get $f security.selinux" $d/vendor.img 2>&1 | grep -v ^debugfs || true
  debugfs -R "cat $f" $d/vendor.img 2>/dev/null
done"#;
    let path = folder.0.join(out).join(".vendor/vendor.vhdx");
    shell(LIST, &[&wsl_tools().path(&path).unwrap()])
}

#[test]
#[ignore = "needs WSL with the script's tools (XTASK_WSL, XTASK_WSL_TOOLS)"]
fn the_same_vendor_image_as_the_script() {
    for (arch, more) in [
        (Arch::X64, ""),
        (Arch::Arm64, "--arch arm64 --vendor-audio \"$d/audio\""),
    ] {
        let folder = Folder::new(&format!("vendor-{}", arch.as_str()));
        let mut options = inputs(&folder);
        vendor_image(&folder, true);
        options.arch = arch;
        options.vendor_audio = Some(folder.write("audio", bytes(20, 2_000_000)));
        options.tools = wsl_tools();
        options.vendor_as_is = false;
        let theirs = script(&folder, more);
        let log = run(&options).unwrap();
        println!("{log}");
        assert!(log.contains(".rc.backup"), "{log}");
        let ours = vendor_contents(&folder, "out");
        assert_eq!(ours, vendor_contents(&folder, "script-out"));
        assert!(ours.contains("== /etc/init/other.rc\n"), "{ours}");
        let key = |dir: &Path| fs::read_to_string(dir.join(".vendor/source")).unwrap();
        assert_eq!(key(&options.out), key(&theirs));
        // The next run takes the cleaned image as it is.
        let log = run(&options).unwrap();
        assert!(log.contains("vendor: cleaned image from"), "{log}");
        assert_eq!(log.matches(": unchanged").count(), 10, "{log}");
        assert_eq!(problems(&options.out), "");
        assert_eq!(problems(&theirs), "");
    }
}
