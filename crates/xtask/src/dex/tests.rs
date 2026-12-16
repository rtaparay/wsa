// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The expected values come from the Python programs this folder replaces, run on the same input.

use super::compat::{Json, parse_classpaths, parse_resources};
use super::model::{Dex, load_classes, opcodes};
use super::ndk_translation::{Image, PATCHES, patch_file};
use super::split::Jar;
use super::{compat, split};
use std::fs;
use std::path::{Path, PathBuf};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("xtask-dex-{name}-{}", std::process::id()));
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

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// --- the translator ------------------------------------------------------------------------------

/// SHA-256 of [`translator`], then after each patch.
const HASHES: [&str; 9] = [
    "fbf1aacad378eb0e7e5f029b8bc00ebf157c45f99975f0f7394e83345449ae7b",
    "31f03a4d2674dbc3cdebe3bdd44b413141013693a00dd8c4504e24c6a163aa9a",
    "a01d4aecdee840e0685348903e703ccec37aba79a9e598d3272845936626add5",
    "8bd0b20c04d2097b214f7d9d7cb9e517fb759701749cd1b2ecc9553490c1d1be",
    "bc89381f8a804c88fc33317914a8246e3970fe479c0a990de82a3d563108af97",
    "69de60c0f9994fa4d264c519c4341659595a730454a3afbb67a6212ccf36ee7f",
    "0a5afe8a624f943b1d166f140e2749dcb351bd7bec3747e08097c5bd5682bbe1",
    "4473a22ae067335ae68460ddbe874fd607a9adaae0c846014134c9e88ec8f0fd",
    "409ceafb8ac5e0f0478d7e4568db54d52c8d2e00826835939bb6d0f23be38580",
];

/// Patch, address, code, and what the script says when its last byte is another one.
const SITES: &[(usize, usize, &str, &str)] = &[
    (
        0,
        0x4433aa,
        "4885c04c0f45e0",
        "unexpected code at the OpenatForGuest site",
    ),
    (
        0,
        0x45ff00,
        "zeros:155",
        "no free padding for the cave after the executable segment",
    ),
    (
        1,
        0x351450,
        "4181e6ffffff7f",
        "unexpected code for ConvertVAList len > 0 at 0x351450",
    ),
    (
        1,
        0x351457,
        "488b4320",
        "unexpected code for ConvertVAList resume at 0x351457",
    ),
    (
        1,
        0x351740,
        "554889e58b4e18",
        "unexpected code for GuestVAListParams constructor at 0x351740",
    ),
    (
        1,
        0x351824,
        "e887b51000",
        "unexpected code for end of the constructor's assert at 0x351824",
    ),
    (
        1,
        0x37096e,
        "0f856c040000",
        "unexpected code for GenCode check 1 at 0x37096e",
    ),
    (
        1,
        0x370aa2,
        "0f8557030000",
        "unexpected code for GenCode check 2 at 0x370aa2",
    ),
    (
        1,
        0x355fa4,
        "e8278e1000",
        "unexpected code for HeavyOptimizeRegion at 0x355fa4",
    ),
    (
        1,
        0x356407,
        "4c8b4d98488b4da0448b45a8eb12",
        "unexpected code for HandleLiteCounterThresholdReached at 0x356407",
    ),
    (
        1,
        0x370de0,
        "4889dfe868e20e00",
        "unexpected code for GenCode's assert block at 0x370de0",
    ),
    (
        1,
        0x35623f,
        "4c8b4dc0488b4dc8448b45d0",
        "unexpected code for TranslateRegionAtFirstGear at 0x35623f",
    ),
    (
        2,
        0x3518a0,
        "554889e5415741564154534883ec104889f3",
        "unexpected code for JavaVM trampoline 0x3518a0 at 0x3518a0",
    ),
    (
        2,
        0x3518c2,
        "4c8b6608",
        "unexpected code for JNIEnv** load at 0x3518a0 at 0x3518c2",
    ),
    (
        2,
        0x3518d1,
        "e82ab51000",
        "unexpected code for lock call at 0x3518a0 at 0x3518d1",
    ),
    (
        2,
        0x3519e0,
        "554889e5415741564154534883ec104889f3",
        "unexpected code for JavaVM trampoline 0x3519e0 at 0x3519e0",
    ),
    (
        2,
        0x351a02,
        "4c8b6608",
        "unexpected code for JNIEnv** load at 0x3519e0 at 0x351a02",
    ),
    (
        2,
        0x351a11,
        "e8eab31000",
        "unexpected code for lock call at 0x3519e0 at 0x351a11",
    ),
    (
        2,
        0x351ab0,
        "554889e5415741564154534883ec104889f3",
        "unexpected code for JavaVM trampoline 0x351ab0 at 0x351ab0",
    ),
    (
        2,
        0x351ad2,
        "4c8b6608",
        "unexpected code for JNIEnv** load at 0x351ab0 at 0x351ad2",
    ),
    (
        2,
        0x351ae1,
        "e81ab31000",
        "unexpected code for lock call at 0x351ab0 at 0x351ae1",
    ),
    (
        2,
        0x351942,
        "64488b042528000000483b45d8750d4883c4105b415c415e415f5dc3",
        "unexpected code for AttachCurrentThread's epilogue at 0x351942",
    ),
    (
        2,
        0x351963,
        "cccccccccccccccccccccccccc",
        "unexpected code for padding after AttachCurrentThread at 0x351963",
    ),
    (
        3,
        0x34655d,
        "4881ec18060000",
        "unexpected code for ProcessGuestSignal sub rsp at 0x34655d",
    ),
    (
        3,
        0x3467b4,
        "4881c418060000",
        "unexpected code for ProcessGuestSignal add rsp at 0x3467b4",
    ),
    (
        3,
        0x3465e8,
        "488dbdc0faffffbae001000031f6e835981100",
        "unexpected code for ProcessGuestSignal ucontext setup at 0x3465e8",
    ),
    (
        3,
        0x346707,
        "488db5c0faffff",
        "unexpected code for ProcessGuestSignal ucontext arg at 0x346707",
    ),
    (
        3,
        0x346754,
        "488db578fbffff",
        "unexpected code for ProcessGuestSignal restore regs at 0x346754",
    ),
    (
        3,
        0x346760,
        "488b8570fcffff",
        "unexpected code for ProcessGuestSignal restore sp at 0x346760",
    ),
    (
        3,
        0x34676e,
        "488b8578fcffff49898610030000",
        "unexpected code for ProcessGuestSignal restore pc at 0x34676e",
    ),
    (
        3,
        0x45fe70,
        "zeros:144",
        "unexpected code for padding after .plt for fpsimd_context at 0x45fe70",
    ),
    (
        4,
        0x443b17,
        "e8442ccfff",
        "unexpected code for maps emulation append at 0x443b17",
    ),
    (
        4,
        0x4438a6,
        "e8b52ecfff",
        "unexpected code for maps emulation append at 0x4438a6",
    ),
    (
        4,
        0x131714,
        "zeros:97",
        "unexpected code for padding after the read-only segment at 0x131714",
    ),
    (
        4,
        0x45ff9b,
        "zeros:99",
        "unexpected code for padding after patch 1's cave at 0x45ff9b",
    ),
    (
        5,
        0x35555b,
        "4885c074214889c3666666662e0f1f8400000000004c3943087427488b034889c34885c075ef488d35df22d5ff488d156ba4d5ff31c089c7e818781000",
        "unexpected code for ExecuteGuestCall's sp check at 0x35555b",
    ),
    (
        6,
        0x131775,
        "zeros:10379",
        "unexpected code for padding between the read-only and the executable segment at 0x131775",
    ),
    (
        7,
        0x3555f0,
        "554889e54157",
        "unexpected code for berberis_HandleNoExec at 0x3555f0",
    ),
];

fn bytes(code: &str) -> Vec<u8> {
    match code.strip_prefix("zeros:") {
        Some(count) => vec![0; count.parse().unwrap()],
        None => (0..code.len() / 2)
            .map(|i| u8::from_str_radix(&code[2 * i..2 * i + 2], 16).unwrap())
            .collect(),
    }
}

/// A library that has what the patches look for and noise everywhere else. Google's own is not here: it
/// comes in an emulator image.
fn translator() -> Image {
    let mut noise = 1u32;
    let mut data: Vec<u8> = (0..0x461000)
        .map(|_| {
            noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
            (noise >> 24) as u8
        })
        .collect();
    let mut put = |off: usize, bytes: &[u8]| data[off..off + bytes.len()].copy_from_slice(bytes);
    put(0x20, &0x40u64.to_le_bytes());
    put(0x36, &[56, 0, 3, 0]);
    let segments = [
        (4u32, 0u64, 0x131714u64),
        (5, 0x134000, 0x32be70),
        (6, 0x460000, 0x1000),
    ];
    for (i, (flags, start, size)) in segments.into_iter().enumerate() {
        let off = 0x40 + 56 * i;
        put(off, &1u32.to_le_bytes());
        put(off + 4, &flags.to_le_bytes());
        for (k, value) in [start, start, start, size, size, 0x4000].into_iter().enumerate() {
            put(off + 8 + 8 * k, &value.to_le_bytes());
        }
    }
    for (_, off, code, _) in SITES {
        put(*off, &bytes(code));
    }
    Image(data)
}

#[test]
fn translator_patches_are_the_scripts() {
    let mut image = translator();
    assert_eq!(image.sha256(), HASHES[0]);
    for (stage, patch) in PATCHES.iter().enumerate() {
        for (_, off, code, message) in SITES.iter().filter(|s| s.0 == stage) {
            let last = off + bytes(code).len() - 1;
            let mut other = Image(image.0.clone());
            other.0[last] ^= 1;
            assert_eq!(patch(&mut other).unwrap_err().to_string(), *message);
        }
        patch(&mut image).unwrap();
        assert_eq!(image.sha256(), HASHES[stage + 1], "patch {}", stage + 1);
    }
}

#[test]
fn translator_segments_must_fit() {
    let segment = 0x40 + 56;
    let refused = |patch: usize, image: &Image, field: usize, value: u64| {
        let mut image = Image(image.0.clone());
        image.0[segment + field..][..8].copy_from_slice(&value.to_le_bytes());
        PATCHES[patch](&mut image).unwrap_err().to_string()
    };
    let mut image = translator();
    let size = "unexpected size of the LOAD segment at 0x134000";
    assert_eq!(refused(0, &image, 0x20, 1), size);
    assert_eq!(refused(0, &image, 0x28, 1), size);
    let gone = "LOAD segment at 0x134000 not found";
    assert_eq!(refused(0, &image, 0x10, 0x135000), gone);
    for patch in &PATCHES[..6] {
        patch(&mut image).unwrap();
    }
    let start = "the LOAD segment at 0x134000 cannot start at 0x133000";
    assert_eq!(refused(6, &image, 0x30, 0x1000), start);
    assert_eq!(refused(6, &image, 0x08, 0x1000), start);
}

#[test]
fn translator_patches_survive_any_file() {
    let mut image = translator();
    for (stage, patch) in PATCHES.iter().enumerate() {
        let sites = SITES.iter().filter(|s| s.0 == stage).map(|s| s.1 + 1);
        for size in [0, 0x20, 0x39, 0x41].into_iter().chain(sites) {
            assert!(patch(&mut Image(image.0[..size].to_vec())).is_err());
        }
        patch(&mut image).unwrap();
    }
    let image = translator();
    for offset in [u64::MAX, u64::MAX - 100, 0x460fff] {
        let mut image = Image(image.0.clone());
        image.0[0x20..0x28].copy_from_slice(&offset.to_le_bytes());
        assert!(PATCHES[0](&mut image).is_err());
    }
}

#[test]
fn translator_of_another_build_is_refused() {
    let folder = Folder::new("translator");
    let path = folder.write("libndk_translation.so", "another build");
    let error = patch_file(&path).unwrap_err();
    assert_eq!(error.code, 1);
    assert_eq!(
        error.to_string(),
        format!(
            "{}: SHA-256 db45811d226b12d0 is not the translator these patches were made for; \
             the new build needs the patches worked out again",
            path.display()
        )
    );
    assert_eq!(fs::read(&path).unwrap(), b"another build");
}

// --- DEX files -----------------------------------------------------------------------------------

/// A code unit sequence that refers to something, for [`DexFile`].
enum Code {
    Units(&'static [u16]),
    /// class, name, parameters, return
    Call(&'static str, &'static str, &'static [&'static str], &'static str),
    /// class, name, type
    Get(&'static str, &'static str, &'static str),
    New(&'static str),
}

#[derive(Default)]
struct DexFile {
    strings: Vec<Vec<u8>>,
    types: Vec<usize>,
    protos: Vec<(usize, Vec<usize>)>,
    fields: Vec<(usize, usize, usize)>,
    methods: Vec<(usize, usize, usize)>,
    classes: Vec<ClassItem>,
}

/// access, name of a field or a method, type or index of the member
struct ClassItem {
    name: usize,
    access: u32,
    parent: Option<usize>,
    interfaces: Vec<usize>,
    fields: Vec<(usize, u32)>,
    methods: Vec<(usize, u32, Option<Vec<u16>>)>,
}

/// The place of `item` in `table`, which gets it if it is new.
fn intern<T: PartialEq>(table: &mut Vec<T>, item: T) -> usize {
    let found = table.iter().position(|i| *i == item);
    found.unwrap_or_else(|| {
        table.push(item);
        table.len() - 1
    })
}

fn uleb(mut value: usize, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

impl DexFile {
    fn type_(&mut self, name: impl AsRef<[u8]>) -> usize {
        let name = intern(&mut self.strings, name.as_ref().to_vec());
        intern(&mut self.types, name)
    }

    fn field(&mut self, class: &str, name: &str, kind: &str) -> usize {
        let item = (
            self.type_(class),
            self.type_(kind),
            intern(&mut self.strings, name.into()),
        );
        intern(&mut self.fields, item)
    }

    fn method(&mut self, class: &str, name: &str, parameters: &[&str], returns: &str) -> usize {
        let proto = (self.type_(returns), parameters.iter().map(|p| self.type_(p)).collect());
        let item = (
            self.type_(class),
            intern(&mut self.protos, proto),
            intern(&mut self.strings, name.into()),
        );
        intern(&mut self.methods, item)
    }

    fn class(&mut self, name: impl AsRef<[u8]>, access: u32, parent: &str, interfaces: &[&str]) -> &mut Self {
        let item = ClassItem {
            name: self.type_(name),
            access,
            parent: (!parent.is_empty()).then(|| self.type_(parent)),
            interfaces: interfaces.iter().map(|i| self.type_(i)).collect(),
            fields: Vec::new(),
            methods: Vec::new(),
        };
        self.classes.push(item);
        self
    }

    fn last_class(&self) -> String {
        let name = &self.strings[self.types[self.classes.last().unwrap().name]];
        String::from_utf8_lossy(name).into_owned()
    }

    /// A field of the last class.
    fn has_field(&mut self, name: &str, kind: &str, access: u32) -> &mut Self {
        let field = self.field(&self.last_class(), name, kind);
        self.classes.last_mut().unwrap().fields.push((field, access));
        self
    }

    /// A method of the last class, `name` or `name:parameter`; its code, if any, is `code` and a return.
    fn has_method(&mut self, name: &str, access: u32, code: &[Code]) -> &mut Self {
        let (name, parameter) = name.split_once(':').unwrap_or((name, "I"));
        let method = self.method(&self.last_class(), name, &[parameter], "V");
        let mut units = Vec::new();
        for part in code {
            match part {
                Code::Units(more) => units.extend_from_slice(more),
                Code::Call(class, name, parameters, returns) => {
                    units.extend([0x6e, self.method(class, name, parameters, returns) as u16, 0]);
                }
                Code::Get(class, name, kind) => units.extend([0x60, self.field(class, name, kind) as u16]),
                Code::New(class) => units.extend([0x22, self.type_(class) as u16]),
            }
        }
        let code = (!code.is_empty()).then(|| {
            units.push(0x0e);
            units
        });
        self.classes.last_mut().unwrap().methods.push((method, access, code));
        self
    }

    /// The file, with the tables in any order: the reader does not need them sorted.
    fn bytes(&self) -> Vec<u8> {
        let sizes = [
            (self.strings.len(), 4),
            (self.types.len(), 4),
            (self.protos.len(), 12),
            (self.fields.len(), 8),
            (self.methods.len(), 8),
            (self.classes.len(), 32),
        ];
        let mut header = b"dex\n035\0".to_vec();
        header.resize(56, 0);
        let mut end = 112;
        for (count, size) in sizes {
            header.extend((count as u32).to_le_bytes());
            header.extend((end as u32).to_le_bytes());
            end += count * size;
        }
        header.resize(112, 0);
        let (mut tables, mut data) = (Vec::new(), Vec::new());
        let word = |tables: &mut Vec<u8>, value: usize| tables.extend((value as u32).to_le_bytes());
        for text in &self.strings {
            word(&mut tables, end + data.len());
            uleb(text.len(), &mut data);
            data.extend(text);
            data.push(0);
        }
        self.types.iter().for_each(|t| word(&mut tables, *t));
        let list = |types: &[usize], data: &mut Vec<u8>| {
            if types.is_empty() {
                return 0;
            }
            let at = end + data.len();
            data.extend((types.len() as u32).to_le_bytes());
            types.iter().for_each(|t| data.extend((*t as u16).to_le_bytes()));
            at
        };
        for (returns, parameters) in &self.protos {
            word(&mut tables, 0);
            word(&mut tables, *returns);
            let at = list(parameters, &mut data);
            word(&mut tables, at);
        }
        for (class, kind, name) in self.fields.iter().chain(&self.methods) {
            tables.extend((*class as u16).to_le_bytes());
            tables.extend((*kind as u16).to_le_bytes());
            word(&mut tables, *name);
        }
        for class in &self.classes {
            let codes: Vec<usize> = class
                .methods
                .iter()
                .map(|(_, _, code)| {
                    let Some(units) = code else { return 0 };
                    let at = end + data.len();
                    data.extend([0; 12]);
                    data.extend((units.len() as u32).to_le_bytes());
                    units.iter().for_each(|u| data.extend(u.to_le_bytes()));
                    at
                })
                .collect();
            let interfaces = list(&class.interfaces, &mut data);
            let at = end + data.len();
            for count in [class.fields.len(), 0, class.methods.len(), 0] {
                uleb(count, &mut data);
            }
            let mut last = 0;
            for (field, access) in &class.fields {
                uleb(field - last, &mut data);
                uleb(*access as usize, &mut data);
                last = *field;
            }
            last = 0;
            for ((method, access, _), code) in class.methods.iter().zip(codes) {
                uleb(method - last, &mut data);
                uleb(*access as usize, &mut data);
                uleb(code, &mut data);
                last = *method;
            }
            let parent = class.parent.unwrap_or(0xffff_ffff);
            for value in [class.name, class.access as usize, parent, interfaces, 0, 0, at, 0] {
                word(&mut tables, value);
            }
        }
        [header, tables, data].concat()
    }
}

fn jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut jar = Jar::default();
    for (name, data) in entries {
        jar.add(name, crc32fast::hash(data), data).unwrap();
    }
    jar.finish().unwrap()
}

const OBJECT: &str = "Ljava/lang/Object;";
const INTERFACE: u32 = 0x601;

/// An app: everything its code uses is in the old platform.
fn app() -> Vec<u8> {
    let mut dex = DexFile::default();
    dex.class("Lcom/microsoft/a/Main;", 1, "Landroid/Base;", &["Landroid/Listener;"])
        .has_method("<init>", 0x10001, &[Code::Call("Landroid/Base;", "<init>", &[], "V")])
        .has_method(
            "onEvent",
            1,
            &[
                Code::Call("Landroid/Base;", "kept", &["I"], "V"),
                Code::Call("Landroid/Base;", "gone", &["I"], "V"),
                Code::Call("Landroid/Base;", "hidden", &["I"], "V"),
                Code::Call("Lcom/microsoft/a/Main;", "gone", &["I"], "V"),
                Code::Call("[Landroid/Base;", "clone", &[], OBJECT),
                Code::Call("Landroid/Orphan;", "run", &["I"], "V"),
                Code::Call("Ljava/lang/invoke/MethodHandle;", "invokeExact", &["J"], "V"),
                Code::Get("Landroid/Base;", "hiddenField", "I"),
                Code::Get("Landroid/Base;", "goneField", "[J"),
                Code::New("Landroid/Old;"),
                Code::New("[[Landroid/Old;"),
                Code::New("[I"),
                // const 0x01040000; const/high16 0x01050000; const 0x7f040000
                Code::Units(&[0x14, 0, 0x0104, 0x15, 0x0105, 0x14, 0, 0x7f04]),
                // payloads: packed-switch with 1 target, sparse-switch with 1, int[2], byte[3]
                Code::Units(&[0x0100, 1, 0, 0, 0, 0, 0x0200, 1, 0, 0, 0, 0]),
                Code::Units(&[0x0300, 4, 2, 0, 1, 0x0106, 2, 0x0206, 0x0300, 1, 3, 0, 0x6e, 0x6e]),
            ],
        )
        .has_method("onOld", 1, &[Code::Units(&[0])]);
    for i in 0..8 {
        let name = format!("Lcom/microsoft/a/Use{i};");
        dex.class(&name, 1, OBJECT, &[])
            .has_method("use", 9, &[Code::New("Landroid/Old;")]);
    }
    dex.class(
        "Lcom/microsoft/a/Abstract;",
        0x401,
        "Landroid/Old;",
        &["Landroid/Listener;"],
    );
    dex.class("Lcom/microsoft/b/Glue-IA;", 1, OBJECT, &[]);
    dex.class("Lcom/microsoft/b/View;", 1, OBJECT, &["Lcom/android/systemui/Plugin;"]);
    dex.class("Lcom/microsoft/b/View$1;", 1, OBJECT, &[]);
    dex.class("Lcom/microsoft/c/User;", 1, OBJECT, &[])
        .has_method("use", 9, &[Code::New("[Ldagger/Lazy;")]);
    dex.class("Lcom/android/systemui/wsa/Own;", 1, OBJECT, &[]).has_method(
        "use",
        9,
        &[Code::New("Lcom/android/systemui/wsa/Other;")],
    );
    dex.class("Lcom/android/systemui/Plugin;", INTERFACE, OBJECT, &[]);
    dex.bytes()
}

/// The platform before and after.
fn platform(new: bool) -> Vec<u8> {
    let private = if new { 2 } else { 1 };
    let mut dex = DexFile::default();
    dex.class(OBJECT, 1, "", &[]).has_method("<init>", 0x10001, &[]);
    dex.class("Landroid/Base;", 1, OBJECT, &[])
        .has_field("hiddenField", "I", private);
    if !new {
        dex.has_field("goneField", "[J", 1);
    }
    dex.has_method("kept", 1, &[]).has_method("hidden", private, &[]);
    if new {
        dex.has_method("onOld:J", 1, &[]);
    } else {
        dex.has_method("gone", 1, &[]).has_method("onOld", 1, &[]);
        dex.class("Landroid/Old;", 1, OBJECT, &[]);
        dex.class("Landroid/Root;", 1, OBJECT, &[]).has_method("run", 1, &[]);
    }
    dex.class("Landroid/Orphan;", 1, "Landroid/Root;", &[]);
    dex.class("Landroid/Listener;", INTERFACE, OBJECT, &[])
        .has_method("onEvent", 0x401, &[]);
    if new {
        dex.has_method("onNew", 0x401, &[]).has_method("onDefault", 1, &[]);
    }
    dex.class("Ljava/lang/invoke/MethodHandle;", 0x401, OBJECT, &[])
        .has_method("invokeExact", 0x111, &[]);
    dex.bytes()
}

/// Framework code that Microsoft changed.
fn patched_framework() -> Vec<u8> {
    let mut dex = DexFile::default();
    dex.class("Landroid/Patched;", 1, OBJECT, &[]).has_method(
        "start",
        1,
        &[
            Code::New("[Lcom/microsoft/Hook;"),
            Code::Call("Lcom/microsoft/Hook;", "call", &["I", "J"], "Z"),
            Code::Get("Lcom/microsoft/Hook;", "enabled", "Z"),
        ],
    );
    dex.class("Lcom/microsoft/Hook;", 1, OBJECT, &[]);
    dex.bytes()
}

fn classpath(jars: &[(&str, u8)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (path, classpath) in jars {
        let mut jar = vec![0x0a, path.len() as u8];
        jar.extend(path.as_bytes());
        jar.extend([0x10, *classpath, 0x1a, 2, b'3', b'3']); // and a min_sdk_version
        out.extend([0x0a, jar.len() as u8]);
        out.extend(jar);
    }
    out
}

fn trees(folder: &Folder) {
    for version in ["a13", "a15"] {
        let write = |name: &str, bytes: &[u8]| folder.write(&format!("tree/{version}/{name}"), bytes);
        let new = version != "a13";
        let dex = platform(new);
        write("system/system/framework/framework.jar", &jar(&[("classes.dex", &dex)]));
        write(
            "system/system/framework/services.jar",
            &jar(&[("classes2.dex", &patched_framework())]),
        );
        write(
            "system/system/framework/library.jar",
            b"not a ZIP archive, only a stub in this image",
        );
        write("apex/com.android.art@35/javalib/core.jar", &jar(&[("resource", b"")]));
        write(
            "system/system/etc/classpaths/bootclasspath.pb",
            &classpath(&[
                ("/apex/com.android.art/javalib/core.jar", 1),
                ("/system/framework/framework.jar", 1),
                ("/system/framework/framework.jar", 1),
                ("/system/framework/nowhere.jar", 1),
                ("/apex/com.android.none/javalib/none.jar", 1),
            ]),
        );
        write(
            "apex/com.android.art@35/etc/classpaths/systemserverclasspath.pb",
            &classpath(&[("/system/framework/services.jar", 2)]),
        );
    }
    let app = jar(&[("classes.dex", &app()), ("AndroidManifest.xml", b"x")]);
    folder.write("tree/a13/system_ext/priv-app/Settings/Settings.apk", &app);
    folder.write(
        "tree/a13/system/system/framework/windows-system_server.jar",
        jar(&[("classes.dex", &patched_framework())]),
    );
    folder.write(&format!("tree/a13/{}", compat::NOTIFICATIONS_JAR), jar(&[]));
    folder.write(
        "out/fw_res_a13.txt",
        "\u{feff}Package name=android id=01\r\n    resource 0x01040000 string/one PUBLIC\r\n      () \"resource\"\r\n    \
         resource 0x01050000 dimen/two\n  resource 0x01060001 color/three\nresource 0x01060001 no/three\n",
    );
    folder.write(
        "out/fw_res_a15.txt",
        "    resource 0x01040000 string/one\n    resource 0x01050009 dimen/two\n",
    );
}

/// What the script says about [`trees`], but for its last line.
const SUMMARY: &str = "\
Settings                 classes=    16  became-private=2  missing-class=1  missing-field=1  missing-method=2  orphan-override=1  res-missing=1  res-moved=1  unimplemented=1  unresolvable=1
SystemApp                NOT FOUND (system_ext/priv-app/SystemApp/SystemApp.apk)
SystemUIApp              NOT FOUND (system_ext/priv-app/SystemUIApp/SystemUIApp.apk)
UserApp                  NOT FOUND (system_ext/priv-app/UserApp/UserApp.apk)
HomeApp                  NOT FOUND (product/app/HomeApp/HomeApp.apk)
pdk.notifications        classes=     0  
windows-system_server    classes=     0  
";

/// The report after the summary; `RULE` is a line of a hundred `=`.
const REPORT: &str = "
RULE
Settings  (system_ext/priv-app/Settings/Settings.apk, app)
RULE

--- unimplemented (1)
  com.microsoft.a.Main -> onNew(I)V
      used in: com.microsoft.a.Main

--- missing-class (1)
  android.Old
      used in: com.microsoft.a.Abstract (extends/implements), com.microsoft.a.Main.onEvent, com.microsoft.a.Use0.use, com.microsoft.a.Use1.use, com.microsoft.a.Use2.use, com.microsoft.a.Use3.use (+4)

--- missing-method (2)
  android.Base -> gone(I)V
      used in: com.microsoft.a.Main.onEvent
  com.microsoft.a.Main -> gone(I)V
      used in: com.microsoft.a.Main.onEvent

--- missing-field (1)
  android.Base -> goneField:[J
      used in: com.microsoft.a.Main.onEvent

--- became-private (2)
  android.Base -> hidden(I)V
      used in: com.microsoft.a.Main.onEvent
  android.Base -> hiddenField:I
      used in: com.microsoft.a.Main.onEvent

--- orphan-override (1)
  com.microsoft.a.Main -> onOld(I)V
      used in: com.microsoft.a.Main
      A14 has: Landroid/Base;->onOld(J)V

--- res-missing (1)
  0x01060001 -> color/three
      used in: com.microsoft.a.Main.onEvent

--- res-moved (1)
  0x01050000 -> dimen/two -> 0x01050009
      used in: com.microsoft.a.Main.onEvent

RULE
pdk.notifications  (system_ext/framework/com.microsoft.windows.pdk.notifications.jar, app)
RULE

RULE
windows-system_server  (system/system/framework/windows-system_server.jar, server)
RULE
";

const HOOKS: &str = "\
services.jar: Microsoft class embedded in framework
    -> com.microsoft.Hook
services.jar: android.Patched.start
    -> com.microsoft.Hook
    -> com.microsoft.Hook.call(IJ)Z
    -> com.microsoft.Hook.enabled:Z
";

/// SHA-256 of the report in JSON.
const JSON: &str = "4fdf4c55dc19da45336444f26b0ff8e3e967aafac994e3c3c59a21cea2b60ec9";

#[test]
fn compatibility_reports_are_the_scripts() {
    let folder = Folder::new("compat");
    trees(&folder);
    let summary = compat::run(&folder.0.join("tree"), &folder.0.join("out"), "a15").unwrap();
    assert_eq!(
        summary,
        format!("{SUMMARY}framework hooks into com.microsoft.*: 2 sites")
    );
    assert_eq!(
        folder.read("out/compat_report_a15.txt"),
        format!("SUMMARY\n{SUMMARY}{}", REPORT.replace("RULE", &"=".repeat(100)))
    );
    assert_eq!(folder.read("out/framework_hooks_a13.txt"), HOOKS);
    let json = folder.read("out/compat_report_a15.json");
    assert_eq!(Image(json.clone().into_bytes()).sha256(), JSON, "{json}");
}

#[test]
fn compatibility_needs_the_notifications_jar() {
    let folder = Folder::new("nojar");
    trees(&folder);
    fs::remove_file(folder.0.join("tree/a13").join(compat::NOTIFICATIONS_JAR)).unwrap();
    let error = compat::run(&folder.0.join("tree"), &folder.0.join("out"), "a15").unwrap_err();
    assert!(error.to_string().contains("pdk.notifications.jar: "), "{error}");
}

#[test]
fn split_is_the_scripts() {
    let folder = Folder::new("split");
    let apk = folder.write("app.apk", jar(&[("classes.dex", &app())]));
    let names = [
        "com/microsoft/b/Glue_IA.class",
        "com/google/protobuf/A.class",
        "com/microsoft/b/View.class",
        "com/microsoft/a/Main.class",
        "com/google/protobuf/notes.txt",
        "com/android/systemui/wsa/Own.class",
        "com/android/systemui/Plugin.class",
    ];
    let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (*n, n.as_bytes())).collect();
    let dex2jar = folder.write("app-dex2jar.jar", jar(&entries));
    let prefix = folder.0.join("out").display().to_string();
    let line = split::run(&apk, &dex2jar, &prefix, &["com/google/protobuf/".to_owned()]).unwrap();
    assert_eq!(
        line,
        format!(
            "app.apk: microsoft=15 binary=12 (jar entries 3, missing 9) support=1 port=3 \
             -> {prefix}-binary.jar, {prefix}-port.txt"
        )
    );
    assert_eq!(
        folder.read("out-port.txt"),
        "com.microsoft.b.View\ncom.microsoft.b.View$1\ncom.microsoft.c.User\n"
    );
    let bytes = fs::read(folder.0.join("out-binary.jar")).unwrap();
    let mut zip = wsa_apk::ZipArchive::from_bytes(&bytes).unwrap();
    let copied: Vec<_> = zip.entries().to_vec();
    let copied_names: Vec<&str> = copied.iter().map(|e| &*e.name).collect();
    assert_eq!(copied_names, [names[0], names[1], names[3], names[5]]);
    for entry in &copied {
        assert_eq!(zip.read(entry, 1 << 20).unwrap(), entry.name.as_bytes());
    }
}

fn read_all(dex: &[u8]) -> crate::error::Result<usize> {
    let dex = Dex::new(dex, "test".to_owned(), true)?;
    let classes = dex.classes().collect::<crate::error::Result<Vec<_>>>()?;
    Ok(classes.len())
}

#[test]
fn damaged_dex_files_are_errors() {
    let dex = app();
    assert_eq!(read_all(&dex).unwrap(), 16);
    for size in 0..dex.len() {
        assert!(read_all(&dex[..size]).is_err(), "{size} bytes");
    }
    // No byte, whatever it is, makes the reader panic or run forever.
    for at in 0..dex.len() {
        for value in [0, 1, 0x7f, 0x80, 0xff] {
            let mut other = dex.clone();
            other[at] = value;
            let _ = read_all(&other);
        }
    }
    let mut container = b"dex\n041\0".to_vec();
    container.extend(&dex[8..]);
    container[0x20] = 100;
    container.resize(0x400, 0);
    container[0x70] = 200;
    let error = read_all(&container).unwrap_err().to_string();
    assert_eq!(error, "test: a container of several dex files is not supported");
}

#[test]
fn dex_names_are_modified_utf8() {
    let name = |bytes: &[u8]| {
        let mut dex = DexFile::default();
        dex.class(bytes, 1, "", &[]);
        let folder = Folder::new("names");
        let classes = load_classes(&[folder.write("classes.dex", dex.bytes())], true).unwrap();
        classes.keys().next().unwrap().to_string()
    };
    assert_eq!(name("Lñ/Ω;".as_bytes()), "Lñ/Ω;");
    // U+1F600 is two surrogates; NUL is two bytes; a lone surrogate is nothing.
    assert_eq!(name(b"L\xed\xa0\xbd\xed\xb8\x80;"), "L\u{1f600};");
    assert_eq!(name(b"La\xc0\x80b;"), "La\0b;");
    assert_eq!(name(b"L\xed\xa0\xbd;"), "L\\xed\\xa0\\xbd;");
    assert_eq!(name(b"L\xff\xc3"), "L\\xff\\xc3");
}

#[test]
fn first_definition_of_a_class_wins() {
    let folder = Folder::new("first");
    let dex = |access| {
        let mut dex = DexFile::default();
        dex.class("La;", access, "", &[]);
        dex.bytes()
    };
    let names = ["classes10.dex", "classes2.dex", "classes.dex", "other.dex"];
    let files: Vec<Vec<u8>> = (1..=4).map(dex).collect();
    let entries: Vec<(&str, &[u8])> = names.into_iter().zip(files.iter().map(|f| &f[..])).collect();
    let all = folder.write("all.jar", jar(&entries));
    let two = folder.write("two.jar", jar(&entries[..2]));
    let access = |paths: &[&Path]| load_classes(paths, true).unwrap()["La;"].access;
    assert_eq!(access(&[&all, &two]), 3);
    assert_eq!(access(&[&two, &all]), 2);
}

#[test]
fn instruction_widths() {
    // Of each opcode: code units, and t(ype), f(ield), m(ethod) or nothing.
    let expected = [
        "1.1.2.3.1.2.3.1.2.3.1.1.1.1.1.1.1.1.1.2.3.2.2.3.5.2.2.3.2t1.1.2t",
        "2t1.2t2t3t3t3.1.1.2.3.3.3.2.2.2.2.2.2.2.2.2.2.2.2.2.2.2.2.2.1.1.",
        "1.1.1.1.2.2.2.2.2.2.2.2.2.2.2.2.2.2.2f2f2f2f2f2f2f2f2f2f2f2f2f2f",
        "2f2f2f2f2f2f2f2f2f2f2f2f2f2f3m3m3m3m3m1.3m3m3m3m3m1.1.1.1.1.1.1.",
        "1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.2.2.2.2.2.2.2.2.2.2.2.2.2.2.2.2.",
        "2.2.2.2.2.2.2.2.2.2.2.2.2.2.2.2.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.",
        "1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.2.2.2.2.2.2.2.2.2.2.2.2.2.2.2.2.",
        "2.2.2.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.1.4m4m3.3.2.2.",
    ];
    assert_eq!(opcodes(), expected.concat());
}

#[test]
fn damaged_classpaths_are_refused() {
    let data = classpath(&[("/system/framework/a.jar", 1), ("/b", 200 & 0x7f)]);
    let jars = parse_classpaths(&data).unwrap();
    assert_eq!(jars, [("/system/framework/a.jar".to_owned(), 1), ("/b".to_owned(), 72)]);
    let first = data[1] as usize + 2;
    for size in (1..data.len()).filter(|size| *size != first) {
        assert_eq!(parse_classpaths(&data[..size]), None, "{size} bytes");
    }
    assert_eq!(parse_classpaths(&[0xff; 20]), None);
}

#[test]
fn resource_dumps() {
    let text = "  resource 0x01010000 attr/a\n\tresource 0x0101000G attr/b\n  resource 0x01010002  attr/c\n\
                resource 0x01010003 attr/d\n    resource 0x01010000 attr/e (PUBLIC)\n  resource 0x0101é";
    assert_eq!(parse_resources(text), [(0x01010000, "attr/e".to_owned())]);
}

#[test]
fn json_is_pythons() {
    let mut out = String::new();
    Json::List(vec![
        Json::Text("a\"\\\n\r\t\u{8}\u{c}\u{1}\u{7f}é\u{1f600}".to_owned()),
        Json::List(Vec::new()),
        Json::Object(Vec::new()),
        Json::Object(vec![("k", Json::Null), ("l", Json::List(vec![Json::Null]))]),
    ])
    .write(0, &mut out);
    let expected = "[\n \"a\\\"\\\\\\n\\r\\t\\b\\f\\u0001\\u007f\\u00e9\\ud83d\\ude00\",\n [],\n {},\n {\n  \"k\": null,\n  \
                    \"l\": [\n   null\n  ]\n }\n]";
    assert_eq!(out, expected);
}
