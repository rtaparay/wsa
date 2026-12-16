// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Patches Google's ARM64 translator (`vendor/ndk_translation/system/lib64/libndk_translation.so`,
//! berberis from the Android 16 emulator image x86_64-36_r07, see step 4 of `fetch_gms.sh`) in place;
//! port of `scripts/android/patch-ndk-translation.py`. Eight patches, applied in this order:
//!
//! 1. Translated code that opens the host linker gets its own ARM64 linker (#67).
//!
//!    In a translated process AT_BASE points at the ARM64 linker (/system/bin/arm64/linker64), and
//!    that linker calls itself "/system/bin/linker64" in dl_iterate_phdr, as on a phone. Hooking
//!    libraries take the ELF header from memory and the section headers and .symtab from the file
//!    /system/bin/linker64, which is the x86_64 linker here: the offsets do not match, ByteHook's
//!    init fails with 3 (BYTEHOOK_STATUS_CODE_INITERR_SYM) and Blue Archive exits with
//!    System.exit(1). The translator already gives translated code its own /proc/cpuinfo in the
//!    same place.
//!
//!    berberis::OpenatForGuest picks the path it passes to openat() with "test rax, rax / cmovne
//!    r12, rax" (rax: a path the translator substitutes, or 0; r12: the guest's path). Those 7 bytes
//!    become a jump to code appended after .plt, in the zero padding before the next segment, and
//!    the executable LOAD segment grows over it:
//!
//!    ```text
//!        test rax, rax ; jne translated
//!        sub rsp, 0x130 ; stat(r12, rsp) ; stat("/system/bin/linker64", rsp + 0x90)
//!        both succeeded and st_dev, st_ino equal: r12 = "/system/bin/arm64/linker64"
//!        add rsp, 0x130 ; jmp back
//!      translated: mov r12, rax ; jmp back
//!    ```
//!
//!    Any name of the host linker's file matches (the /apex path, the symlink). stat() keeps invalid
//!    guest pointers harmless (EFAULT), as the translator's own /proc/cpuinfo check does; only
//!    callee-saved registers are live at that point.
//!
//! 2. Zero-argument JNI calls and CheckMachineIR failures (#29, pull request #61 by zoutao212).
//!
//!    a. DoTrampoline_JNIEnv_*MethodV builds GuestVAListParams(GuestAddr) (0x351740) before
//!    ConvertVAList knows the method's arguments. For a zero-argument method ("()Z") the guest
//!    passes a va_list nobody initialised and the constructor's CHECK_LE(__gr_offs, 0) aborts.
//!    The constructor now only stores a -1 marker and the pointer; ConvertVAList (0x351390)
//!    returns at len == 0 as before and reads the va_list only when len > 0 (cave at 0x351750,
//!    in the constructor's old body), with the same checks.
//!
//!    b. In two-gear mode berberis::x86_64::GenCode aborts at code_gen.cc:38 when CheckMachineIR
//!    fails. Instead GenCode (0x37096e, 0x370aa2) leaves through its epilogue with no code,
//!    HeavyOptimizeRegion (0x355fa4) skips CodePool::Add and returns no code (cave 0x3517eb),
//!    HandleLiteCounterThresholdReached (0x356407) falls back to the lite translator (cave
//!    0x351807) and TranslateRegionAtFirstGear (0x35623f) to the interpreter (cave in GenCode's
//!    now dead assert block, 0x370de0).
//!
//! 3. JavaVM calls with a null `JNIEnv**` return JNI_ERR, as ART does.
//!
//!    ART answers AttachCurrentThread, AttachCurrentThreadAsDaemon and GetEnv with JNI_ERR when the
//!    `JNIEnv**` is null. The translator's trampolines call the host JavaVM with a local and then store
//!    the guest's JNIEnv through the guest's pointer, so a null one is a SIGSEGV at address 0 (Alipay,
//!    DoJavaVMTrampoline_AttachCurrentThread+158 in its HomeGrid thread). Each trampoline's call to
//!    std::mutex::lock now goes through a check (0x351821, after the CheckMachineIR caves): with a
//!    `JNIEnv**` (r12) it goes on to the lock; without one it leaves with JNI_ERR in the guest's x0
//!    through AttachCurrentThread's epilogue (0x351963, in the padding after it), before the lock and
//!    before the host call. The three trampolines have the same frame.
//!
//! 4. ARM64 signal ucontext carries a full fpsimd_context record (#88).
//!
//!    berberis::ProcessGuestSignal (0x346550) allocates only 0x1e0 bytes on the stack for the guest's
//!    ucontext_t (leaving just 16 zero bytes at uc_mcontext.__reserved) and fills only `regs[0..30]`,
//!    sp and pc. A real AArch64 ucontext_t is 0x11d0 bytes, with a 0x210-byte struct fpsimd_context
//!    (magic 0x46508001, size 0x210, fpsr, fpcr, `vregs[0..31]`) at `__reserved[0]` followed by a zero
//!    end record. Mono's GC thread-suspend signal handler asserts fpctx->head.magic == FPSIMD_MAGIC
//!    (mono-context.c:539) and aborts (Last War: Survival Game, com.fun.lastwar.gp).
//!
//!    The stack frame grows by 0x11e0 bytes (sub/add rsp 0x618 -> 0x17f8; CFA is rbp+16 in
//!    .eh_frame, so unwinding is unaffected), placing a full 0x11d0-byte ucontext_t at `[rbp-0x1820]`
//!    while every existing local keeps its original rbp offset. Before RunGuestCall a cave in the
//!    zero padding between .plt and patch 1 (0x45fe70..0x45ff00, already inside the executable LOAD
//!    segment) zeroes the 0x11d0-byte ucontext_t, copies `x[0..30]`, sp and pc, writes the
//!    fpsimd_context header, fpsr/fpcr (CPUState +0x100/+0xfc) and `v[0..31]` (CPUState +0x110..+0x310)
//!    and leaves the zero end record after it. After RunGuestCall returns, `regs[0..30]`, sp and pc
//!    are read back from `[rbp-0x1820]`, and a second cave inside ProcessGuestSignal's replaced setup
//!    block (0x3465ef) also restores `v[0..31]` when the fpsimd_context header is intact.
//!
//! 5. The guest's /proc/self/maps shows one linker, the ARM64 one, by the name it has on a phone (#94).
//!
//!    After patch 1 the guest has one linker in AT_BASE, dl_iterate_phdr and the file
//!    /system/bin/linker64, but its /proc/self/maps (emulated in OpenatForGuest, which already turns
//!    the x bits of guest and host code around) still lists the host's x86_64 linker as
//!    /apex/com.android.runtime/bin/linker64 and the ARM64 one as /system/bin/arm64/linker64. The
//!    MSA OAID SDK (libmsaoaidsec.so, in miHoYo's HoYoLAB CN) takes the linker's base from the /apex
//!    line, reads solist's offset from /system/bin/linker64 (the ARM64 file) and followed x86_64
//!    code as a pointer: SIGSEGV (#94). Without patch 1 the file matched the /apex line by chance,
//!    and ByteHook failed instead (#67).
//!
//!    The emulation adds every line with std::string::append (0x136760): a whole line at 0x443b17,
//!    the rest of a line after its address range at 0x4438a6. Both calls go to a cave right after
//!    patch 1's (0x45ff9b) that looks at how the text ends: the ARM64 linker's name becomes
//!    /apex/com.android.runtime/bin/linker64, the /apex name (now only the host linker's) becomes
//!    `[anon:host linker]`, anything else is added as it was. The names are `[length][text]` records
//!    in the zero padding after the read-only segment (0x131720), which grows over them; the
//!    executable segment grows over the cave.
//!
//! 6. A guest call that returns with another stack pointer goes on with the one it was called with (#99).
//!
//!    berberis::ExecuteGuestCall (0x355490) remembers the guest's sp before it runs guest code and
//!    compares it afterwards. A different sp that belongs to an outer guest call is a longjmp out of
//!    this one and is handled; any other value aborts the process ("Guest call didn't restore sp").
//!    Soul Knight Prequel starts a thread whose function returns with sp 16 bytes lower and every
//!    register cleared; on an ARM64 CPU the thread simply ends. The search for the outer call is
//!    rewritten in place (0x35555b, 61 bytes) with rdx as the cursor, so rbx keeps the ThreadState:
//!    found -> rbx = that call, on to the longjmp path (0x35559d) as before; not found -> the guest's
//!    sp (ThreadState + 0x108) gets the value from before the call, and the function returns
//!    normally (0x355520). The call to __stack_chk_fail at 0x355598 stays where it is.
//!
//! 7. The guest's /proc/self/auxv holds the ARM64 values getauxval gives it (D#117).
//!
//!    The kernel's /proc/self/auxv is the host's: AT_HWCAP 0x1f8bfbff is x86 CPUID bits, and read
//!    as ARM64 bits it claims HWCAP_CPUID (bit 11), SHA512, SB and more. Go libraries loaded by
//!    Android read that file (runtime sysargs, golang.org/x/sys/cpu), then run "mrs MIDR_EL1",
//!    which the translator does not emulate: SIGILL. getauxval in translated code already gives
//!    AT_HWCAP 0x19b. The jump at 0x4433aa now goes to a cave in the zero padding before .text
//!    (0x133000; the executable segment starts there instead of 0x134000, file offset = vaddr),
//!    which does what patch 1's cave did and then, for a path under /proc/ that names the same
//!    file as /proc/self/auxv (stat: st_dev, st_ino), opens /system/etc/auxv.arm64 instead
//!    (device/wsa/wsa_x86_64/ndk_translation/auxv.arm64). Patch 1's cave stays, unused.
//!    Another process's auxv is not this process's file and is left alone.
//!
//! 8. ARM64 code that calls libnativebridge's state queries gets the host's answer (#147).
//!
//!    Anti-fraud SDKs (Shumei's libsmsdk.so in WePlay) find libnativebridge.so in /proc/self/maps,
//!    look its exports up in the file and call them from ARM64 code. On an ARM64 phone the library
//!    is ARM64 and the call works; here it is the host's x86_64 library, the guest pc lands in code
//!    that is not guest code, and berberis_HandleNoExec (0x3555f0) raises SIGSEGV: WePlay closes two
//!    seconds after it starts. HandleNoExec's first 6 bytes (push rbp / mov rbp, rsp / push r15)
//!    become a jump to a cave right after patch 7's (0x133140), which asks dladdr (found with
//!    dlsym(RTLD_DEFAULT, "dladdr"), it is not in the PLT) what the guest pc is. When it is exactly
//!    NativeBridgeError, NativeBridgeAvailable, NativeBridgeInitialized or NativeBridgeGetVersion of
//!    a library named libnativebridge.so, the host function runs, its result goes to x0
//!    (zero-extended) and the guest goes on at lr. These four take no arguments and only read
//!    libnativebridge's own state; the app gets the true answer, nothing is hidden.
//!    NativeBridgeGetError stays out: it calls into the bridge's guest loader. Every other address
//!    gets SIGSEGV as before, and only addresses that got it before reach the cave.
//!
//! A translator with some of the patches (the original, or one from an older build) gets the ones it
//! is missing, a fully patched one is left as it is, anything else is an error.

use crate::error::{At, Result, fail};
use sha2::{Digest, Sha256};
use std::path::Path;

/// SHA-256 prefixes: x86_64-36_r07's `libndk_translation.so`, then after each patch.
const STAGES: [&str; 9] = [
    "fbadc774c989534a", // the original
    "72428dccf2d5be15", // patch 1 (WSA-Next 0.2.4 / 15.0.20261205.3)
    "f9649e9d2aef4093", // patches 1 and 2
    "40d2fd13d789405c", // patches 1 to 3 (WSA-Next 0.2.5 - 0.2.7)
    "88c80ab1b4e1e74f", // patches 1 to 4 (WSA-Next 0.2.8 - 0.2.9)
    "e242aabd1dcba947", // patches 1 to 5 (WSA-Next 0.3.0 - 0.3.2)
    "8e2801e2dbe6c6ab", // patches 1 to 6 (WSA-Next 0.3.3)
    "ed4d39f6b6351ed5", // patches 1 to 7 (WSA-Next 0.3.4 - 0.3.5)
    "eace4fb10bbd804f", // all eight
];

type Patch = fn(&mut Image) -> Result<()>;

pub(super) const PATCHES: [Patch; 8] = [
    patch_linker,
    patch_va_list_and_gencode,
    patch_null_env,
    patch_signal_fpsimd,
    patch_maps_linker,
    patch_guest_sp,
    patch_auxv,
    patch_native_bridge,
];

/// Patches `libndk_translation.so` in place; what was done, as the script prints it. `image` calls it.
pub fn patch_file(path: &Path) -> Result<String> {
    let name = path.display();
    let mut image = Image(std::fs::read(path).at(path)?);
    let digest = image.sha256();
    let Some(stage) = STAGES.iter().position(|prefix| digest.starts_with(prefix)) else {
        return Err(fail(format!(
            "{name}: SHA-256 {} is not the translator these patches were made for; \
             the new build needs the patches worked out again",
            &digest[..16]
        )));
    };
    if stage == PATCHES.len() {
        return Ok(format!("{name}: patched already"));
    }
    for patch in &PATCHES[stage..] {
        patch(&mut image)?;
    }
    let digest = image.sha256();
    let patched = STAGES[PATCHES.len()];
    if !digest.starts_with(patched) {
        return Err(fail(format!(
            "{name}: patched file has SHA-256 {}, expected {patched}",
            &digest[..16]
        )));
    }
    std::fs::write(path, &image.0).at(path)?;
    Ok(format!(
        "{name}: ARM64 linker for translated code (#67), zero-argument JNI calls and \
         CheckMachineIR fallback (#29), JNI_ERR for a null JNIEnv**, \
         fpsimd_context in ARM64 signal ucontext (#88), one linker in /proc/self/maps (#94), \
         guest calls that change sp (#99), ARM64 /proc/self/auxv (D#117), \
         libnativebridge state queries from ARM64 code (#147)"
    ))
}

/// Bytes written as hexadecimal text, decoded by the compiler (which refuses a wrong one).
const fn decode<const N: usize>(text: &str) -> [u8; N] {
    const fn digit(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => panic!("not a hexadecimal digit"),
        }
    }
    let text = text.as_bytes();
    assert!(text.len() == 2 * N, "an odd number of digits");
    let mut out = [0; N];
    let mut i = 0;
    while i < N {
        out[i] = digit(text[2 * i]) << 4 | digit(text[2 * i + 1]);
        i += 1;
    }
    out
}

macro_rules! hex {
    ($($text:literal)+) => {{
        const TEXT: &str = concat!($($text),+);
        const BYTES: [u8; TEXT.len() / 2] = decode(TEXT);
        &BYTES
    }};
}

/// The displacement to `target` of an instruction that ends at `next`. Both are addresses in this
/// library, a few megabytes.
fn rel32(next: usize, target: usize) -> [u8; 4] {
    (target.wrapping_sub(next) as u32).to_le_bytes()
}

fn rel8(next: usize, target: usize) -> Result<u8> {
    let d = target as i64 - next as i64;
    let d = i8::try_from(d).map_err(|_| fail(format!("rel8 out of range: {d}")))?;
    Ok(d as u8)
}

/// Machine code that will be at `at`.
struct Code {
    at: usize,
    bytes: Vec<u8>,
}

impl Code {
    fn new(at: usize) -> Self {
        Self { at, bytes: Vec::new() }
    }

    /// The address of the next instruction.
    fn here(&self) -> usize {
        self.at + self.bytes.len()
    }

    fn emit(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// An instruction that ends with a 32-bit displacement to `target`.
    fn emit_rel32(&mut self, opcode: &[u8], target: usize) {
        self.emit(opcode);
        let displacement = rel32(self.here() + 4, target);
        self.emit(&displacement);
    }

    /// A short jump to `target`.
    fn emit_rel8(&mut self, opcode: u8, target: usize) -> Result<()> {
        let displacement = rel8(self.here() + 2, target)?;
        self.emit(&[opcode, displacement]);
        Ok(())
    }

    /// A short jump whose target is not known yet: give what this returns to [`Code::land`].
    fn emit_short(&mut self, opcode: u8) -> usize {
        self.emit(&[opcode, 0]);
        self.bytes.len() - 1
    }

    /// The short jump `jump` goes to the next instruction.
    fn land(&mut self, jump: usize) -> Result<()> {
        self.bytes[jump] = rel8(self.at + jump + 1, self.here())?;
        Ok(())
    }

    /// Fills up to the address `end`, for which there is room.
    fn pad(&mut self, end: usize, filler: u8) {
        self.bytes.resize(end - self.at, filler);
    }
}

const CALL: &[u8] = &[0xe8];
const JMP: &[u8] = &[0xe9];
const JE: &[u8] = &[0x0f, 0x84];
const JNE: &[u8] = &[0x0f, 0x85];
const JMP_SHORT: u8 = 0xeb;
const JNE_SHORT: u8 = 0x75;
const JG_SHORT: u8 = 0x7f;
const NOP: u8 = 0x90;
const INT3: u8 = 0xcc;

/// A call or a jump at `at` to `target`.
fn branch(opcode: &[u8], at: usize, target: usize) -> Vec<u8> {
    let mut code = Code::new(at);
    code.emit_rel32(opcode, target);
    code.bytes
}

/// A jump at `at` to `target`, then nothing up to `end`: it takes the place of other instructions.
fn jump_over(at: usize, target: usize, end: usize) -> Vec<u8> {
    let mut code = Code::new(at);
    code.emit_rel32(JMP, target);
    code.pad(end, NOP);
    code.bytes
}

/// The library; every access is checked against its size.
pub(super) struct Image(pub(super) Vec<u8>);

impl Image {
    pub(super) fn sha256(&self) -> String {
        Sha256::digest(&self.0).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn has(&self, off: usize, blob: &[u8]) -> bool {
        self.0.get(off..).is_some_and(|rest| rest.starts_with(blob))
    }

    fn expect(&self, off: usize, blob: &[u8], what: &str) -> Result<()> {
        if self.has(off, blob) {
            return Ok(());
        }
        Err(fail(format!("unexpected code for {what} at 0x{off:x}")))
    }

    fn expect_zeros(&self, from: usize, to: usize, what: &str) -> Result<()> {
        self.expect(from, &vec![0; to - from], what)
    }

    fn put(&mut self, off: usize, blob: &[u8]) -> Result<()> {
        let place = self.0.get_mut(off..).and_then(|rest| rest.get_mut(..blob.len()));
        place
            .ok_or_else(|| fail(format!("the file ends before 0x{off:x}")))?
            .copy_from_slice(blob);
        Ok(())
    }

    fn int<const N: usize>(&self, off: usize) -> Result<[u8; N]> {
        let bytes = self.0.get(off..).and_then(|rest| rest.first_chunk());
        bytes
            .copied()
            .ok_or_else(|| fail(format!("the file ends before 0x{off:x}")))
    }

    fn u16(&self, off: usize) -> Result<u16> {
        self.int(off).map(u16::from_le_bytes)
    }

    fn u32(&self, off: usize) -> Result<u32> {
        self.int(off).map(u32::from_le_bytes)
    }

    fn u64(&self, off: usize) -> Result<u64> {
        self.int(off).map(u64::from_le_bytes)
    }

    /// Where the program header of the LOAD segment with these flags at `vaddr` is.
    fn load_segment(&self, flags: u32, vaddr: usize) -> Result<usize> {
        let phoff = self.u64(0x20)?;
        let (phentsize, phnum) = (self.u16(0x36)?, self.u16(0x38)?);
        for i in 0..u64::from(phnum) {
            // Inside the file, so the offsets of the fields below cannot overflow.
            let off = phoff
                .checked_add(i * u64::from(phentsize))
                .filter(|off| *off <= self.0.len() as u64)
                .ok_or_else(|| fail("the program headers are outside the file"))? as usize;
            if self.u32(off)? == 1 && self.u32(off + 4)? == flags && self.u64(off + 0x10)? == vaddr as u64 {
                return Ok(off);
            }
        }
        Err(fail(format!("LOAD segment at 0x{vaddr:x} not found")))
    }

    /// Grows the LOAD segment with these flags at `vaddr` from `old_end` to `new_end`.
    fn resize_load(&mut self, flags: u32, vaddr: usize, old_end: usize, new_end: usize) -> Result<()> {
        let off = self.load_segment(flags, vaddr)?;
        let old = (old_end - vaddr) as u64;
        if self.u64(off + 0x20)? != old || self.u64(off + 0x28)? != old {
            return Err(fail(format!("unexpected size of the LOAD segment at 0x{vaddr:x}")));
        }
        let new = ((new_end - vaddr) as u64).to_le_bytes();
        self.put(off + 0x20, &new)?; // p_filesz
        self.put(off + 0x28, &new) // p_memsz
    }

    /// Starts the LOAD segment with these flags at `old` earlier, at `new` (offset = vaddr).
    fn move_load_start(&mut self, flags: u32, old: usize, new: usize) -> Result<()> {
        let off = self.load_segment(flags, old)?;
        let grow = (old - new) as u64;
        let p_align = self.u64(off + 0x30)?;
        if self.u64(off + 0x08)? != old as u64 || !grow.is_multiple_of(0x1000) || grow >= p_align {
            return Err(fail(format!("the LOAD segment at 0x{old:x} cannot start at 0x{new:x}")));
        }
        for field in [0x08, 0x10, 0x18] {
            self.put(off + field, &(new as u64).to_le_bytes())?; // p_offset, p_vaddr, p_paddr
        }
        for field in [0x20, 0x28] {
            let size = self.u64(off + field)?.saturating_add(grow); // p_filesz, p_memsz
            self.put(off + field, &size.to_le_bytes())?;
        }
        Ok(())
    }
}

// --- 1. Host linker -> ARM64 linker (#67) --------------------------------------------------------

/// `test rax,rax / cmovne r12,rax` in OpenatForGuest.
const SITE: usize = 0x4433AA;
const SITE_BYTES: &[u8] = hex!("4885c04c0f45e0");
const SITE_END: usize = SITE + SITE_BYTES.len();
/// After .plt; the executable segment ends at 0x45fe70.
const CAVE: usize = 0x45FF00;
const SEGMENT_VADDR: usize = 0x134000;
const SEGMENT_SIZE: usize = 0x32BE70;
/// The next LOAD segment.
const SEGMENT_LIMIT: usize = 0x460000;
/// Linked at `CAVE`: stat@plt 0x45f580, back to 0x4433b1, then the two paths.
const CAVE_CODE: &[u8] = hex!(
    "4885c0755e4881ec300100004c89e74889e6e869f6ffff85c0753c488d3d49000000488db42490000000e851f6"
    "ffff85c07524488b0424483b8424900000007516488b442408483b84249800000075074c8d25290000004881c4"
    "30010000e94e34feff4989c4e94634feff2f73797374656d2f62696e2f6c696e6b65723634002f73797374656d"
    "2f62696e2f61726d36342f6c696e6b6572363400"
);

fn patch_linker(image: &mut Image) -> Result<()> {
    if !image.has(SITE, SITE_BYTES) {
        return Err(fail("unexpected code at the OpenatForGuest site"));
    }
    let cave_end = CAVE + CAVE_CODE.len();
    if !image.has(CAVE, &[0; CAVE_CODE.len()]) || cave_end > SEGMENT_LIMIT {
        return Err(fail("no free padding for the cave after the executable segment"));
    }
    image.put(CAVE, CAVE_CODE)?;
    image.put(SITE, &jump_over(SITE, CAVE, SITE_END))?;
    image.resize_load(5, SEGMENT_VADDR, SEGMENT_VADDR + SEGMENT_SIZE, cave_end)
}

// --- 2. Zero-argument JNI va_list, CheckMachineIR fallback (#29, zoutao212) ----------------------

/// ConvertVAList, len > 0: `andl $0x7fffffff, %r14d`.
const CONVERT_LEN_GT0: usize = 0x351450;
const CONVERT_RESUME: usize = 0x351457;
/// GuestVAListParams(GuestAddr).
const CTOR: usize = 0x351740;
const VA_CAVE: usize = 0x351750;
const VA_CAVE_END: usize = 0x351830;
/// `__android_log_assert@plt`.
const LOG_ASSERT_PLT: usize = 0x45CDB0;
const STR_TAG: usize = 0xA7867;
const STR_FILE: usize = 0xABB7A;
const STR_CHK_GR_AL: usize = 0xB3E92;
const STR_CHK_GR_MSG: usize = 0xACFC6;
const GENCODE_CHK1_JNE: usize = 0x37096E;
const GENCODE_CHK2_JNE: usize = 0x370AA2;
const GENCODE_EPILOGUE: usize = 0x370D9B;
const GENCODE_DEAD_ASSERT: usize = 0x370DE0;
const HEAVY_CALL_CODEPOOL: usize = 0x355FA4;
const HEAVY_AFTER_CALL: usize = 0x355FA9;
const HEAVY_PACK_RESULT: usize = 0x355FD2;
const GET_CODEPOOL_PLT: usize = 0x45EDD0;
const FIRSTGEAR_CALL_HEAVY: usize = 0x35623F;
const FIRSTGEAR_SET_TRANS: usize = 0x35624B;
const FIRSTGEAR_INTERPRET: usize = 0x35618C;
const GEARUP_AFTER_HEAVY: usize = 0x356407;
const GEARUP_SET_TRANS: usize = 0x356427;
const GEARUP_TRY_LITE: usize = 0x356326;

fn patch_va_list_and_gencode(image: &mut Image) -> Result<()> {
    image.expect(CONVERT_LEN_GT0, hex!("4181e6ffffff7f"), "ConvertVAList len > 0")?;
    image.expect(CONVERT_RESUME, hex!("488b4320"), "ConvertVAList resume")?;
    image.expect(CTOR, hex!("554889e58b4e18"), "GuestVAListParams constructor")?;
    image.expect(0x351824, hex!("e887b51000"), "end of the constructor's assert")?;

    // The constructor: mark "not read yet" (gr_offs = -1) and keep the guest's va_list pointer.
    let mut stub = Code::new(CTOR);
    stub.emit(hex!("c707ffffffff" "48897710" "c3")); // movl $-1,(%rdi); movq %rsi,0x10(%rdi); ret
    stub.pad(VA_CAVE, INT3);
    image.put(CTOR, &stub.bytes)?;
    image.put(CONVERT_LEN_GT0, &jump_over(CONVERT_LEN_GT0, VA_CAVE, CONVERT_RESUME))?;

    // ConvertVAList with len > 0: read the va_list now, with the constructor's checks.
    let mut cave = Code::new(VA_CAVE);
    cave.emit(hex!("4181e6ffffff7f")); // andl $0x7fffffff, %r14d (the instruction replaced)
    cave.emit(hex!("833bff")); // cmpl $-1, (%rbx)
    cave.emit_rel32(JNE, CONVERT_RESUME); // read already
    cave.emit(hex!("488b7310")); // movq 0x10(%rbx), %rsi
    cave.emit(hex!("8b4e18")); // movl 0x18(%rsi), %ecx (__gr_offs)
    cave.emit(hex!("85c9")); // testl %ecx, %ecx
    let gr_positive = cave.emit_short(JG_SHORT); // jg assert
    cave.emit(hex!("f7d9")); // negl %ecx
    cave.emit(hex!("f6c107")); // testb $7, %cl
    let gr_unaligned = cave.emit_short(JNE_SHORT); // jne assert
    cave.emit(hex!("8b461c")); // movl 0x1c(%rsi), %eax (__vr_offs)
    cave.emit(hex!("85c0")); // testl %eax, %eax
    let vr_positive = cave.emit_short(JG_SHORT); // jg assert
    cave.emit(hex!("f7d8")); // negl %eax
    cave.emit(hex!("a80f")); // testb $0xf, %al
    let vr_unaligned = cave.emit_short(JNE_SHORT); // jne assert
    cave.emit(hex!("c1e903")); // shrl $3, %ecx
    cave.emit(hex!("ba08000000")); // movl $8, %edx
    cave.emit(hex!("41b808000000")); // movl $8, %r8d
    cave.emit(hex!("4129c8")); // subl %ecx, %r8d
    cave.emit(hex!("c1e804")); // shrl $4, %eax
    cave.emit(hex!("29c2")); // subl %eax, %edx
    cave.emit(hex!("448903")); // movl %r8d, (%rbx)
    cave.emit(hex!("895304")); // movl %edx, 0x4(%rbx)
    cave.emit(hex!("c7430800000000")); // movl $0, 0x8(%rbx)
    cave.emit(hex!("488b4608")); // movq 0x8(%rsi), %rax (__gr_top)
    cave.emit(hex!("4883c0c0")); // addq $-0x40, %rax
    cave.emit(hex!("48894310")); // movq %rax, 0x10(%rbx)
    cave.emit(hex!("488b4610")); // movq 0x10(%rsi), %rax (__vr_top)
    cave.emit(hex!("4883c080")); // addq $-0x80, %rax
    cave.emit(hex!("48894318")); // movq %rax, 0x18(%rbx)
    cave.emit(hex!("488b06")); // movq (%rsi), %rax (__stack)
    cave.emit(hex!("48894320")); // movq %rax, 0x20(%rbx)
    cave.emit_rel32(JMP, CONVERT_RESUME);
    for jump in [gr_positive, gr_unaligned, vr_positive, vr_unaligned] {
        cave.land(jump)?; // assert:
    }
    cave.emit_rel32(hex!("488d3d"), STR_CHK_GR_AL); // leaq STR_CHK_GR_AL(%rip), %rdi
    cave.emit_rel32(hex!("488d35"), STR_TAG); // leaq STR_TAG(%rip), %rsi
    cave.emit_rel32(hex!("488d15"), STR_FILE); // leaq STR_FILE(%rip), %rdx
    cave.emit_rel32(hex!("488d0d"), STR_CHK_GR_MSG); // leaq STR_CHK_GR_MSG(%rip), %rcx
    cave.emit(hex!("31c0")); // xorl %eax, %eax
    cave.emit_rel32(CALL, LOG_ASSERT_PLT);
    cave.emit(hex!("0f0b")); // ud2
    if cave.here() != 0x3517EB {
        return Err(fail("va_list cave has an unexpected size"));
    }

    // HeavyOptimizeRegion: no machine code -> skip CodePool::Add, return no host code.
    let heavy = cave.here();
    cave.emit(hex!("488b4590")); // movq -0x70(%rbp), %rax
    cave.emit(hex!("483b4588")); // cmpq -0x78(%rbp), %rax
    cave.emit(hex!("7508")); // jne +8
    cave.emit(hex!("4531e4")); // xorl %r12d, %r12d
    cave.emit_rel32(JMP, HEAVY_PACK_RESULT);
    cave.emit_rel32(CALL, GET_CODEPOOL_PLT);
    cave.emit_rel32(JMP, HEAVY_AFTER_CALL);

    // HandleLiteCounterThresholdReached: no host code -> the lite translator.
    let gear_up = cave.here();
    cave.emit(hex!("4c8b4d98")); // movq -0x68(%rbp), %r9
    cave.emit(hex!("4d85c9")); // testq %r9, %r9
    cave.emit_rel32(JE, GEARUP_TRY_LITE);
    cave.emit(hex!("488b4da0")); // movq -0x60(%rbp), %rcx
    cave.emit(hex!("448b45a8")); // movl -0x58(%rbp), %r8d
    cave.emit_rel32(JMP, GEARUP_SET_TRANS);
    if (heavy, gear_up) != (0x3517EB, 0x351807) || cave.here() > VA_CAVE_END {
        return Err(fail("CheckMachineIR caves have an unexpected layout"));
    }
    cave.pad(VA_CAVE_END, INT3);
    image.put(VA_CAVE, &cave.bytes)?;

    // GenCode: CheckMachineIR failed -> the epilogue, with no machine code.
    image.expect(GENCODE_CHK1_JNE, hex!("0f856c040000"), "GenCode check 1")?;
    image.expect(GENCODE_CHK2_JNE, hex!("0f8557030000"), "GenCode check 2")?;
    for site in [GENCODE_CHK1_JNE, GENCODE_CHK2_JNE] {
        image.put(site, &branch(JNE, site, GENCODE_EPILOGUE))?;
    }

    let call = branch(CALL, HEAVY_CALL_CODEPOOL, GET_CODEPOOL_PLT);
    image.expect(HEAVY_CALL_CODEPOOL, &call, "HeavyOptimizeRegion")?;
    image.put(HEAVY_CALL_CODEPOOL, &branch(JMP, HEAVY_CALL_CODEPOOL, heavy))?;

    let after = hex!("4c8b4d98488b4da0448b45a8eb12");
    image.expect(GEARUP_AFTER_HEAVY, after, "HandleLiteCounterThresholdReached")?;
    let jump = jump_over(GEARUP_AFTER_HEAVY, gear_up, GEARUP_AFTER_HEAVY + after.len());
    image.put(GEARUP_AFTER_HEAVY, &jump)?;

    // TranslateRegionAtFirstGear: no host code -> the interpreter (cave in the dead assert block).
    image.expect(GENCODE_DEAD_ASSERT, hex!("4889dfe868e20e00"), "GenCode's assert block")?;
    let mut cave = Code::new(GENCODE_DEAD_ASSERT);
    cave.emit(hex!("4c8b4dc04d85c9")); // movq -0x40(%rbp), %r9; testq %r9, %r9
    cave.emit_rel32(JE, FIRSTGEAR_INTERPRET);
    cave.emit(hex!("488b4dc8448b45d0")); // movq -0x38(%rbp), %rcx; movl -0x30(%rbp), %r8d
    cave.emit_rel32(JMP, FIRSTGEAR_SET_TRANS);
    image.put(GENCODE_DEAD_ASSERT, &cave.bytes)?;

    let call = hex!("4c8b4dc0488b4dc8448b45d0");
    image.expect(FIRSTGEAR_CALL_HEAVY, call, "TranslateRegionAtFirstGear")?;
    let jump = jump_over(FIRSTGEAR_CALL_HEAVY, GENCODE_DEAD_ASSERT, FIRSTGEAR_SET_TRANS);
    image.put(FIRSTGEAR_CALL_HEAVY, &jump)
}

// --- 3. Null JNIEnv** -> JNI_ERR ------------------------------------------------------------------

/// DoJavaVMTrampoline_AttachCurrentThread, _GetEnv, _AttachCurrentThreadAsDaemon.
const JVM_TRAMPOLINES: [usize; 3] = [0x3518A0, 0x3519E0, 0x351AB0];
/// The frame, and rbx = guest state.
const JVM_PROLOGUE: &[u8] = hex!("554889e5415741564154534883ec104889f3");
/// `movq 0x8(%rsi), %r12` (x1).
const JVM_LOAD_P_ENV: usize = 0x22;
/// `callq std::mutex::lock`.
const JVM_LOCK_CALL: usize = 0x31;
const MUTEX_LOCK_PLT: usize = 0x45CE00;
/// AttachCurrentThread's stack check, pops and ret.
const JVM_EPILOGUE: usize = 0x351942;
const JVM_CHECK: usize = 0x351821;
const JVM_CHECK_END: usize = 0x351830;
const JVM_ERR: usize = 0x351963;
const JVM_ERR_END: usize = 0x351970;

fn patch_null_env(image: &mut Image) -> Result<()> {
    for f in JVM_TRAMPOLINES {
        image.expect(f, JVM_PROLOGUE, &format!("JavaVM trampoline 0x{f:x}"))?;
        let load = format!("JNIEnv** load at 0x{f:x}");
        image.expect(f + JVM_LOAD_P_ENV, hex!("4c8b6608"), &load)?;
        let call = f + JVM_LOCK_CALL;
        let lock = branch(CALL, call, MUTEX_LOCK_PLT);
        image.expect(call, &lock, &format!("lock call at 0x{f:x}"))?;
    }
    image.expect(
        JVM_EPILOGUE,
        hex!("64488b042528000000483b45d8750d4883c4105b415c415e415f5dc3"),
        "AttachCurrentThread's epilogue",
    )?;
    let padding = [INT3; JVM_CHECK_END - JVM_CHECK];
    image.expect(JVM_CHECK, &padding, "padding after the CheckMachineIR caves")?;
    let padding = [INT3; JVM_ERR_END - JVM_ERR];
    image.expect(JVM_ERR, &padding, "padding after AttachCurrentThread")?;

    let mut check = Code::new(JVM_CHECK);
    check.emit(hex!("4d85e4")); // testq %r12, %r12
    check.emit_rel32(JNE, MUTEX_LOCK_PLT); // jne std::mutex::lock
    check.emit_rel32(JMP, JVM_ERR);
    let mut err = Code::new(JVM_ERR);
    err.emit(hex!("58" "c703ffffffff")); // popq %rax (our return address); movl $-1, (%rbx)
    err.emit_rel8(JMP_SHORT, JVM_EPILOGUE)?;
    if check.here() > JVM_CHECK_END || err.here() > JVM_ERR_END {
        return Err(fail("JNIEnv** check does not fit"));
    }
    image.put(JVM_CHECK, &check.bytes)?;
    image.put(JVM_ERR, &err.bytes)?;
    for f in JVM_TRAMPOLINES {
        let call = f + JVM_LOCK_CALL;
        image.put(call, &branch(CALL, call, JVM_CHECK))?;
    }
    Ok(())
}

// --- 4. ARM64 signal ucontext fpsimd_context (#88) -----------------------------------------------

const MEMCPY_PLT: usize = 0x45FE20;
const MEMSET_PLT: usize = 0x45FE30;
/// `sub/add $0x618, %rsp` -> `$0x17f8` (+0x11e0).
const SIG_SUB_RSP: usize = 0x34655D;
const SIG_ADD_RSP: usize = 0x3467B4;
/// The old ucontext memset and regs/sp/pc setup.
const SIG_FILL_START: usize = 0x3465E8;
const SIG_FILL_END: usize = 0x34662B;
/// `leaq -0x540(%rbp), %rsi` -> `-0x1820(%rbp)`.
const SIG_ARG_UCTX: usize = 0x346707;
/// `leaq -0x488(%rbp), %rsi` -> `-0x1768(%rbp)`.
const SIG_RESTORE_REGS: usize = 0x346754;
/// `movq -0x390(%rbp), %rax` -> `-0x1670(%rbp)`.
const SIG_RESTORE_SP: usize = 0x346760;
/// The old pc restore -> a call to the restore cave.
const SIG_RESTORE_PC: usize = 0x34676E;
const SIG_RESTORE_END: usize = 0x34677C;
/// Zero padding between .plt and patch 1.
const FPSIMD_FILL_CAVE: usize = 0x45FE70;
const FPSIMD_FILL_END: usize = 0x45FF00;
/// Inside ProcessGuestSignal's replaced setup block.
const FPSIMD_RESTORE_CAVE: usize = 0x3465EF;

fn patch_signal_fpsimd(image: &mut Image) -> Result<()> {
    let setup = hex!("488dbdc0faffffbae001000031f6e835981100");
    let pc = hex!("488b8578fcffff49898610030000");
    image.expect(SIG_SUB_RSP, hex!("4881ec18060000"), "ProcessGuestSignal sub rsp")?;
    image.expect(SIG_ADD_RSP, hex!("4881c418060000"), "ProcessGuestSignal add rsp")?;
    image.expect(SIG_FILL_START, setup, "ProcessGuestSignal ucontext setup")?;
    image.expect(SIG_ARG_UCTX, hex!("488db5c0faffff"), "ProcessGuestSignal ucontext arg")?;
    let regs = "ProcessGuestSignal restore regs";
    image.expect(SIG_RESTORE_REGS, hex!("488db578fbffff"), regs)?;
    image.expect(SIG_RESTORE_SP, hex!("488b8570fcffff"), "ProcessGuestSignal restore sp")?;
    image.expect(SIG_RESTORE_PC, pc, "ProcessGuestSignal restore pc")?;
    let padding = "padding after .plt for fpsimd_context";
    image.expect_zeros(FPSIMD_FILL_CAVE, FPSIMD_FILL_END, padding)?;

    // Cave 1 (0x45fe70): zero the full 0x11d0-byte ucontext_t at [rbp-0x1820], copy x[0..30]/sp/pc,
    // write the fpsimd_context header, fpsr/fpcr and v[0..31] (tail-calls memcpy@plt).
    let mut fill = Code::new(FPSIMD_FILL_CAVE);
    fill.emit(hex!("53")); // pushq %rbx (16-byte aligns %rsp for PLT calls)
    fill.emit(hex!("488d9de0e7ffff")); // leaq -0x1820(%rbp), %rbx (&ucontext)
    fill.emit(hex!("4889df")); // movq %rbx, %rdi
    fill.emit(hex!("31f6")); // xorl %esi, %esi
    fill.emit(hex!("bad0110000")); // movl $0x11d0, %edx (sizeof(ucontext_t))
    fill.emit_rel32(CALL, MEMSET_PLT);
    fill.emit(hex!("488dbbb8000000")); // leaq 0xb8(%rbx), %rdi (uc_mcontext.regs)
    fill.emit(hex!("4c89f6")); // movq %r14, %rsi (CPUState::x[0..30])
    fill.emit(hex!("baf8000000")); // movl $0xf8, %edx
    fill.emit_rel32(CALL, MEMCPY_PLT);
    fill.emit(hex!("498b8608010000")); // movq 0x108(%r14), %rax (sp)
    fill.emit(hex!("488983b0010000")); // movq %rax, 0x1b0(%rbx)
    fill.emit(hex!("498b8610030000")); // movq 0x310(%r14), %rax (pc)
    fill.emit(hex!("488983b8010000")); // movq %rax, 0x1b8(%rbx)
    fill.emit(hex!("48b80180504610020000")); // movabsq $0x0000021046508001, %rax (FPSIMD_MAGIC, 0x210)
    fill.emit(hex!("488983d0010000")); // movq %rax, 0x1d0(%rbx) (fpsimd_context.head)
    fill.emit(hex!("498b86fc000000")); // movq 0xfc(%r14), %rax (low=fpcr, high=fpsr)
    fill.emit(hex!("48c1c820")); // rorq $32, %rax (low=fpsr, high=fpcr)
    fill.emit(hex!("488983d8010000")); // movq %rax, 0x1d8(%rbx) (fpsimd_context.fpsr, fpcr)
    fill.emit(hex!("488dbbe0010000")); // leaq 0x1e0(%rbx), %rdi (fpsimd_context.vregs)
    fill.emit(hex!("498db610010000")); // leaq 0x110(%r14), %rsi (CPUState::v[0..31])
    fill.emit(hex!("ba00020000")); // movl $0x200, %edx
    fill.emit(hex!("5b")); // popq %rbx
    fill.emit_rel32(JMP, MEMCPY_PLT);
    if fill.here() > FPSIMD_FILL_END {
        return Err(fail("fpsimd_context fill cave does not fit"));
    }

    // ProcessGuestSignal's setup block: call cave 1 and jump over cave 2 (0x3465ef), which restores
    // pc and, if the fpsimd_context header is intact, v[0..31].
    let mut block = Code::new(SIG_FILL_START);
    block.emit_rel32(CALL, FPSIMD_FILL_CAVE);
    block.emit_rel8(JMP_SHORT, SIG_FILL_END)?;
    if block.here() != FPSIMD_RESTORE_CAVE {
        return Err(fail("fpsimd_context setup header has an unexpected size"));
    }
    block.emit(hex!("488b8598e9ffff")); // movq -0x1668(%rbp), %rax (pc)
    block.emit(hex!("49898610030000")); // movq %rax, 0x310(%r14)
    block.emit(hex!("48b80180504610020000")); // movabsq $0x0000021046508001, %rax
    block.emit(hex!("483985b0e9ffff")); // cmpq %rax, -0x1650(%rbp)
    let not_intact = block.emit_short(JNE_SHORT); // jne .done
    block.emit(hex!("498dbe10010000")); // leaq 0x110(%r14), %rdi (CPUState::v[0..31])
    block.emit(hex!("488db5c0e9ffff")); // leaq -0x1640(%rbp), %rsi (fpsimd_context.vregs)
    block.emit(hex!("ba00020000")); // movl $0x200, %edx
    block.emit_rel32(JMP, MEMCPY_PLT);
    block.land(not_intact)?;
    block.emit(hex!("c3")); // .done: ret
    if block.here() > SIG_FILL_END {
        return Err(fail("fpsimd_context restore cave does not fit"));
    }
    block.pad(SIG_FILL_END, INT3);

    image.put(FPSIMD_FILL_CAVE, &fill.bytes)?;
    image.put(SIG_SUB_RSP, hex!("4881ecf8170000"))?;
    image.put(SIG_ADD_RSP, hex!("4881c4f8170000"))?;
    image.put(SIG_FILL_START, &block.bytes)?;
    image.put(SIG_ARG_UCTX, hex!("488db5e0e7ffff"))?;
    image.put(SIG_RESTORE_REGS, hex!("488db598e8ffff"))?;
    image.put(SIG_RESTORE_SP, hex!("488b8590e9ffff"))?;
    let mut restore = Code::new(SIG_RESTORE_PC);
    restore.emit_rel32(CALL, FPSIMD_RESTORE_CAVE);
    restore.pad(SIG_RESTORE_END, NOP);
    image.put(SIG_RESTORE_PC, &restore.bytes)
}

// --- 5. One linker in the guest's /proc/self/maps (#94) -------------------------------------------

/// `std::string::append(const char*, size_t)`.
const APPEND: usize = 0x136760;
/// A whole maps line; the rest after the range.
const MAPS_APPEND_CALLS: [usize; 2] = [0x443B17, 0x4438A6];
/// The read-only LOAD segment.
const RO_VADDR: usize = 0x0;
const RO_END: usize = 0x131714;
/// In the zero padding before the executable one: each name after its length.
const RECORDS: usize = 0x131720;
const NAME_RECORDS: &[u8] =
    b"\x1a/system/bin/arm64/linker64\x26/apex/com.android.runtime/bin/linker64\x12[anon:host linker]";
const RECORDS_END: usize = RECORDS + NAME_RECORDS.len();
/// 0x45ff9b, right after patch 1's cave.
const MAPS_CAVE: usize = CAVE + CAVE_CODE.len();
/// Linked at `MAPS_CAVE` with records = `RECORDS`. Source: `WSA-Next-work\berberis-linker\maps-cave.S`.
const MAPS_CAVE_CODE: &[u8] = hex!(
    "4c8d057e17cdff4989fa4989f3410fb6084839ca720f498d7801498d34134829cef3a6741a410fb6084d8d4408"
    "014180381275d94c89d74c89dee98667cdff410fb6084829ca415257574c89d74c89dee87067cdff585e5f0fb6"
    "1648ffc6e96267cdff"
);

fn patch_maps_linker(image: &mut Image) -> Result<()> {
    for site in MAPS_APPEND_CALLS {
        image.expect(site, &branch(CALL, site, APPEND), "maps emulation append")?;
    }
    image.expect_zeros(RO_END, RECORDS_END, "padding after the read-only segment")?;
    if RECORDS_END > SEGMENT_VADDR {
        return Err(fail("the name records do not fit before the executable segment"));
    }
    let cave_end = MAPS_CAVE + MAPS_CAVE_CODE.len();
    image.expect_zeros(MAPS_CAVE, cave_end, "padding after patch 1's cave")?;
    if cave_end > SEGMENT_LIMIT {
        return Err(fail("the maps cave does not fit before the next segment"));
    }
    image.put(RECORDS, NAME_RECORDS)?;
    image.put(MAPS_CAVE, MAPS_CAVE_CODE)?;
    for site in MAPS_APPEND_CALLS {
        image.put(site, &branch(CALL, site, MAPS_CAVE))?;
    }
    image.resize_load(4, RO_VADDR, RO_END, RECORDS_END)?;
    image.resize_load(5, SEGMENT_VADDR, MAPS_CAVE, cave_end)
}

// --- 6. A guest call that changed sp goes on with the sp it was called with (#99) ----------------

/// Up to the `__stack_chk_fail` call, which stays.
const SP_CHECK: usize = 0x35555B;
const SP_CHECK_END: usize = 0x355598;
const SP_CHECK_ORIGINAL: &[u8] = hex!(
    "4885c07421" "4889c3" "666666662e0f1f840000000000" "4c394308" "7427" "488b03" "4889c3" "4885c0"
    "75ef" "488d35df22d5ff" "488d156ba4d5ff" "31c0" "89c7" "e818781000"
);
const SP_CHECK_CODE: &[u8] = hex!(
    "4889c2"            // mov rdx, rax              ; the outer guest call, or 0
    "4885d2"            // loop: test rdx, rdx
    "7410"              // je not_found
    "4c394208"          // cmp [rdx+8], r8           ; its sp is the guest's sp now?
    "7405"              // je found
    "488b12"            // mov rdx, [rdx]            ; the next outer one
    "ebf0"              // jmp loop
    "4889d3"            // found: mov rbx, rdx
    "eb2a"              // jmp 0x35559d              ; siglongjmp to it, as before
    "48898b08010000"    // not_found: mov [rbx+0x108], rcx  ; the sp from before the call
    "eba4"              // jmp 0x355520              ; stack check and return
);

fn patch_guest_sp(image: &mut Image) -> Result<()> {
    image.expect(SP_CHECK, SP_CHECK_ORIGINAL, "ExecuteGuestCall's sp check")?;
    if SP_CHECK_ORIGINAL.len() != SP_CHECK_END - SP_CHECK || SP_CHECK_CODE.len() > SP_CHECK_ORIGINAL.len() {
        return Err(fail("the sp check replacement has an unexpected size"));
    }
    let mut code = Code::new(SP_CHECK);
    code.emit(SP_CHECK_CODE);
    code.pad(SP_CHECK_END, INT3);
    image.put(SP_CHECK, &code.bytes)
}

// --- 7. The guest's /proc/self/auxv: ARM64 values (D#117) ---------------------------------------

/// Zero padding before .text; the executable segment starts here now.
const AUXV_CAVE: usize = 0x133000;
/// Linked at `AUXV_CAVE`: patch 1's cave plus the auxv check, stat@plt 0x45f580, back to 0x4433b1.
/// Source: `WSA-Next-work\berberis-linker\auxv-cave.S`.
const AUXV_CAVE_CODE: &[u8] = hex!(
    "4885c00f85bc0000004881ec300100004c89e74889e6e865c5320085c00f8596000000488d3da3000000488db424"
    "90000000e849c5320085c07526488b0424483b8424900000007518488b442408483b84249800000075094c8d2583"
    "000000eb58488d35950000004c89e78a0684c0740c3a07754448ffc648ffc7ebee488d3d80000000488db4249000"
    "0000e8efc4320085c07524488b0424483b8424900000007516488b442408483b84249800000075074c8d255b0000"
    "004881c430010000e9ec0231004989c4e9e40231002f73797374656d2f62696e2f6c696e6b65723634002f737973"
    "74656d2f62696e2f61726d36342f6c696e6b65723634002f70726f632f002f70726f632f73656c662f6175787600"
    "2f73797374656d2f6574632f617578762e61726d363400"
);

fn patch_auxv(image: &mut Image) -> Result<()> {
    let jump = jump_over(SITE, CAVE, SITE_END);
    image.expect(SITE, &jump, "patch 1's jump in OpenatForGuest")?;
    if AUXV_CAVE + AUXV_CAVE_CODE.len() > SEGMENT_VADDR {
        return Err(fail("the auxv cave does not fit before .text"));
    }
    let padding = "padding between the read-only and the executable segment";
    image.expect_zeros(RECORDS_END, SEGMENT_VADDR, padding)?;
    image.put(AUXV_CAVE, AUXV_CAVE_CODE)?;
    image.put(SITE, &branch(JMP, SITE, AUXV_CAVE))?; // patch 1's cave stays, unused
    image.move_load_start(5, SEGMENT_VADDR, AUXV_CAVE)
}

// --- 8. libnativebridge state queries from ARM64 code (#147) --------------------------------------

/// berberis_HandleNoExec.
const NO_EXEC: usize = 0x3555F0;
/// `push rbp / mov rbp, rsp / push r15`.
const NO_EXEC_BYTES: &[u8] = hex!("554889e54157");
/// After patch 7's cave, before .text.
const NATIVE_BRIDGE_CAVE: usize = 0x133140;
/// Linked at `NATIVE_BRIDGE_CAVE`: dlsym@plt 0x45ec20, strcmp@plt 0x45eb00, strrchr@plt 0x45fa30, back
/// to 0x3555f6. Source: `WSA-Next-work\berberis-linker\nativebridge-cave.S`.
const NATIVE_BRIDGE_CAVE_CODE: &[u8] = hex!(
    "4885ff0f84f000000053415441554883ec204889fb31ff488d35e6000000e8bdba32004885c00f84c1000000488bbb"
    "100300004889e6ffd085c00f84ad000000488b442418483b83100300000f859b000000488b3c244885ff0f848e0000"
    "00be2f000000e887c832004885c0747f4889c7488d3593000000e843b9320085c0756c4c8b6424104d85e474624c8d"
    "2d8d00000041807d000074544c89e7498d7501e81bb9320085c0740f49ffc541807d000075f649ffc5ebdaff931003"
    "0000410fb64d0083f90175030fb6c083f904750289c0488903488b83f0000000488983100300004883c420415d415c"
    "5bc34889df4883c420415d415c5b554889e54157e9b2232200646c61646472002f6c69626e61746976656272696467"
    "652e736f00014e61746976654272696467654572726f7200014e6174697665427269646765417661696c61626c6500"
    "014e6174697665427269646765496e697469616c697a656400044e617469766542726964676547657456657273696f"
    "6e0000"
);

fn patch_native_bridge(image: &mut Image) -> Result<()> {
    image.expect(NO_EXEC, NO_EXEC_BYTES, "berberis_HandleNoExec")?;
    let cave_end = NATIVE_BRIDGE_CAVE + NATIVE_BRIDGE_CAVE_CODE.len();
    if NATIVE_BRIDGE_CAVE < AUXV_CAVE + AUXV_CAVE_CODE.len() || cave_end > SEGMENT_VADDR {
        return Err(fail("the libnativebridge cave does not fit before .text"));
    }
    image.expect_zeros(NATIVE_BRIDGE_CAVE, cave_end, "padding before .text")?;
    image.put(NATIVE_BRIDGE_CAVE, NATIVE_BRIDGE_CAVE_CODE)?;
    let jump = jump_over(NO_EXEC, NATIVE_BRIDGE_CAVE, NO_EXEC + NO_EXEC_BYTES.len());
    image.put(NO_EXEC, &jump)
}
