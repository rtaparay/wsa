// WSA-Next © 2026 Marek Wesołowski - wesmar
// The translator's guest /system/bin/arm64/app_process64 (pull requests #61 and #62 by zoutao212).
//
// Google's binary does nothing but native_bridge_post_init() from the translator's guest vdso. This
// one does the same and also exports FindNamespaceByClassLoader, which arm64 apps that bundle their
// own Chromium WebView (Alipay's mywebview and other Ant apps) look up to load the platform support
// library: it answers with the guest's "default" linker namespace, where that library lives.
//
// build.sh builds it with AOSP's clang for aarch64 without an NDK or a sysroot, so this file uses
// no headers: its own entry point (what crtbegin_dynamic.o does, as in Google's binary) and stub
// libraries for the symbols it needs.

#define RTLD_NOW 2  // bionic, LP64

void* dlopen(const char* filename, int flags);
void* dlsym(void* handle, const char* symbol);
int dlclose(void* handle);
void native_bridge_post_init(void);

typedef struct {
  void (**preinit_array)(void);
  void (**init_array)(void);
  void (**fini_array)(void);
  unsigned long counts[3];  // static executables only
} structors_array_t;
__attribute__((noreturn)) void __libc_init(void* raw_args, void (*onexit)(void),
                                           int (*slingshot)(int, char**, char**),
                                           const structors_array_t* structors);

typedef void* (*get_exported_namespace_fn)(const char* name);

__attribute__((visibility("default"))) void* FindNamespaceByClassLoader(void* env, void* class_loader) {
  (void)env;
  (void)class_loader;
  void* handle = dlopen("libdl_android.so", RTLD_NOW);
  if (!handle) return 0;
  const get_exported_namespace_fn get = (get_exported_namespace_fn)dlsym(handle, "android_get_exported_namespace");
  // The namespace is owned by the linker. The handle is only needed for the lookup.
  void* ns = get ? get("default") : 0;
  dlclose(handle);
  return ns;
}

static int shim_main(int argc, char** argv, char** envp) {
  (void)argc;
  (void)argv;
  (void)envp;
  native_bridge_post_init();
  return 0;
}

__attribute__((used, noreturn, visibility("hidden"))) void _start_main(void* raw_args) {
  static const structors_array_t structors;  // no constructors or destructors of its own
  __libc_init(raw_args, 0, shim_main, &structors);
}

__asm__(
    "  .text\n"
    "  .globl _start\n"
    "  .type _start, %function\n"
    "_start:\n"
    "  mov x29, #0\n"
    "  mov x30, #0\n"
    "  mov x0, sp\n"
    "  b _start_main\n");
