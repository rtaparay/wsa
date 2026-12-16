// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Fixtures built in code: a minimal ZIP writer (stored, deflated, ZIP64, with knobs to damage
//! what it writes), a minimal binary-XML (AXML) encoder for manifests, and a minimal
//! `resources.arsc` encoder for string resources.
#![allow(dead_code)]

// ---------------------------------------------------------------- ZIP

/// One entry to write. The `*_override` fields write a lie into the central directory.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
    pub deflate: bool,
    pub flags: u16,
    pub method_override: Option<u16>,
    pub size_override: Option<u64>,
    pub compressed_override: Option<u64>,
    pub crc_override: Option<u32>,
    pub offset_override: Option<u64>,
    pub local_name: Option<Vec<u8>>,
    /// Raw bytes to write as the compressed data instead of compressing `data`.
    pub raw_data: Option<Vec<u8>>,
}

pub fn stored(name: impl AsRef<[u8]>, data: impl Into<Vec<u8>>) -> Entry {
    Entry {
        name: name.as_ref().to_vec(),
        data: data.into(),
        deflate: false,
        flags: 0,
        method_override: None,
        size_override: None,
        compressed_override: None,
        crc_override: None,
        offset_override: None,
        local_name: None,
        raw_data: None,
    }
}

pub fn deflated(name: impl AsRef<[u8]>, data: impl Into<Vec<u8>>) -> Entry {
    Entry {
        deflate: true,
        ..stored(name, data)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ZipOptions {
    pub comment: Vec<u8>,
    /// Write ZIP64 records (and 0xFFFFFFFF in the 32-bit fields).
    pub zip64: bool,
    /// Override the entry count in the end record.
    pub count_override: Option<u16>,
    /// Bytes between the entries and the central directory (an APK signing block, say).
    pub gap: usize,
}

fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

pub fn zip(entries: &[Entry]) -> Vec<u8> {
    zip_with(entries, &ZipOptions::default())
}

pub fn zip_with(entries: &[Entry], options: &ZipOptions) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for e in entries {
        let packed = match (&e.raw_data, e.deflate) {
            (Some(raw), _) => raw.clone(),
            (None, true) => miniz_oxide::deflate::compress_to_vec(&e.data, 6),
            (None, false) => e.data.clone(),
        };
        let method = e.method_override.unwrap_or(if e.deflate { 8 } else { 0 });
        let crc = e.crc_override.unwrap_or_else(|| crc32fast::hash(&e.data));
        let size = e.size_override.unwrap_or(e.data.len() as u64);
        let compressed = e.compressed_override.unwrap_or(packed.len() as u64);
        let offset = out.len() as u64;
        let local_name = e.local_name.clone().unwrap_or_else(|| e.name.clone());
        // Local header (sizes in the clear unless ZIP64).
        put32(&mut out, 0x0403_4b50);
        put16(&mut out, 20);
        put16(&mut out, e.flags);
        put16(&mut out, method);
        put32(&mut out, 0);
        put32(&mut out, crc);
        put32(&mut out, if options.zip64 { 0xFFFF_FFFF } else { compressed as u32 });
        put32(&mut out, if options.zip64 { 0xFFFF_FFFF } else { size as u32 });
        put16(&mut out, local_name.len() as u16);
        put16(&mut out, 0);
        out.extend_from_slice(&local_name);
        out.extend_from_slice(&packed);
        // Central directory header.
        let offset = e.offset_override.unwrap_or(offset);
        let mut extra = Vec::new();
        if options.zip64 {
            put16(&mut extra, 0x0001);
            put16(&mut extra, 24);
            put64(&mut extra, size);
            put64(&mut extra, compressed);
            put64(&mut extra, offset);
        }
        put32(&mut central, 0x0201_4b50);
        put16(&mut central, 20);
        put16(&mut central, 20);
        put16(&mut central, e.flags);
        put16(&mut central, method);
        put32(&mut central, 0);
        put32(&mut central, crc);
        put32(
            &mut central,
            if options.zip64 { 0xFFFF_FFFF } else { compressed as u32 },
        );
        put32(&mut central, if options.zip64 { 0xFFFF_FFFF } else { size as u32 });
        put16(&mut central, e.name.len() as u16);
        put16(&mut central, extra.len() as u16);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put32(&mut central, 0);
        put32(&mut central, if options.zip64 { 0xFFFF_FFFF } else { offset as u32 });
        central.extend_from_slice(&e.name);
        central.extend_from_slice(&extra);
    }
    out.resize(out.len() + options.gap, 0xAA);
    let directory = out.len() as u64;
    out.extend_from_slice(&central);
    let count = entries.len() as u64;
    if options.zip64 {
        let end64 = out.len() as u64;
        put32(&mut out, 0x0606_4b50);
        put64(&mut out, 44);
        put16(&mut out, 45);
        put16(&mut out, 45);
        put32(&mut out, 0);
        put32(&mut out, 0);
        put64(&mut out, count);
        put64(&mut out, count);
        put64(&mut out, central.len() as u64);
        put64(&mut out, directory);
        put32(&mut out, 0x0706_4b50);
        put32(&mut out, 0);
        put64(&mut out, end64);
        put32(&mut out, 1);
    }
    put32(&mut out, 0x0605_4b50);
    put16(&mut out, 0);
    put16(&mut out, 0);
    let count16 = options
        .count_override
        .unwrap_or(if options.zip64 { 0xFFFF } else { count as u16 });
    put16(&mut out, count16);
    put16(&mut out, count16);
    put32(
        &mut out,
        if options.zip64 {
            0xFFFF_FFFF
        } else {
            central.len() as u32
        },
    );
    put32(&mut out, if options.zip64 { 0xFFFF_FFFF } else { directory as u32 });
    put16(&mut out, options.comment.len() as u16);
    out.extend_from_slice(&options.comment);
    out
}

// ---------------------------------------------------------------- AXML

pub const ATTR_LABEL: u32 = 0x0101_0001;
pub const ATTR_VERSION_CODE: u32 = 0x0101_021b;
pub const ATTR_VERSION_NAME: u32 = 0x0101_021c;
pub const ATTR_VERSION_CODE_MAJOR: u32 = 0x0101_0576;
pub const ATTR_MIN_SDK: u32 = 0x0101_020c;
pub const ATTR_TARGET_SDK: u32 = 0x0101_0270;

#[derive(Debug, Clone)]
pub enum Val {
    Str(String),
    Int(u32),
    Ref(u32),
    /// A string index written as it is (may be out of range).
    RawIndex(u32),
}

#[derive(Debug, Clone)]
pub struct Attr {
    pub name: String,
    pub res_id: u32,
    pub value: Val,
}

pub fn attr(name: &str, res_id: u32, value: Val) -> Attr {
    Attr {
        name: name.to_owned(),
        res_id,
        value,
    }
}

#[derive(Debug, Clone)]
pub enum Node {
    Start(String, Vec<Attr>),
    End(String),
}

/// The pieces of an AXML file, kept apart so tests can damage one.
#[derive(Debug, Clone)]
pub struct Axml {
    pub utf8: bool,
    pub nodes: Vec<Node>,
}

/// String pool chunk.
pub fn string_pool(strings: &[String], utf8: bool) -> Vec<u8> {
    let mut data = Vec::new();
    let mut offsets = Vec::new();
    for s in strings {
        offsets.push(data.len() as u32);
        if utf8 {
            let chars = s.chars().count();
            assert!(chars < 0x80 && s.len() < 0x80);
            data.push(chars as u8);
            data.push(s.len() as u8);
            data.extend_from_slice(s.as_bytes());
            data.push(0);
        } else {
            let units: Vec<u16> = s.encode_utf16().collect();
            assert!(units.len() < 0x8000);
            put16(&mut data, units.len() as u16);
            for u in units {
                put16(&mut data, u);
            }
            put16(&mut data, 0);
        }
    }
    while data.len() % 4 != 0 {
        data.push(0);
    }
    let header = 28u32;
    let strings_start = header + 4 * strings.len() as u32;
    let mut out = Vec::new();
    put16(&mut out, 0x0001);
    put16(&mut out, header as u16);
    put32(&mut out, strings_start + data.len() as u32);
    put32(&mut out, strings.len() as u32);
    put32(&mut out, 0);
    put32(&mut out, if utf8 { 0x100 } else { 0 });
    put32(&mut out, strings_start);
    put32(&mut out, 0);
    for o in offsets {
        put32(&mut out, o);
    }
    out.extend_from_slice(&data);
    out
}

impl Axml {
    pub fn encode(&self) -> Vec<u8> {
        // Attribute names with a resource id come first, aligned with the resource map.
        let mut strings: Vec<String> = Vec::new();
        let mut ids: Vec<u32> = Vec::new();
        for node in &self.nodes {
            if let Node::Start(_, attrs) = node {
                for a in attrs {
                    if a.res_id != 0 && !strings.contains(&a.name) {
                        strings.push(a.name.clone());
                        ids.push(a.res_id);
                    }
                }
            }
        }
        let index = |s: &str, strings: &mut Vec<String>| -> u32 {
            if let Some(i) = strings.iter().position(|x| x == s) {
                return i as u32;
            }
            strings.push(s.to_owned());
            (strings.len() - 1) as u32
        };
        let mut body = Vec::new();
        for node in &self.nodes {
            match node {
                Node::Start(name, attrs) => {
                    let name_index = index(name, &mut strings);
                    let mut chunk = Vec::new();
                    put16(&mut chunk, 0x0102);
                    put16(&mut chunk, 16);
                    put32(&mut chunk, (16 + 20 + 20 * attrs.len()) as u32);
                    put32(&mut chunk, 1);
                    put32(&mut chunk, 0xFFFF_FFFF);
                    put32(&mut chunk, 0xFFFF_FFFF);
                    put32(&mut chunk, name_index);
                    put16(&mut chunk, 20);
                    put16(&mut chunk, 20);
                    put16(&mut chunk, attrs.len() as u16);
                    put16(&mut chunk, 0);
                    put16(&mut chunk, 0);
                    put16(&mut chunk, 0);
                    for a in attrs {
                        let attr_name = if a.res_id != 0 {
                            strings.iter().position(|x| *x == a.name).unwrap() as u32
                        } else {
                            index(&a.name, &mut strings)
                        };
                        let (raw, ty, data) = match &a.value {
                            Val::Str(s) => {
                                let i = index(s, &mut strings);
                                (i, 0x03u8, i)
                            }
                            Val::Int(v) => (0xFFFF_FFFF, 0x10, *v),
                            Val::Ref(v) => (0xFFFF_FFFF, 0x01, *v),
                            Val::RawIndex(i) => (*i, 0x03, *i),
                        };
                        put32(&mut chunk, 0xFFFF_FFFF);
                        put32(&mut chunk, attr_name);
                        put32(&mut chunk, raw);
                        put16(&mut chunk, 8);
                        chunk.push(0);
                        chunk.push(ty);
                        put32(&mut chunk, data);
                    }
                    body.extend_from_slice(&chunk);
                }
                Node::End(name) => {
                    let name_index = index(name, &mut strings);
                    put16(&mut body, 0x0103);
                    put16(&mut body, 16);
                    put32(&mut body, 24);
                    put32(&mut body, 1);
                    put32(&mut body, 0xFFFF_FFFF);
                    put32(&mut body, 0xFFFF_FFFF);
                    put32(&mut body, name_index);
                }
            }
        }
        let pool = string_pool(&strings, self.utf8);
        let mut map = Vec::new();
        put16(&mut map, 0x0180);
        put16(&mut map, 8);
        put32(&mut map, (8 + 4 * ids.len()) as u32);
        for id in &ids {
            put32(&mut map, *id);
        }
        let mut out = Vec::new();
        put16(&mut out, 0x0003);
        put16(&mut out, 8);
        put32(&mut out, (8 + pool.len() + map.len() + body.len()) as u32);
        out.extend_from_slice(&pool);
        out.extend_from_slice(&map);
        out.extend_from_slice(&body);
        out
    }
}

/// How the test manifest names the app.
#[derive(Debug, Clone)]
pub enum Label {
    None,
    Text(String),
    Resource(u32),
}

#[derive(Debug, Clone)]
pub struct Manifest {
    pub package: String,
    pub split: Option<String>,
    pub version_code: u32,
    pub version_name: String,
    pub label: Label,
    pub min_sdk: Option<u32>,
    pub utf8: bool,
}

pub fn manifest(package: &str) -> Manifest {
    Manifest {
        package: package.to_owned(),
        split: None,
        version_code: 42,
        version_name: "1.2.3".to_owned(),
        label: Label::Text("My App".to_owned()),
        min_sdk: Some(24),
        utf8: false,
    }
}

impl Manifest {
    pub fn split(mut self, split: &str) -> Self {
        self.split = Some(split.to_owned());
        self.label = Label::None;
        self
    }

    pub fn label(mut self, label: Label) -> Self {
        self.label = label;
        self
    }

    pub fn axml(&self) -> Axml {
        let mut attrs = vec![
            attr("versionCode", ATTR_VERSION_CODE, Val::Int(self.version_code)),
            attr("versionName", ATTR_VERSION_NAME, Val::Str(self.version_name.clone())),
            attr("package", 0, Val::Str(self.package.clone())),
        ];
        if let Some(split) = &self.split {
            attrs.push(attr("split", 0, Val::Str(split.clone())));
        }
        let mut nodes = vec![Node::Start("manifest".into(), attrs)];
        if let Some(min) = self.min_sdk {
            nodes.push(Node::Start(
                "uses-sdk".into(),
                vec![
                    attr("minSdkVersion", ATTR_MIN_SDK, Val::Int(min)),
                    attr("targetSdkVersion", ATTR_TARGET_SDK, Val::Int(35)),
                ],
            ));
            nodes.push(Node::End("uses-sdk".into()));
        }
        let app_attrs = match &self.label {
            Label::None => vec![],
            Label::Text(t) => vec![attr("label", ATTR_LABEL, Val::Str(t.clone()))],
            Label::Resource(id) => vec![attr("label", ATTR_LABEL, Val::Ref(*id))],
        };
        nodes.push(Node::Start("application".into(), app_attrs));
        nodes.push(Node::End("application".into()));
        nodes.push(Node::End("manifest".into()));
        Axml { utf8: self.utf8, nodes }
    }

    pub fn encode(&self) -> Vec<u8> {
        self.axml().encode()
    }

    /// An APK holding this manifest and `extra` entries.
    pub fn apk(&self, extra: Vec<Entry>) -> Vec<u8> {
        let mut entries = vec![deflated("AndroidManifest.xml", self.encode())];
        entries.extend(extra);
        entries.push(stored("classes.dex", b"dex\n035\0".to_vec()));
        zip(&entries)
    }
}

// ---------------------------------------------------------------- resources.arsc

/// A value of a configuration in the test table.
#[derive(Debug, Clone)]
pub enum ResVal {
    Str(String),
    Ref(u32),
}

/// A table with package 0x7f and type 1, entry 0 in each `(language, value)` configuration;
/// further entries come from `more` (entry index -> value, default configuration).
pub fn arsc(configs: &[([u8; 2], ResVal)], more: &[(u16, ResVal)]) -> Vec<u8> {
    let mut strings: Vec<String> = Vec::new();
    let mut idx = |s: &String| -> u32 {
        strings.push(s.clone());
        (strings.len() - 1) as u32
    };
    let mut type_chunks = Vec::new();
    let mut one = |lang: [u8; 2], entries: Vec<(u16, ResVal)>, idx: &mut dyn FnMut(&String) -> u32| {
        let count = entries.iter().map(|e| e.0 as u32 + 1).max().unwrap_or(0);
        let header = 20 + 64;
        let entries_start = header + 4 * count;
        let mut offsets = vec![0xFFFF_FFFFu32; count as usize];
        let mut data = Vec::new();
        for (i, v) in &entries {
            offsets[*i as usize] = data.len() as u32;
            put16(&mut data, 8);
            put16(&mut data, 0);
            put32(&mut data, 0);
            put16(&mut data, 8);
            data.push(0);
            let (ty, d) = match v {
                ResVal::Str(s) => (0x03u8, idx(s)),
                ResVal::Ref(r) => (0x01, *r),
            };
            data.push(ty);
            put32(&mut data, d);
        }
        let mut chunk = Vec::new();
        put16(&mut chunk, 0x0201);
        put16(&mut chunk, header as u16);
        put32(&mut chunk, entries_start + data.len() as u32);
        chunk.push(1); // type id
        chunk.push(0); // flags
        put16(&mut chunk, 0);
        put32(&mut chunk, count);
        put32(&mut chunk, entries_start);
        let mut config = vec![0u8; 64];
        config[0..4].copy_from_slice(&64u32.to_le_bytes());
        config[8] = lang[0];
        config[9] = lang[1];
        chunk.extend_from_slice(&config);
        for o in offsets {
            put32(&mut chunk, o);
        }
        chunk.extend_from_slice(&data);
        type_chunks.extend_from_slice(&chunk);
    };
    for (lang, v) in configs {
        one(*lang, vec![(0, v.clone())], &mut idx);
    }
    if !more.is_empty() {
        one([0, 0], more.to_vec(), &mut idx);
    }
    let pool = string_pool(&strings, false);
    let mut package = Vec::new();
    put16(&mut package, 0x0200);
    put16(&mut package, 288);
    put32(&mut package, (288 + type_chunks.len()) as u32);
    put32(&mut package, 0x7f);
    package.resize(package.len() + 256, 0);
    for _ in 0..5 {
        put32(&mut package, 0);
    }
    package.extend_from_slice(&type_chunks);
    let mut out = Vec::new();
    put16(&mut out, 0x0002);
    put16(&mut out, 12);
    put32(&mut out, (12 + pool.len() + package.len()) as u32);
    put32(&mut out, 1);
    out.extend_from_slice(&pool);
    out.extend_from_slice(&package);
    out
}

/// A tiny deterministic generator for mutation tests.
pub struct Lcg(pub u64);

impl Lcg {
    pub fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}
