#!/usr/bin/env python3
# WSA-Next © 2026 Marek Wesołowski - wesmar
# Patches Google's ARM64 translator (vendor/ndk_translation/system/lib64/libndk_translation.so,
# berberis from the Android 16 emulator image x86_64-36_r07, see fetch_gms.sh step 4) in place.
# Eight patches, applied in this order:
#
# 1. Translated code that opens the host linker gets its own ARM64 linker (#67).
#
#    In a translated process AT_BASE points at the ARM64 linker (/system/bin/arm64/linker64), and
#    that linker calls itself "/system/bin/linker64" in dl_iterate_phdr, as on a phone. Hooking
#    libraries take the ELF header from memory and the section headers and .symtab from the file
#    /system/bin/linker64, which is the x86_64 linker here: the offsets do not match, ByteHook's
#    init fails with 3 (BYTEHOOK_STATUS_CODE_INITERR_SYM) and Blue Archive exits with
#    System.exit(1). The translator already gives translated code its own /proc/cpuinfo in the
#    same place.
#
#    berberis::OpenatForGuest picks the path it passes to openat() with "test rax, rax / cmovne
#    r12, rax" (rax: a path the translator substitutes, or 0; r12: the guest's path). Those 7 bytes
#    become a jump to code appended after .plt, in the zero padding before the next segment, and
#    the executable LOAD segment grows over it:
#
#        test rax, rax ; jne translated
#        sub rsp, 0x130 ; stat(r12, rsp) ; stat("/system/bin/linker64", rsp + 0x90)
#        both succeeded and st_dev, st_ino equal: r12 = "/system/bin/arm64/linker64"
#        add rsp, 0x130 ; jmp back
#      translated: mov r12, rax ; jmp back
#
#    Any name of the host linker's file matches (the /apex path, the symlink). stat() keeps invalid
#    guest pointers harmless (EFAULT), as the translator's own /proc/cpuinfo check does; only
#    callee-saved registers are live at that point.
#
# 2. Zero-argument JNI calls and CheckMachineIR failures (#29, pull request #61 by zoutao212).
#
#    a. DoTrampoline_JNIEnv_*MethodV builds GuestVAListParams(GuestAddr) (0x351740) before
#       ConvertVAList knows the method's arguments. For a zero-argument method ("()Z") the guest
#       passes a va_list nobody initialised and the constructor's CHECK_LE(__gr_offs, 0) aborts.
#       The constructor now only stores a -1 marker and the pointer; ConvertVAList (0x351390)
#       returns at len == 0 as before and reads the va_list only when len > 0 (cave at 0x351750,
#       in the constructor's old body), with the same checks.
#    b. In two-gear mode berberis::x86_64::GenCode aborts at code_gen.cc:38 when CheckMachineIR
#       fails. Instead GenCode (0x37096e, 0x370aa2) leaves through its epilogue with no code,
#       HeavyOptimizeRegion (0x355fa4) skips CodePool::Add and returns no code (cave 0x3517eb),
#       HandleLiteCounterThresholdReached (0x356407) falls back to the lite translator (cave
#       0x351807) and TranslateRegionAtFirstGear (0x35623f) to the interpreter (cave in GenCode's
#       now dead assert block, 0x370de0).
#
# 3. JavaVM calls with a null JNIEnv** return JNI_ERR, as ART does.
#
#    ART answers AttachCurrentThread, AttachCurrentThreadAsDaemon and GetEnv with JNI_ERR when the
#    JNIEnv** is null. The translator's trampolines call the host JavaVM with a local and then store
#    the guest's JNIEnv through the guest's pointer, so a null one is a SIGSEGV at address 0 (Alipay,
#    DoJavaVMTrampoline_AttachCurrentThread+158 in its HomeGrid thread). Each trampoline's call to
#    std::mutex::lock now goes through a check (0x351821, after the CheckMachineIR caves): with a
#    JNIEnv** (r12) it goes on to the lock; without one it leaves with JNI_ERR in the guest's x0
#    through AttachCurrentThread's epilogue (0x351963, in the padding after it), before the lock and
#    before the host call. The three trampolines have the same frame.
#
# 4. ARM64 signal ucontext carries a full fpsimd_context record (#88).
#
#    berberis::ProcessGuestSignal (0x346550) allocates only 0x1e0 bytes on the stack for the guest's
#    ucontext_t (leaving just 16 zero bytes at uc_mcontext.__reserved) and fills only regs[0..30],
#    sp and pc. A real AArch64 ucontext_t is 0x11d0 bytes, with a 0x210-byte struct fpsimd_context
#    (magic 0x46508001, size 0x210, fpsr, fpcr, vregs[0..31]) at __reserved[0] followed by a zero
#    end record. Mono's GC thread-suspend signal handler asserts fpctx->head.magic == FPSIMD_MAGIC
#    (mono-context.c:539) and aborts (Last War: Survival Game, com.fun.lastwar.gp).
#
#    The stack frame grows by 0x11e0 bytes (sub/add rsp 0x618 -> 0x17f8; CFA is rbp+16 in
#    .eh_frame, so unwinding is unaffected), placing a full 0x11d0-byte ucontext_t at [rbp-0x1820]
#    while every existing local keeps its original rbp offset. Before RunGuestCall a cave in the
#    zero padding between .plt and patch 1 (0x45fe70..0x45ff00, already inside the executable LOAD
#    segment) zeroes the 0x11d0-byte ucontext_t, copies x[0..30], sp and pc, writes the
#    fpsimd_context header, fpsr/fpcr (CPUState +0x100/+0xfc) and v[0..31] (CPUState +0x110..+0x310)
#    and leaves the zero end record after it. After RunGuestCall returns, regs[0..30], sp and pc
#    are read back from [rbp-0x1820], and a second cave inside ProcessGuestSignal's replaced setup
#    block (0x3465ef) also restores v[0..31] when the fpsimd_context header is intact.
#
# 5. The guest's /proc/self/maps shows one linker, the ARM64 one, by the name it has on a phone (#94).
#
#    After patch 1 the guest has one linker in AT_BASE, dl_iterate_phdr and the file
#    /system/bin/linker64, but its /proc/self/maps (emulated in OpenatForGuest, which already turns
#    the x bits of guest and host code around) still lists the host's x86_64 linker as
#    /apex/com.android.runtime/bin/linker64 and the ARM64 one as /system/bin/arm64/linker64. The
#    MSA OAID SDK (libmsaoaidsec.so, in miHoYo's HoYoLAB CN) takes the linker's base from the /apex
#    line, reads solist's offset from /system/bin/linker64 (the ARM64 file) and followed x86_64
#    code as a pointer: SIGSEGV (#94). Without patch 1 the file matched the /apex line by chance,
#    and ByteHook failed instead (#67).
#
#    The emulation adds every line with std::string::append (0x136760): a whole line at 0x443b17,
#    the rest of a line after its address range at 0x4438a6. Both calls go to a cave right after
#    patch 1's (0x45ff9b) that looks at how the text ends: the ARM64 linker's name becomes
#    /apex/com.android.runtime/bin/linker64, the /apex name (now only the host linker's) becomes
#    "[anon:host linker]", anything else is added as it was. The names are [length][text] records
#    in the zero padding after the read-only segment (0x131720), which grows over them; the
#    executable segment grows over the cave.
#
# 6. A guest call that returns with another stack pointer goes on with the one it was called with (#99).
#
#    berberis::ExecuteGuestCall (0x355490) remembers the guest's sp before it runs guest code and
#    compares it afterwards. A different sp that belongs to an outer guest call is a longjmp out of
#    this one and is handled; any other value aborts the process ("Guest call didn't restore sp").
#    Soul Knight Prequel starts a thread whose function returns with sp 16 bytes lower and every
#    register cleared; on an ARM64 CPU the thread simply ends. The search for the outer call is
#    rewritten in place (0x35555b, 61 bytes) with rdx as the cursor, so rbx keeps the ThreadState:
#    found -> rbx = that call, on to the longjmp path (0x35559d) as before; not found -> the guest's
#    sp (ThreadState + 0x108) gets the value from before the call, and the function returns
#    normally (0x355520). The call to __stack_chk_fail at 0x355598 stays where it is.
#
# 7. The guest's /proc/self/auxv holds the ARM64 values getauxval gives it (D#117).
#
#    The kernel's /proc/self/auxv is the host's: AT_HWCAP 0x1f8bfbff is x86 CPUID bits, and read
#    as ARM64 bits it claims HWCAP_CPUID (bit 11), SHA512, SB and more. Go libraries loaded by
#    Android read that file (runtime sysargs, golang.org/x/sys/cpu), then run "mrs MIDR_EL1",
#    which the translator does not emulate: SIGILL. getauxval in translated code already gives
#    AT_HWCAP 0x19b. The jump at 0x4433aa now goes to a cave in the zero padding before .text
#    (0x133000; the executable segment starts there instead of 0x134000, file offset = vaddr),
#    which does what patch 1's cave did and then, for a path under /proc/ that names the same
#    file as /proc/self/auxv (stat: st_dev, st_ino), opens /system/etc/auxv.arm64 instead
#    (device/wsa/wsa_x86_64/ndk_translation/auxv.arm64). Patch 1's cave stays, unused.
#    Another process's auxv is not this process's file and is left alone.
#
# 8. ARM64 code that calls libnativebridge's state queries gets the host's answer (#147).
#
#    Anti-fraud SDKs (Shumei's libsmsdk.so in WePlay) find libnativebridge.so in /proc/self/maps,
#    look its exports up in the file and call them from ARM64 code. On an ARM64 phone the library
#    is ARM64 and the call works; here it is the host's x86_64 library, the guest pc lands in code
#    that is not guest code, and berberis_HandleNoExec (0x3555f0) raises SIGSEGV: WePlay closes two
#    seconds after it starts. HandleNoExec's first 6 bytes (push rbp / mov rbp, rsp / push r15)
#    become a jump to a cave right after patch 7's (0x133140), which asks dladdr (found with
#    dlsym(RTLD_DEFAULT, "dladdr"), it is not in the PLT) what the guest pc is. When it is exactly
#    NativeBridgeError, NativeBridgeAvailable, NativeBridgeInitialized or NativeBridgeGetVersion of
#    a library named libnativebridge.so, the host function runs, its result goes to x0
#    (zero-extended) and the guest goes on at lr. These four take no arguments and only read
#    libnativebridge's own state; the app gets the true answer, nothing is hidden.
#    NativeBridgeGetError stays out: it calls into the bridge's guest loader. Every other address
#    gets SIGSEGV as before, and only addresses that got it before reach the cave.
#
# Usage: patch-ndk-translation.py <libndk_translation.so>
#   a translator with some of the patches (the original, or one from an older build) gets the ones
#   it is missing, a fully patched one is left as it is, anything else is an error
import hashlib
import struct
import sys

# SHA-256 prefixes: x86_64-36_r07's libndk_translation.so, then after each patch.
ORIGINAL = "fbadc774c989534a"
LINKER_ONLY = "72428dccf2d5be15"     # patch 1 (WSA-Next 0.2.4 / 15.0.20261205.3)
LINKER_VA_LIST = "f9649e9d2aef4093"  # patches 1 and 2
LINKER_VA_JVM = "40d2fd13d789405c"   # patches 1 to 3 (WSA-Next 0.2.5 - 0.2.7)
LINKER_VA_JVM_FPSIMD = "88c80ab1b4e1e74f"  # patches 1 to 4 (WSA-Next 0.2.8 - 0.2.9)
LINKER_VA_JVM_FPSIMD_MAPS = "e242aabd1dcba947"  # patches 1 to 5 (WSA-Next 0.3.0 - 0.3.2)
LINKER_VA_JVM_FPSIMD_MAPS_SP = "8e2801e2dbe6c6ab"  # patches 1 to 6 (WSA-Next 0.3.3)
LINKER_VA_JVM_FPSIMD_MAPS_SP_AUXV = "ed4d39f6b6351ed5"  # patches 1 to 7 (WSA-Next 0.3.4 - 0.3.5)
PATCHED = "eace4fb10bbd804f"         # all eight


def rel32(at, target):
    return struct.pack("<i", target - (at + 5))


def rel32_next(next_ip, target):
    return struct.pack("<i", target - next_ip)


def rel8(next_ip, target):
    d = target - next_ip
    if not -128 <= d <= 127:
        sys.exit(f"rel8 out of range: {d}")
    return bytes([d & 0xFF])


def expect(data, off, blob, what):
    if bytes(data[off:off + len(blob)]) != blob:
        sys.exit(f"unexpected code for {what} at 0x{off:x}")


# --- 1. Host linker -> ARM64 linker (#67) --------------------------------------------------------
SITE = 0x4433AA                 # test rax,rax / cmovne r12,rax in OpenatForGuest
SITE_BYTES = bytes.fromhex("4885c04c0f45e0")
CAVE = 0x45FF00                 # after .plt; the executable segment ends at 0x45fe70
SEGMENT_VADDR, SEGMENT_SIZE = 0x134000, 0x32BE70
SEGMENT_LIMIT = 0x460000        # the next LOAD segment
# Linked at CAVE: stat@plt 0x45f580, back to 0x4433b1, then the two paths.
CAVE_CODE = bytes.fromhex(
    "4885c0755e4881ec300100004c89e74889e6e869f6ffff85c0753c488d3d49000000488db42490000000e851f6"
    "ffff85c07524488b0424483b8424900000007516488b442408483b84249800000075074c8d25290000004881c4"
    "30010000e94e34feff4989c4e94634feff2f73797374656d2f62696e2f6c696e6b65723634002f73797374656d"
    "2f62696e2f61726d36342f6c696e6b6572363400")


def patch_linker(data):
    if data[SITE:SITE + len(SITE_BYTES)] != SITE_BYTES:
        sys.exit("unexpected code at the OpenatForGuest site")
    if data[CAVE:CAVE + len(CAVE_CODE)] != bytes(len(CAVE_CODE)) or CAVE + len(CAVE_CODE) > SEGMENT_LIMIT:
        sys.exit("no free padding for the cave after the executable segment")
    data[CAVE:CAVE + len(CAVE_CODE)] = CAVE_CODE
    data[SITE:SITE + len(SITE_BYTES)] = b"\xe9" + rel32(SITE, CAVE) + b"\x90\x90"
    resize_load(data, 5, SEGMENT_VADDR, SEGMENT_VADDR + SEGMENT_SIZE, CAVE + len(CAVE_CODE))


def resize_load(data, flags, vaddr, old_end, new_end):
    """Grows the LOAD segment with these flags at vaddr from old_end to new_end."""
    phoff = struct.unpack_from("<Q", data, 0x20)[0]
    phentsize, phnum = struct.unpack_from("<HH", data, 0x36)
    for i in range(phnum):
        off = phoff + i * phentsize
        p_type, p_flags = struct.unpack_from("<II", data, off)
        p_vaddr = struct.unpack_from("<Q", data, off + 0x10)[0]
        p_filesz, p_memsz = struct.unpack_from("<QQ", data, off + 0x20)
        if p_type == 1 and p_flags == flags and p_vaddr == vaddr:
            if p_filesz != old_end - vaddr or p_memsz != old_end - vaddr:
                sys.exit(f"unexpected size of the LOAD segment at 0x{vaddr:x}")
            struct.pack_into("<QQ", data, off + 0x20, new_end - vaddr, new_end - vaddr)
            return
    sys.exit(f"LOAD segment at 0x{vaddr:x} not found")


# --- 2. Zero-argument JNI va_list, CheckMachineIR fallback (#29, zoutao212) ----------------------
CONVERT_LEN_GT0 = 0x351450      # ConvertVAList, len > 0: andl $0x7fffffff, %r14d
CONVERT_RESUME = 0x351457
CTOR = 0x351740                 # GuestVAListParams(GuestAddr)
VA_CAVE, VA_CAVE_END = 0x351750, 0x351830
LOG_ASSERT_PLT = 0x45CDB0       # __android_log_assert@plt
STR_TAG, STR_FILE = 0xA7867, 0xABB7A
STR_CHK_GR_AL, STR_CHK_GR_MSG = 0xB3E92, 0xACFC6
GENCODE_CHK1_JNE, GENCODE_CHK2_JNE = 0x37096E, 0x370AA2
GENCODE_EPILOGUE, GENCODE_DEAD_ASSERT = 0x370D9B, 0x370DE0
HEAVY_CALL_CODEPOOL, HEAVY_AFTER_CALL, HEAVY_PACK_RESULT = 0x355FA4, 0x355FA9, 0x355FD2
GET_CODEPOOL_PLT = 0x45EDD0
FIRSTGEAR_CALL_HEAVY, FIRSTGEAR_SET_TRANS, FIRSTGEAR_INTERPRET = 0x35623F, 0x35624B, 0x35618C
GEARUP_AFTER_HEAVY, GEARUP_SET_TRANS, GEARUP_TRY_LITE = 0x356407, 0x356427, 0x356326


def patch_va_list_and_gencode(data):
    expect(data, CONVERT_LEN_GT0, bytes.fromhex("4181e6ffffff7f"), "ConvertVAList len > 0")
    expect(data, CONVERT_RESUME, bytes.fromhex("488b4320"), "ConvertVAList resume")
    expect(data, CTOR, bytes.fromhex("554889e58b4e18"), "GuestVAListParams constructor")
    expect(data, 0x351824, bytes.fromhex("e887b51000"), "end of the constructor's assert")

    # The constructor: mark "not read yet" (gr_offs = -1) and keep the guest's va_list pointer.
    stub = bytes.fromhex("c707ffffffff" "48897710" "c3")  # movl $-1,(%rdi); movq %rsi,0x10(%rdi); ret
    data[CTOR:VA_CAVE] = stub + b"\xcc" * (VA_CAVE - CTOR - len(stub))
    data[CONVERT_LEN_GT0:CONVERT_RESUME] = b"\xe9" + rel32(CONVERT_LEN_GT0, VA_CAVE) + b"\x90\x90"

    cave = bytearray()
    fix = {}

    def emit(hex_str, label=None):
        if label:
            fix[label] = len(cave)
        cave.extend(bytes.fromhex(hex_str))

    # ConvertVAList with len > 0: read the va_list now, with the constructor's checks.
    emit("4181e6ffffff7f")            # andl $0x7fffffff, %r14d (the instruction replaced)
    emit("833bff")                    # cmpl $-1, (%rbx)
    emit("0f8500000000", "jne")       # jne CONVERT_RESUME (read already)
    emit("488b7310")                  # movq 0x10(%rbx), %rsi
    emit("8b4e18")                    # movl 0x18(%rsi), %ecx (__gr_offs)
    emit("85c9")                      # testl %ecx, %ecx
    emit("7f00", "jg1")               # jg assert
    emit("f7d9")                      # negl %ecx
    emit("f6c107")                    # testb $7, %cl
    emit("7500", "jne1")              # jne assert
    emit("8b461c")                    # movl 0x1c(%rsi), %eax (__vr_offs)
    emit("85c0")                      # testl %eax, %eax
    emit("7f00", "jg2")               # jg assert
    emit("f7d8")                      # negl %eax
    emit("a80f")                      # testb $0xf, %al
    emit("7500", "jne2")              # jne assert
    emit("c1e903")                    # shrl $3, %ecx
    emit("ba08000000")                # movl $8, %edx
    emit("41b808000000")              # movl $8, %r8d
    emit("4129c8")                    # subl %ecx, %r8d
    emit("c1e804")                    # shrl $4, %eax
    emit("29c2")                      # subl %eax, %edx
    emit("448903")                    # movl %r8d, (%rbx)
    emit("895304")                    # movl %edx, 0x4(%rbx)
    emit("c7430800000000")            # movl $0, 0x8(%rbx)
    emit("488b4608")                  # movq 0x8(%rsi), %rax (__gr_top)
    emit("4883c0c0")                  # addq $-0x40, %rax
    emit("48894310")                  # movq %rax, 0x10(%rbx)
    emit("488b4610")                  # movq 0x10(%rsi), %rax (__vr_top)
    emit("4883c080")                  # addq $-0x80, %rax
    emit("48894318")                  # movq %rax, 0x18(%rbx)
    emit("488b06")                    # movq (%rsi), %rax (__stack)
    emit("48894320")                  # movq %rax, 0x20(%rbx)
    emit("e900000000", "back")        # jmp CONVERT_RESUME
    emit("488d3d00000000", "rdi")     # leaq STR_CHK_GR_AL(%rip), %rdi
    emit("488d3500000000", "rsi")     # leaq STR_TAG(%rip), %rsi
    emit("488d1500000000", "rdx")     # leaq STR_FILE(%rip), %rdx
    emit("488d0d00000000", "rcx")     # leaq STR_CHK_GR_MSG(%rip), %rcx
    emit("31c0")                      # xorl %eax, %eax
    emit("e800000000", "assert")      # callq __android_log_assert@plt
    emit("0f0b")                      # ud2

    def at(label):
        return VA_CAVE + fix[label]

    assert_addr = at("rdi")
    cave[fix["jne"] + 2:fix["jne"] + 6] = rel32_next(at("jne") + 6, CONVERT_RESUME)
    for j in ("jg1", "jne1", "jg2", "jne2"):
        cave[fix[j] + 1:fix[j] + 2] = rel8(at(j) + 2, assert_addr)
    cave[fix["back"] + 1:fix["back"] + 5] = rel32(at("back"), CONVERT_RESUME)
    for reg, target in (("rdi", STR_CHK_GR_AL), ("rsi", STR_TAG), ("rdx", STR_FILE), ("rcx", STR_CHK_GR_MSG)):
        cave[fix[reg] + 3:fix[reg] + 7] = rel32_next(at(reg) + 7, target)
    cave[fix["assert"] + 1:fix["assert"] + 5] = rel32(at("assert"), LOG_ASSERT_PLT)
    if VA_CAVE + len(cave) != 0x3517EB:
        sys.exit("va_list cave has an unexpected size")

    # HeavyOptimizeRegion: no machine code -> skip CodePool::Add, return no host code.
    cave1 = VA_CAVE + len(cave)
    emit("488b4590")                  # movq -0x70(%rbp), %rax
    emit("483b4588")                  # cmpq -0x78(%rbp), %rax
    emit("7508")                      # jne +8
    emit("4531e4")                    # xorl %r12d, %r12d
    emit("e900000000", "pack")        # jmp HEAVY_PACK_RESULT
    emit("e800000000", "pool")        # callq GetDefaultCodePool@plt
    emit("e900000000", "after")       # jmp HEAVY_AFTER_CALL
    cave[fix["pack"] + 1:fix["pack"] + 5] = rel32(at("pack"), HEAVY_PACK_RESULT)
    cave[fix["pool"] + 1:fix["pool"] + 5] = rel32(at("pool"), GET_CODEPOOL_PLT)
    cave[fix["after"] + 1:fix["after"] + 5] = rel32(at("after"), HEAVY_AFTER_CALL)

    # HandleLiteCounterThresholdReached: no host code -> the lite translator.
    cave2 = VA_CAVE + len(cave)
    emit("4c8b4d98")                  # movq -0x68(%rbp), %r9
    emit("4d85c9")                    # testq %r9, %r9
    emit("0f8400000000", "lite")      # je GEARUP_TRY_LITE
    emit("488b4da0")                  # movq -0x60(%rbp), %rcx
    emit("448b45a8")                  # movl -0x58(%rbp), %r8d
    emit("e900000000", "gearup")      # jmp GEARUP_SET_TRANS
    cave[fix["lite"] + 2:fix["lite"] + 6] = rel32_next(at("lite") + 6, GEARUP_TRY_LITE)
    cave[fix["gearup"] + 1:fix["gearup"] + 5] = rel32(at("gearup"), GEARUP_SET_TRANS)
    if (cave1, cave2) != (0x3517EB, 0x351807) or VA_CAVE + len(cave) > VA_CAVE_END:
        sys.exit("CheckMachineIR caves have an unexpected layout")
    data[VA_CAVE:VA_CAVE_END] = cave + b"\xcc" * (VA_CAVE_END - VA_CAVE - len(cave))

    # GenCode: CheckMachineIR failed -> the epilogue, with no machine code.
    expect(data, GENCODE_CHK1_JNE, bytes.fromhex("0f856c040000"), "GenCode check 1")
    expect(data, GENCODE_CHK2_JNE, bytes.fromhex("0f8557030000"), "GenCode check 2")
    for site in (GENCODE_CHK1_JNE, GENCODE_CHK2_JNE):
        data[site:site + 6] = b"\x0f\x85" + rel32_next(site + 6, GENCODE_EPILOGUE)

    expect(data, HEAVY_CALL_CODEPOOL, b"\xe8" + rel32(HEAVY_CALL_CODEPOOL, GET_CODEPOOL_PLT), "HeavyOptimizeRegion")
    data[HEAVY_CALL_CODEPOOL:HEAVY_CALL_CODEPOOL + 5] = b"\xe9" + rel32(HEAVY_CALL_CODEPOOL, cave1)

    expect(data, GEARUP_AFTER_HEAVY, bytes.fromhex("4c8b4d98488b4da0448b45a8eb12"), "HandleLiteCounterThresholdReached")
    data[GEARUP_AFTER_HEAVY:GEARUP_AFTER_HEAVY + 14] = b"\xe9" + rel32(GEARUP_AFTER_HEAVY, cave2) + b"\x90" * 9

    # TranslateRegionAtFirstGear: no host code -> the interpreter (cave in the dead assert block).
    expect(data, GENCODE_DEAD_ASSERT, bytes.fromhex("4889dfe868e20e00"), "GenCode's assert block")
    cave3 = bytearray(bytes.fromhex("4c8b4dc04d85c9"))  # movq -0x40(%rbp), %r9; testq %r9, %r9
    cave3 += b"\x0f\x84" + rel32_next(GENCODE_DEAD_ASSERT + len(cave3) + 6, FIRSTGEAR_INTERPRET)
    cave3 += bytes.fromhex("488b4dc8448b45d0")  # movq -0x38(%rbp), %rcx; movl -0x30(%rbp), %r8d
    cave3 += b"\xe9" + rel32(GENCODE_DEAD_ASSERT + len(cave3), FIRSTGEAR_SET_TRANS)
    data[GENCODE_DEAD_ASSERT:GENCODE_DEAD_ASSERT + len(cave3)] = cave3

    expect(data, FIRSTGEAR_CALL_HEAVY, bytes.fromhex("4c8b4dc0488b4dc8448b45d0"), "TranslateRegionAtFirstGear")
    data[FIRSTGEAR_CALL_HEAVY:FIRSTGEAR_CALL_HEAVY + 12] = b"\xe9" + rel32(FIRSTGEAR_CALL_HEAVY, GENCODE_DEAD_ASSERT) + b"\x90" * 7


# --- 3. Null JNIEnv** -> JNI_ERR ------------------------------------------------------------------
JVM_TRAMPOLINES = (0x3518A0, 0x3519E0, 0x351AB0)  # DoJavaVMTrampoline_AttachCurrentThread, _GetEnv,
                                                  # _AttachCurrentThreadAsDaemon
JVM_PROLOGUE = bytes.fromhex("554889e5415741564154534883ec104889f3")  # frame and rbx = guest state
JVM_LOAD_P_ENV, JVM_LOCK_CALL = 0x22, 0x31  # movq 0x8(%rsi), %r12 (x1); callq std::mutex::lock
MUTEX_LOCK_PLT = 0x45CE00
JVM_EPILOGUE = 0x351942         # AttachCurrentThread's stack check, pops and ret
JVM_CHECK, JVM_CHECK_END = 0x351821, 0x351830
JVM_ERR, JVM_ERR_END = 0x351963, 0x351970


def patch_null_env(data):
    for f in JVM_TRAMPOLINES:
        expect(data, f, JVM_PROLOGUE, f"JavaVM trampoline 0x{f:x}")
        expect(data, f + JVM_LOAD_P_ENV, bytes.fromhex("4c8b6608"), f"JNIEnv** load at 0x{f:x}")
        expect(data, f + JVM_LOCK_CALL, b"\xe8" + rel32(f + JVM_LOCK_CALL, MUTEX_LOCK_PLT), f"lock call at 0x{f:x}")
    expect(data, JVM_EPILOGUE, bytes.fromhex("64488b042528000000483b45d8750d4883c4105b415c415e415f5dc3"),
           "AttachCurrentThread's epilogue")
    expect(data, JVM_CHECK, b"\xcc" * (JVM_CHECK_END - JVM_CHECK), "padding after the CheckMachineIR caves")
    expect(data, JVM_ERR, b"\xcc" * (JVM_ERR_END - JVM_ERR), "padding after AttachCurrentThread")

    check = bytes.fromhex("4d85e4")                                        # testq %r12, %r12
    check += b"\x0f\x85" + rel32_next(JVM_CHECK + len(check) + 6, MUTEX_LOCK_PLT)  # jne std::mutex::lock
    check += b"\xe9" + rel32(JVM_CHECK + len(check), JVM_ERR)              # jmp JNI_ERR
    err = bytes.fromhex("58" "c703ffffffff")    # popq %rax (our return address); movl $-1, (%rbx)
    err += b"\xeb" + rel8(JVM_ERR + len(err) + 2, JVM_EPILOGUE)            # jmp the epilogue
    if JVM_CHECK + len(check) > JVM_CHECK_END or JVM_ERR + len(err) > JVM_ERR_END:
        sys.exit("JNIEnv** check does not fit")
    data[JVM_CHECK:JVM_CHECK + len(check)] = check
    data[JVM_ERR:JVM_ERR + len(err)] = err
    for f in JVM_TRAMPOLINES:
        call = f + JVM_LOCK_CALL
        data[call:call + 5] = b"\xe8" + rel32(call, JVM_CHECK)


# --- 4. ARM64 signal ucontext fpsimd_context (#88) -----------------------------------------------
MEMCPY_PLT, MEMSET_PLT = 0x45FE20, 0x45FE30
SIG_SUB_RSP, SIG_ADD_RSP = 0x34655D, 0x3467B4   # sub/add $0x618, %rsp -> $0x17f8 (+0x11e0)
SIG_FILL_START, SIG_FILL_END = 0x3465E8, 0x34662B  # old ucontext memset + regs/sp/pc setup
SIG_ARG_UCTX = 0x346707                         # leaq -0x540(%rbp), %rsi -> -0x1820(%rbp)
SIG_RESTORE_REGS = 0x346754                     # leaq -0x488(%rbp), %rsi -> -0x1768(%rbp)
SIG_RESTORE_SP = 0x346760                       # movq -0x390(%rbp), %rax -> -0x1670(%rbp)
SIG_RESTORE_PC, SIG_RESTORE_END = 0x34676E, 0x34677C  # old pc restore -> call restore cave
FPSIMD_FILL_CAVE, FPSIMD_FILL_END = 0x45FE70, 0x45FF00  # zero padding between .plt and patch 1
FPSIMD_RESTORE_CAVE = 0x3465EF                  # inside ProcessGuestSignal's replaced setup block


def patch_signal_fpsimd(data):
    expect(data, SIG_SUB_RSP, bytes.fromhex("4881ec18060000"), "ProcessGuestSignal sub rsp")
    expect(data, SIG_ADD_RSP, bytes.fromhex("4881c418060000"), "ProcessGuestSignal add rsp")
    expect(data, SIG_FILL_START, bytes.fromhex("488dbdc0faffffbae001000031f6e835981100"),
           "ProcessGuestSignal ucontext setup")
    expect(data, SIG_ARG_UCTX, bytes.fromhex("488db5c0faffff"), "ProcessGuestSignal ucontext arg")
    expect(data, SIG_RESTORE_REGS, bytes.fromhex("488db578fbffff"), "ProcessGuestSignal restore regs")
    expect(data, SIG_RESTORE_SP, bytes.fromhex("488b8570fcffff"), "ProcessGuestSignal restore sp")
    expect(data, SIG_RESTORE_PC, bytes.fromhex("488b8578fcffff49898610030000"),
           "ProcessGuestSignal restore pc")
    expect(data, FPSIMD_FILL_CAVE, bytes(FPSIMD_FILL_END - FPSIMD_FILL_CAVE),
           "padding after .plt for fpsimd_context")

    # Cave 1 (0x45fe70): zero full 0x11d0-byte ucontext_t at [rbp-0x1820], copy x[0..30]/sp/pc,
    # write fpsimd_context header + fpsr/fpcr + v[0..31] (tail-calls memcpy@plt).
    fill = bytearray()

    def emit(hex_str):
        fill.extend(bytes.fromhex(hex_str))

    emit("53")                              # pushq %rbx (16-byte aligns %rsp for PLT calls)
    emit("488d9de0e7ffff")                  # leaq -0x1820(%rbp), %rbx (&ucontext)
    emit("4889df")                          # movq %rbx, %rdi
    emit("31f6")                            # xorl %esi, %esi
    emit("bad0110000")                      # movl $0x11d0, %edx (sizeof(ucontext_t))
    fill += b"\xe8" + rel32(FPSIMD_FILL_CAVE + len(fill), MEMSET_PLT)
    emit("488dbbb8000000")                  # leaq 0xb8(%rbx), %rdi (uc_mcontext.regs)
    emit("4c89f6")                          # movq %r14, %rsi (CPUState::x[0..30])
    emit("baf8000000")                      # movl $0xf8, %edx
    fill += b"\xe8" + rel32(FPSIMD_FILL_CAVE + len(fill), MEMCPY_PLT)
    emit("498b8608010000")                  # movq 0x108(%r14), %rax (sp)
    emit("488983b0010000")                  # movq %rax, 0x1b0(%rbx)
    emit("498b8610030000")                  # movq 0x310(%r14), %rax (pc)
    emit("488983b8010000")                  # movq %rax, 0x1b8(%rbx)
    emit("48b80180504610020000")            # movabsq $0x0000021046508001, %rax (FPSIMD_MAGIC, 0x210)
    emit("488983d0010000")                  # movq %rax, 0x1d0(%rbx) (fpsimd_context.head)
    emit("498b86fc000000")                  # movq 0xfc(%r14), %rax (low=fpcr, high=fpsr)
    emit("48c1c820")                        # rorq $32, %rax (low=fpsr, high=fpcr)
    emit("488983d8010000")                  # movq %rax, 0x1d8(%rbx) (fpsimd_context.fpsr, fpcr)
    emit("488dbbe0010000")                  # leaq 0x1e0(%rbx), %rdi (fpsimd_context.vregs)
    emit("498db610010000")                  # leaq 0x110(%r14), %rsi (CPUState::v[0..31])
    emit("ba00020000")                      # movl $0x200, %edx
    emit("5b")                              # popq %rbx
    fill += b"\xe9" + rel32(FPSIMD_FILL_CAVE + len(fill), MEMCPY_PLT)
    if FPSIMD_FILL_CAVE + len(fill) > FPSIMD_FILL_END:
        sys.exit("fpsimd_context fill cave does not fit")

    # Cave 2 (0x3465ef): restore pc and, if the fpsimd_context header is intact, v[0..31].
    restore = bytearray()
    restore += bytes.fromhex("488b8598e9ffff")        # movq -0x1668(%rbp), %rax (pc)
    restore += bytes.fromhex("49898610030000")        # movq %rax, 0x310(%r14)
    restore += bytes.fromhex("48b80180504610020000")  # movabsq $0x0000021046508001, %rax
    restore += bytes.fromhex("483985b0e9ffff")        # cmpq %rax, -0x1650(%rbp)
    jne = len(restore)
    restore += bytes.fromhex("7500")                  # jne .done
    restore += bytes.fromhex("498dbe10010000")        # leaq 0x110(%r14), %rdi (CPUState::v[0..31])
    restore += bytes.fromhex("488db5c0e9ffff")        # leaq -0x1640(%rbp), %rsi (fpsimd_context.vregs)
    restore += bytes.fromhex("ba00020000")            # movl $0x200, %edx
    restore += b"\xe9" + rel32(FPSIMD_RESTORE_CAVE + len(restore), MEMCPY_PLT)
    done = len(restore)
    restore += bytes.fromhex("c3")                    # .done: ret
    restore[jne + 1:jne + 2] = rel8(FPSIMD_RESTORE_CAVE + jne + 2, FPSIMD_RESTORE_CAVE + done)
    if FPSIMD_RESTORE_CAVE + len(restore) > SIG_FILL_END:
        sys.exit("fpsimd_context restore cave does not fit")

    data[FPSIMD_FILL_CAVE:FPSIMD_FILL_CAVE + len(fill)] = fill
    data[SIG_SUB_RSP:SIG_SUB_RSP + 7] = bytes.fromhex("4881ecf8170000")
    data[SIG_ADD_RSP:SIG_ADD_RSP + 7] = bytes.fromhex("4881c4f8170000")

    head = b"\xe8" + rel32(SIG_FILL_START, FPSIMD_FILL_CAVE)
    head += b"\xeb" + rel8(SIG_FILL_START + 7, SIG_FILL_END)
    if SIG_FILL_START + len(head) != FPSIMD_RESTORE_CAVE:
        sys.exit("fpsimd_context setup header has an unexpected size")
    block = head + restore + b"\xcc" * (SIG_FILL_END - SIG_FILL_START - len(head) - len(restore))
    data[SIG_FILL_START:SIG_FILL_END] = block

    data[SIG_ARG_UCTX:SIG_ARG_UCTX + 7] = bytes.fromhex("488db5e0e7ffff")
    data[SIG_RESTORE_REGS:SIG_RESTORE_REGS + 7] = bytes.fromhex("488db598e8ffff")
    data[SIG_RESTORE_SP:SIG_RESTORE_SP + 7] = bytes.fromhex("488b8590e9ffff")
    call_restore = b"\xe8" + rel32(SIG_RESTORE_PC, FPSIMD_RESTORE_CAVE)
    data[SIG_RESTORE_PC:SIG_RESTORE_END] = call_restore + b"\x90" * (SIG_RESTORE_END - SIG_RESTORE_PC - len(call_restore))


# --- 5. One linker in the guest's /proc/self/maps (#94) -------------------------------------------
APPEND = 0x136760                               # std::string::append(const char*, size_t)
MAPS_APPEND_CALLS = (0x443B17, 0x4438A6)        # a whole maps line; the rest after the range
RO_VADDR, RO_END = 0x0, 0x131714                # the read-only LOAD segment
RECORDS = 0x131720                              # in the zero padding before the executable one
NAME_RECORDS = b"".join(bytes([len(name)]) + name for name in (
    b"/system/bin/arm64/linker64", b"/apex/com.android.runtime/bin/linker64", b"[anon:host linker]"))
MAPS_CAVE = CAVE + len(CAVE_CODE)               # 0x45ff9b, right after patch 1's cave
# Linked at MAPS_CAVE with records = RECORDS. Source: WSA-Next-work\berberis-linker\maps-cave.S.
MAPS_CAVE_CODE = bytes.fromhex(
    "4c8d057e17cdff4989fa4989f3410fb6084839ca720f498d7801498d34134829cef3a6741a410fb6084d8d4408"
    "014180381275d94c89d74c89dee98667cdff410fb6084829ca415257574c89d74c89dee87067cdff585e5f0fb6"
    "1648ffc6e96267cdff")


def patch_maps_linker(data):
    for site in MAPS_APPEND_CALLS:
        expect(data, site, b"\xe8" + rel32(site, APPEND), "maps emulation append")
    expect(data, RO_END, bytes(RECORDS + len(NAME_RECORDS) - RO_END), "padding after the read-only segment")
    if RECORDS + len(NAME_RECORDS) > SEGMENT_VADDR:
        sys.exit("the name records do not fit before the executable segment")
    expect(data, MAPS_CAVE, bytes(len(MAPS_CAVE_CODE)), "padding after patch 1's cave")
    if MAPS_CAVE + len(MAPS_CAVE_CODE) > SEGMENT_LIMIT:
        sys.exit("the maps cave does not fit before the next segment")
    data[RECORDS:RECORDS + len(NAME_RECORDS)] = NAME_RECORDS
    data[MAPS_CAVE:MAPS_CAVE + len(MAPS_CAVE_CODE)] = MAPS_CAVE_CODE
    for site in MAPS_APPEND_CALLS:
        data[site:site + 5] = b"\xe8" + rel32(site, MAPS_CAVE)
    resize_load(data, 4, RO_VADDR, RO_END, RECORDS + len(NAME_RECORDS))
    resize_load(data, 5, SEGMENT_VADDR, MAPS_CAVE, MAPS_CAVE + len(MAPS_CAVE_CODE))


# --- 6. A guest call that changed sp goes on with the sp it was called with (#99) ----------------
SP_CHECK, SP_CHECK_END = 0x35555B, 0x355598     # up to the __stack_chk_fail call, which stays
SP_CHECK_ORIGINAL = bytes.fromhex(
    "4885c07421" "4889c3" "666666662e0f1f840000000000" "4c394308" "7427" "488b03" "4889c3" "4885c0"
    "75ef" "488d35df22d5ff" "488d156ba4d5ff" "31c0" "89c7" "e818781000")
SP_CHECK_CODE = bytes.fromhex(
    "4889c2"            # mov rdx, rax              ; the outer guest call, or 0
    "4885d2"            # loop: test rdx, rdx
    "7410"              # je not_found
    "4c394208"          # cmp [rdx+8], r8           ; its sp is the guest's sp now?
    "7405"              # je found
    "488b12"            # mov rdx, [rdx]            ; the next outer one
    "ebf0"              # jmp loop
    "4889d3"            # found: mov rbx, rdx
    "eb2a"              # jmp 0x35559d              ; siglongjmp to it, as before
    "48898b08010000"    # not_found: mov [rbx+0x108], rcx  ; the sp from before the call
    "eba4")             # jmp 0x355520              ; stack check and return


def patch_guest_sp(data):
    expect(data, SP_CHECK, SP_CHECK_ORIGINAL, "ExecuteGuestCall's sp check")
    if len(SP_CHECK_ORIGINAL) != SP_CHECK_END - SP_CHECK or len(SP_CHECK_CODE) > len(SP_CHECK_ORIGINAL):
        sys.exit("the sp check replacement has an unexpected size")
    data[SP_CHECK:SP_CHECK_END] = SP_CHECK_CODE + b"\xcc" * (len(SP_CHECK_ORIGINAL) - len(SP_CHECK_CODE))


# --- 7. The guest's /proc/self/auxv: ARM64 values (D#117) ---------------------------------------
AUXV_CAVE = 0x133000            # zero padding before .text; the executable segment starts here now
# Linked at AUXV_CAVE: patch 1's cave plus the auxv check, stat@plt 0x45f580, back to 0x4433b1.
# Source: WSA-Next-work\berberis-linker\auxv-cave.S.
AUXV_CAVE_CODE = bytes.fromhex(
    "4885c00f85bc0000004881ec300100004c89e74889e6e865c5320085c00f8596000000488d3da3000000488db424"
    "90000000e849c5320085c07526488b0424483b8424900000007518488b442408483b84249800000075094c8d2583"
    "000000eb58488d35950000004c89e78a0684c0740c3a07754448ffc648ffc7ebee488d3d80000000488db4249000"
    "0000e8efc4320085c07524488b0424483b8424900000007516488b442408483b84249800000075074c8d255b0000"
    "004881c430010000e9ec0231004989c4e9e40231002f73797374656d2f62696e2f6c696e6b65723634002f737973"
    "74656d2f62696e2f61726d36342f6c696e6b65723634002f70726f632f002f70726f632f73656c662f6175787600"
    "2f73797374656d2f6574632f617578762e61726d363400")


def move_load_start(data, flags, old_vaddr, new_vaddr):
    """Starts the LOAD segment with these flags at old_vaddr earlier, at new_vaddr (offset = vaddr)."""
    phoff = struct.unpack_from("<Q", data, 0x20)[0]
    phentsize, phnum = struct.unpack_from("<HH", data, 0x36)
    for i in range(phnum):
        off = phoff + i * phentsize
        p_type, p_flags, p_offset, p_vaddr, p_paddr, p_filesz, p_memsz, p_align = struct.unpack_from("<IIQQQQQQ", data, off)
        if p_type == 1 and p_flags == flags and p_vaddr == old_vaddr:
            if p_offset != old_vaddr or (new_vaddr - p_offset) % 0x1000 or old_vaddr - new_vaddr >= p_align:
                sys.exit(f"the LOAD segment at 0x{old_vaddr:x} cannot start at 0x{new_vaddr:x}")
            grow = old_vaddr - new_vaddr
            struct.pack_into("<QQQQQ", data, off + 8, new_vaddr, new_vaddr, new_vaddr, p_filesz + grow, p_memsz + grow)
            return
    sys.exit(f"LOAD segment at 0x{old_vaddr:x} not found")


def patch_auxv(data):
    expect(data, SITE, b"\xe9" + rel32(SITE, CAVE) + b"\x90\x90", "patch 1's jump in OpenatForGuest")
    if AUXV_CAVE + len(AUXV_CAVE_CODE) > SEGMENT_VADDR:
        sys.exit("the auxv cave does not fit before .text")
    expect(data, RECORDS + len(NAME_RECORDS), bytes(SEGMENT_VADDR - RECORDS - len(NAME_RECORDS)),
           "padding between the read-only and the executable segment")
    data[AUXV_CAVE:AUXV_CAVE + len(AUXV_CAVE_CODE)] = AUXV_CAVE_CODE
    data[SITE:SITE + 5] = b"\xe9" + rel32(SITE, AUXV_CAVE)   # patch 1's cave stays, unused
    move_load_start(data, 5, SEGMENT_VADDR, AUXV_CAVE)


# --- 8. libnativebridge state queries from ARM64 code (#147) --------------------------------------
NO_EXEC = 0x3555F0              # berberis_HandleNoExec
NO_EXEC_BYTES = bytes.fromhex("554889e54157")  # push rbp / mov rbp, rsp / push r15
NATIVE_BRIDGE_CAVE = 0x133140   # after patch 7's cave, before .text
# Linked at NATIVE_BRIDGE_CAVE: dlsym@plt 0x45ec20, strcmp@plt 0x45eb00, strrchr@plt 0x45fa30, back
# to 0x3555f6. Source: WSA-Next-work\berberis-linker\nativebridge-cave.S.
NATIVE_BRIDGE_CAVE_CODE = bytes.fromhex(
    "4885ff0f84f000000053415441554883ec204889fb31ff488d35e6000000e8bdba32004885c00f84c1000000488bbb"
    "100300004889e6ffd085c00f84ad000000488b442418483b83100300000f859b000000488b3c244885ff0f848e0000"
    "00be2f000000e887c832004885c0747f4889c7488d3593000000e843b9320085c0756c4c8b6424104d85e474624c8d"
    "2d8d00000041807d000074544c89e7498d7501e81bb9320085c0740f49ffc541807d000075f649ffc5ebdaff931003"
    "0000410fb64d0083f90175030fb6c083f904750289c0488903488b83f0000000488983100300004883c420415d415c"
    "5bc34889df4883c420415d415c5b554889e54157e9b2232200646c61646472002f6c69626e61746976656272696467"
    "652e736f00014e61746976654272696467654572726f7200014e6174697665427269646765417661696c61626c6500"
    "014e6174697665427269646765496e697469616c697a656400044e617469766542726964676547657456657273696f"
    "6e0000")


def patch_native_bridge(data):
    expect(data, NO_EXEC, NO_EXEC_BYTES, "berberis_HandleNoExec")
    if NATIVE_BRIDGE_CAVE < AUXV_CAVE + len(AUXV_CAVE_CODE) or \
            NATIVE_BRIDGE_CAVE + len(NATIVE_BRIDGE_CAVE_CODE) > SEGMENT_VADDR:
        sys.exit("the libnativebridge cave does not fit before .text")
    expect(data, NATIVE_BRIDGE_CAVE, bytes(len(NATIVE_BRIDGE_CAVE_CODE)), "padding before .text")
    data[NATIVE_BRIDGE_CAVE:NATIVE_BRIDGE_CAVE + len(NATIVE_BRIDGE_CAVE_CODE)] = NATIVE_BRIDGE_CAVE_CODE
    data[NO_EXEC:NO_EXEC + len(NO_EXEC_BYTES)] = b"\xe9" + rel32(NO_EXEC, NATIVE_BRIDGE_CAVE) + b"\x90"


STAGES = (ORIGINAL, LINKER_ONLY, LINKER_VA_LIST, LINKER_VA_JVM, LINKER_VA_JVM_FPSIMD, LINKER_VA_JVM_FPSIMD_MAPS,
          LINKER_VA_JVM_FPSIMD_MAPS_SP, LINKER_VA_JVM_FPSIMD_MAPS_SP_AUXV, PATCHED)
PATCHES = (patch_linker, patch_va_list_and_gencode, patch_null_env, patch_signal_fpsimd,
           patch_maps_linker, patch_guest_sp, patch_auxv, patch_native_bridge)


def main(path):
    data = bytearray(open(path, "rb").read())
    digest = hashlib.sha256(data).hexdigest()
    stage = next((i for i, prefix in enumerate(STAGES) if digest.startswith(prefix)), None)
    if stage is None:
        sys.exit(f"{path}: SHA-256 {digest[:16]} is not the translator these patches were made for; "
                 "the new build needs the patches worked out again")
    if stage == len(PATCHES):
        print(f"{path}: patched already")
        return
    for patch in PATCHES[stage:]:
        patch(data)
    digest = hashlib.sha256(data).hexdigest()
    if not digest.startswith(PATCHED):
        sys.exit(f"{path}: patched file has SHA-256 {digest[:16]}, expected {PATCHED}")
    open(path, "wb").write(data)
    print(f"{path}: ARM64 linker for translated code (#67), zero-argument JNI calls and "
          "CheckMachineIR fallback (#29), JNI_ERR for a null JNIEnv**, "
          "fpsimd_context in ARM64 signal ucontext (#88), one linker in /proc/self/maps (#94), "
          "guest calls that change sp (#99), ARM64 /proc/self/auxv (D#117), "
          "libnativebridge state queries from ARM64 code (#147)")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: patch-ndk-translation.py <libndk_translation.so>")
    main(sys.argv[1])
