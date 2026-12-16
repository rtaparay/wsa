// WSA-Next © 2026 Marek Wesołowski - wesmar
// Proxy bridge for libwebviewchromium_plat_support.so under Google's ndk_translation.
// Implements JNI_OnLoad, RegisterDrawFunctor/GLFunctor/GraphicsUtils, RaiseFileNumberLimit,
// and bidirectional trampolines for AwDrawFnFunctionTable so arm64-only bundled WebViews
// (e.g. Alipay/Ant mywebview) can initialize and render under Berberis.

// stl: "none" (Android.bp): C headers only.
#include <dlfcn.h>
#include <jni.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

namespace berberis {

struct ThreadState;
struct GuestArgumentBuffer;
using TrampolineFunc = void (*)(const void* callee, ThreadState* state);

struct KnownTrampoline {
  const char* name;
  TrampolineFunc marshal_and_call;
  void* thunk;
};

struct KnownVariable {
  const char* name;
  size_t size;
};

class ProxyLibraryBuilder;

}  // namespace berberis

namespace {

using BuildFn = void (*)(berberis::ProxyLibraryBuilder* builder,
                         const char* library_name,
                         size_t size_translation,
                         const berberis::KnownTrampoline* translations,
                         size_t size_data_symbols,
                         const berberis::KnownVariable* variables);
using ToHostJavaVMFn = JavaVM* (*)(uint64_t guest_vm);
using ToHostJNIEnvFn = JNIEnv* (*)(uint64_t guest_env);
using MakeTrampolineCallableFn = void (*)(unsigned long pc,
                                          bool is_host_func,
                                          berberis::TrampolineFunc trampoline_func,
                                          const void* func,
                                          const char* name);
using WrapGuestFunctionImplFn = void* (*)(unsigned long pc,
                                          const char* signature,
                                          void (*guest_runner)(unsigned long,
                                                               berberis::GuestArgumentBuffer*),
                                          const char* name);
using RunGuestCallFn = void (*)(unsigned long pc, berberis::GuestArgumentBuffer* buf);

struct BerberisApi {
  BuildFn build = nullptr;
  void* do_bad_trampoline = nullptr;
  void* do_bad_thunk = nullptr;
  ToHostJavaVMFn to_host_java_vm = nullptr;
  ToHostJNIEnvFn to_host_jni_env = nullptr;
  MakeTrampolineCallableFn make_trampoline_callable = nullptr;
  WrapGuestFunctionImplFn wrap_guest_function_impl = nullptr;
  RunGuestCallFn run_guest_call = nullptr;
  bool resolved = false;
};

struct AwDrawFnFunctorCallbacksV3 {
  void* on_sync;
  void* on_context_destroyed;
  void* on_destroyed;
  void* draw_gl;
  void* init_vk;
  void* draw_vk;
  void* post_draw_vk;
  void* remove_overlays;
};

struct AwDrawFnFunctionTable {
  int version;
  int (*query_render_mode)();
  int (*create_functor)(void* data, const AwDrawFnFunctorCallbacksV3* callbacks);
  void (*release_functor)(int functor);
  int (*create_functor_v3)(void* data, int version, const AwDrawFnFunctorCallbacksV3* callbacks);
  void (*report_rendering_threads)(int functor, const int* threads, size_t size);
};

static BerberisApi g_berberis;
static const AwDrawFnFunctionTable* g_host_table = nullptr;
static AwDrawFnFunctionTable g_guest_table = {};
static bool g_guest_table_init = false;
static berberis::KnownTrampoline kKnownTrampolines[18];

static bool EnsureBerberis() {
  if (g_berberis.resolved) return g_berberis.build != nullptr;
  g_berberis.resolved = true;
  void* h = dlopen("libndk_translation.so", RTLD_NOLOAD | RTLD_NOW);
  if (!h) h = dlopen("libndk_translation.so", RTLD_NOW);
  if (!h) return false;
  g_berberis.build = reinterpret_cast<BuildFn>(dlsym(
      h, "_ZN8berberis19ProxyLibraryBuilder5BuildEPKcmPKNS_15KnownTrampolineEmPKNS_13KnownVariableE"));
  g_berberis.do_bad_trampoline =
      dlsym(h, "_ZN8berberis15DoBadTrampolineEPKvPNS_11ThreadStateE");
  g_berberis.do_bad_thunk = dlsym(h, "_ZN8berberis10DoBadThunkEv");
  g_berberis.to_host_java_vm = reinterpret_cast<ToHostJavaVMFn>(
      dlsym(h, "_ZN8berberis12ToHostJavaVMENS_9GuestTypeIP7_JavaVMvEE"));
  g_berberis.to_host_jni_env = reinterpret_cast<ToHostJNIEnvFn>(
      dlsym(h, "_ZN8berberis12ToHostJNIEnvENS_9GuestTypeIP7_JNIEnvvEE"));
  g_berberis.make_trampoline_callable = reinterpret_cast<MakeTrampolineCallableFn>(
      dlsym(h, "_ZN8berberis22MakeTrampolineCallableEmbPFvPKvPNS_11ThreadStateEES1_PKc"));
  g_berberis.wrap_guest_function_impl = reinterpret_cast<WrapGuestFunctionImplFn>(
      dlsym(h, "_ZN8berberis21WrapGuestFunctionImplEmPKcPFvmPNS_19GuestArgumentBufferEES1_"));
  g_berberis.run_guest_call = reinterpret_cast<RunGuestCallFn>(
      dlsym(h, "_ZN8berberis12RunGuestCallEmPNS_19GuestArgumentBufferE"));
  return g_berberis.build != nullptr;
}

inline uint64_t* CpuX(berberis::ThreadState* state) {
  return reinterpret_cast<uint64_t*>(state);
}

static void* WrapCb(void* guest_fn, const char* sig, const char* name) {
  if (!guest_fn || !g_berberis.wrap_guest_function_impl || !g_berberis.run_guest_call) {
    return nullptr;
  }
  return g_berberis.wrap_guest_function_impl(
      reinterpret_cast<unsigned long>(guest_fn), sig, g_berberis.run_guest_call, name);
}

static void WrapCallbacks(int version,
                          const AwDrawFnFunctorCallbacksV3* guest_cb,
                          AwDrawFnFunctorCallbacksV3* host_cb) {
  memset(host_cb, 0, sizeof(*host_cb));
  if (!guest_cb) return;
  host_cb->on_sync = WrapCb(guest_cb->on_sync, "vipp", "AwDrawFn_on_sync");
  host_cb->on_context_destroyed =
      WrapCb(guest_cb->on_context_destroyed, "vip", "AwDrawFn_on_context_destroyed");
  host_cb->on_destroyed = WrapCb(guest_cb->on_destroyed, "vip", "AwDrawFn_on_destroyed");
  host_cb->draw_gl = WrapCb(guest_cb->draw_gl, "vipp", "AwDrawFn_draw_gl");
  host_cb->init_vk = WrapCb(guest_cb->init_vk, "vipp", "AwDrawFn_init_vk");
  host_cb->draw_vk = WrapCb(guest_cb->draw_vk, "vipp", "AwDrawFn_draw_vk");
  host_cb->post_draw_vk = WrapCb(guest_cb->post_draw_vk, "vipp", "AwDrawFn_post_draw_vk");
  if (version >= 3) {
    host_cb->remove_overlays =
        WrapCb(guest_cb->remove_overlays, "vipp", "AwDrawFn_remove_overlays");
  }
}

__attribute__((aligned(16))) int Stub_QueryRenderMode() {
  return g_host_table ? g_host_table->query_render_mode() : 0;
}

__attribute__((aligned(16))) int Stub_CreateFunctor(void*, const AwDrawFnFunctorCallbacksV3*) {
  return -1;
}

__attribute__((aligned(16))) void Stub_ReleaseFunctor(int) {}

__attribute__((aligned(16))) int Stub_CreateFunctorV3(void*, int, const AwDrawFnFunctorCallbacksV3*) {
  return -1;
}

__attribute__((aligned(16))) void Stub_ReportRenderingThreads(int, const int*, size_t) {}

void Trampoline_QueryRenderMode(const void*, berberis::ThreadState* state) {
  uint64_t* x = CpuX(state);
  int ret = (g_host_table && g_host_table->query_render_mode)
                ? g_host_table->query_render_mode()
                : 0;
  *reinterpret_cast<int32_t*>(&x[0]) = ret;
}

void Trampoline_CreateFunctorV2(const void*, berberis::ThreadState* state) {
  uint64_t* x = CpuX(state);
  void* data = reinterpret_cast<void*>(x[0]);
  const auto* guest_cb = reinterpret_cast<const AwDrawFnFunctorCallbacksV3*>(x[1]);
  AwDrawFnFunctorCallbacksV3 host_cb;
  WrapCallbacks(2, guest_cb, &host_cb);
  int ret = -1;
  if (g_host_table && g_host_table->create_functor) {
    ret = g_host_table->create_functor(data, &host_cb);
  }
  *reinterpret_cast<int32_t*>(&x[0]) = ret;
}

void Trampoline_ReleaseFunctor(const void*, berberis::ThreadState* state) {
  uint64_t* x = CpuX(state);
  if (g_host_table && g_host_table->release_functor) {
    g_host_table->release_functor(static_cast<int>(x[0]));
  }
}

void Trampoline_CreateFunctorV3(const void*, berberis::ThreadState* state) {
  uint64_t* x = CpuX(state);
  void* data = reinterpret_cast<void*>(x[0]);
  int version = static_cast<int>(x[1]);
  const auto* guest_cb = reinterpret_cast<const AwDrawFnFunctorCallbacksV3*>(x[2]);
  AwDrawFnFunctorCallbacksV3 host_cb;
  WrapCallbacks(version, guest_cb, &host_cb);
  int ret = -1;
  if (g_host_table && g_host_table->create_functor_v3) {
    ret = g_host_table->create_functor_v3(data, version, &host_cb);
  } else if (g_host_table && g_host_table->create_functor) {
    ret = g_host_table->create_functor(data, &host_cb);
  }
  *reinterpret_cast<int32_t*>(&x[0]) = ret;
}

void Trampoline_ReportRenderingThreads(const void*, berberis::ThreadState* state) {
  uint64_t* x = CpuX(state);
  if (g_host_table && g_host_table->report_rendering_threads) {
    g_host_table->report_rendering_threads(
        static_cast<int>(x[0]),
        reinterpret_cast<const int*>(x[1]),
        static_cast<size_t>(x[2]));
  }
}

static jlong JNICALL Shim_GetFunctionTable(JNIEnv*, jclass) {
  return g_guest_table_init
             ? static_cast<jlong>(reinterpret_cast<uintptr_t>(&g_guest_table))
             : 0;
}

static void PatchDrawFunctorNatives(JNIEnv* env) {
  if (!env || !g_berberis.make_trampoline_callable) return;
  jclass cls = env->FindClass("com/android/webview/chromium/DrawFunctor");
  if (!cls) {
    env->ExceptionClear();
    return;
  }
  if (!g_guest_table_init) {
    jmethodID mid = env->GetStaticMethodID(cls, "nativeGetFunctionTable", "()J");
    if (!mid) {
      env->ExceptionClear();
      env->DeleteLocalRef(cls);
      return;
    }
    jlong raw = env->CallStaticLongMethod(cls, mid);
    if (env->ExceptionCheck()) {
      env->ExceptionClear();
      env->DeleteLocalRef(cls);
      return;
    }
    if (raw) {
      g_host_table = reinterpret_cast<const AwDrawFnFunctionTable*>(static_cast<uintptr_t>(raw));
      g_guest_table.version = g_host_table->version;
      g_guest_table.query_render_mode = Stub_QueryRenderMode;
      g_guest_table.create_functor = Stub_CreateFunctor;
      g_guest_table.release_functor = Stub_ReleaseFunctor;
      g_guest_table.create_functor_v3 = Stub_CreateFunctorV3;
      g_guest_table.report_rendering_threads = Stub_ReportRenderingThreads;

      g_berberis.make_trampoline_callable(
          reinterpret_cast<unsigned long>(&Stub_QueryRenderMode), true,
          Trampoline_QueryRenderMode, reinterpret_cast<const void*>(&Stub_QueryRenderMode),
          "AwDrawFn_query_render_mode");
      g_berberis.make_trampoline_callable(
          reinterpret_cast<unsigned long>(&Stub_CreateFunctor), true,
          Trampoline_CreateFunctorV2, reinterpret_cast<const void*>(&Stub_CreateFunctor),
          "AwDrawFn_create_functor");
      g_berberis.make_trampoline_callable(
          reinterpret_cast<unsigned long>(&Stub_ReleaseFunctor), true,
          Trampoline_ReleaseFunctor, reinterpret_cast<const void*>(&Stub_ReleaseFunctor),
          "AwDrawFn_release_functor");
      g_berberis.make_trampoline_callable(
          reinterpret_cast<unsigned long>(&Stub_CreateFunctorV3), true,
          Trampoline_CreateFunctorV3, reinterpret_cast<const void*>(&Stub_CreateFunctorV3),
          "AwDrawFn_create_functor_v3");
      g_berberis.make_trampoline_callable(
          reinterpret_cast<unsigned long>(&Stub_ReportRenderingThreads), true,
          Trampoline_ReportRenderingThreads,
          reinterpret_cast<const void*>(&Stub_ReportRenderingThreads),
          "AwDrawFn_report_rendering_threads");
      g_guest_table_init = true;
    }
  }
  if (g_guest_table_init) {
    const JNINativeMethod method = {
        "nativeGetFunctionTable", "()J", reinterpret_cast<void*>(&Shim_GetFunctionTable)};
    env->RegisterNatives(cls, &method, 1);
  }
  env->DeleteLocalRef(cls);
}

void Trampoline_JNI_OnLoad(const void* callee, berberis::ThreadState* state) {
  uint64_t* x = CpuX(state);
  if (!callee || !g_berberis.to_host_java_vm) {
    *reinterpret_cast<int32_t*>(&x[0]) = JNI_ERR;
    return;
  }
  JavaVM* host_vm = g_berberis.to_host_java_vm(x[0]);
  if (!host_vm) {
    *reinterpret_cast<int32_t*>(&x[0]) = JNI_ERR;
    return;
  }
  auto fn = reinterpret_cast<jint (*)(JavaVM*, void*)>(const_cast<void*>(callee));
  jint ret = fn(host_vm, reinterpret_cast<void*>(x[1]));
  JNIEnv* host_env = nullptr;
  if (host_vm->GetEnv(reinterpret_cast<void**>(&host_env), JNI_VERSION_1_4) == JNI_OK) {
    PatchDrawFunctorNatives(host_env);
  }
  *reinterpret_cast<int32_t*>(&x[0]) = ret;
}

void Trampoline_RegisterDrawFunctor(const void* callee, berberis::ThreadState* state) {
  uint64_t* x = CpuX(state);
  if (!callee || !g_berberis.to_host_jni_env) return;
  JNIEnv* host_env = g_berberis.to_host_jni_env(x[0]);
  auto fn = reinterpret_cast<void (*)(JNIEnv*)>(const_cast<void*>(callee));
  fn(host_env);
  PatchDrawFunctorNatives(host_env);
}

void Trampoline_RegisterEnv(const void* callee, berberis::ThreadState* state) {
  uint64_t* x = CpuX(state);
  if (!callee || !g_berberis.to_host_jni_env) return;
  auto fn = reinterpret_cast<void (*)(JNIEnv*)>(const_cast<void*>(callee));
  fn(g_berberis.to_host_jni_env(x[0]));
}

void Trampoline_Void(const void* callee, berberis::ThreadState*) {
  if (!callee) return;
  auto fn = reinterpret_cast<void (*)()>(const_cast<void*>(callee));
  fn();
}

}  // namespace

extern "C" __attribute__((visibility("default")))
void InitProxyLibrary(berberis::ProxyLibraryBuilder* builder) {
  if (!EnsureBerberis()) return;
  auto bad_t = reinterpret_cast<berberis::TrampolineFunc>(g_berberis.do_bad_trampoline);
  void* bad_k = g_berberis.do_bad_thunk;
  // Sorted by ASCII symbol name (required by Berberis ProxyLibraryBuilder).
  const berberis::KnownTrampoline init[18] = {
      {"JNI_OnLoad", Trampoline_JNI_OnLoad, nullptr},
      {"_ZN7android17GraphicBufferImpl11UnmapStaticEl", bad_t, bad_k},
      {"_ZN7android17GraphicBufferImpl15GetStrideStaticEl", bad_t, bad_k},
      {"_ZN7android17GraphicBufferImpl21GetNativeBufferStaticEl", bad_t, bad_k},
      {"_ZN7android17GraphicBufferImpl3MapE9AwMapModePPv", bad_t, bad_k},
      {"_ZN7android17GraphicBufferImpl5UnmapEv", bad_t, bad_k},
      {"_ZN7android17GraphicBufferImpl6CreateEii", bad_t, bad_k},
      {"_ZN7android17GraphicBufferImpl7ReleaseEl", bad_t, bad_k},
      {"_ZN7android17GraphicBufferImpl9MapStaticEl9AwMapModePPv", bad_t, bad_k},
      {"_ZN7android17GraphicBufferImplC2Ejj", bad_t, bad_k},
      {"_ZN7android17GraphicBufferImplD2Ev", bad_t, bad_k},
      {"_ZN7android19RegisterDrawFunctorEP7_JNIEnv", Trampoline_RegisterDrawFunctor, nullptr},
      {"_ZN7android20RaiseFileNumberLimitEv", Trampoline_Void, nullptr},
      {"_ZN7android21RegisterDrawGLFunctorEP7_JNIEnv", Trampoline_RegisterEnv, nullptr},
      {"_ZN7android21RegisterGraphicsUtilsEP7_JNIEnv", Trampoline_RegisterEnv, nullptr},
      {"_ZNK7android17GraphicBufferImpl15GetNativeBufferEv", bad_t, bad_k},
      {"_ZNK7android17GraphicBufferImpl9GetStrideEv", bad_t, bad_k},
      {"_ZNK7android17GraphicBufferImpl9InitCheckEv", bad_t, bad_k},
  };
  memcpy(kKnownTrampolines, init, sizeof(init));
  g_berberis.build(builder, "libwebviewchromium_plat_support.so",
                   sizeof(kKnownTrampolines) / sizeof(kKnownTrampolines[0]),
                   kKnownTrampolines, 0, nullptr);
}
