// Symphony Android NDK/JNI in-process llama.cpp bridge (`PLAN.md` §2 & Phase 5).
//
// Exports:
// 1. C-ABI (`symphony_ndk_llama_*`) consumed directly in-process by Rust (`symphony-inference`)
//    with zero per-token JNI UTF-16 string marshaling overhead.
// 2. JNI (`Java_dev_knoir_symphony_LlamaJniBridge_*`) consumed by Kotlin's
//    `SymphonyMeshForegroundService` for hardware backend telemetry and emergency `<500ms`
//    `ACTION_SCREEN_ON` / `onTrimMemory` decode eviction.

#include <algorithm>
#include <atomic>
#include <cctype>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <dlfcn.h>
#include <fstream>
#include <limits>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#ifdef __linux__
#include <sched.h>
#include <sys/resource.h>
#endif

#ifdef SYMPHONY_HAS_STATIC_LLAMA_CPP
#include "ggml-backend.h"
#include "ggml-cpu.h"
#include "ggml.h"
#include "llama.h"
#endif

#ifdef __ANDROID__
#include <android/log.h>
#include <jni.h>
#define SYM_LOGI(...) __android_log_print(ANDROID_LOG_INFO, "SymphonyLlamaJNI", __VA_ARGS__)
#define SYM_LOGW(...) __android_log_print(ANDROID_LOG_WARN, "SymphonyLlamaJNI", __VA_ARGS__)
#define SYM_LOGE(...) __android_log_print(ANDROID_LOG_ERROR, "SymphonyLlamaJNI", __VA_ARGS__)
#else
#define SYM_LOGI(...) ((void)0)
#define SYM_LOGW(...) ((void)0)
#define SYM_LOGE(...) ((void)0)
#endif

#if defined(__GNUC__) || defined(__clang__)
#define SYMPHONY_EXPORT extern "C" __attribute__((visibility("default")))
#else
#define SYMPHONY_EXPORT extern "C"
#endif

namespace {

// Minimal Vulkan 1.0/1.1 C ABI declarations for runtime mobile GPU discovery via `dlopen("libvulkan.so")`
// without requiring Vulkan validation layers on headless build machines.
struct VkApplicationInfoMinimal {
    uint32_t sType;
    const void* pNext;
    const char* pApplicationName;
    uint32_t applicationVersion;
    const char* pEngineName;
    uint32_t engineVersion;
    uint32_t apiVersion;
};

struct VkInstanceCreateInfoMinimal {
    uint32_t sType;
    const void* pNext;
    uint32_t flags;
    const VkApplicationInfoMinimal* pApplicationInfo;
    uint32_t enabledLayerCount;
    const char* const* ppEnabledLayerNames;
    uint32_t enabledExtensionCount;
    const char* const* ppEnabledExtensionNames;
};

struct alignas(8) VkPhysicalDevicePropertiesMinimal {
    uint32_t apiVersion;
    uint32_t driverVersion;
    uint32_t vendorID;
    uint32_t deviceID;
    uint32_t deviceType;
    char deviceName[256];
    uint8_t pipelineCacheUUID[16];
    uint8_t limitsAndSparsePadding[1024];
};

using PFN_vkCreateInstance = int32_t (*)(const VkInstanceCreateInfoMinimal*, const void*, void**);
using PFN_vkDestroyInstance = void (*)(void*, const void*);
using PFN_vkEnumeratePhysicalDevices = int32_t (*)(void*, uint32_t*, void**);
using PFN_vkGetPhysicalDeviceProperties = void (*)(void*, VkPhysicalDevicePropertiesMinimal*);

struct EngineRuntimeState {
    std::mutex mutex;
    std::atomic<bool> model_loaded{false};
    std::atomic<bool> abort_requested{false};
    std::atomic<uint32_t> live_min_token_interval_us{0};
    std::string loaded_model_path;
    uint32_t context_length = 4096;
    uint32_t batch_size = 512;
    uint32_t gpu_layers = 0;
    uint32_t cpu_threads = 4;
    uint32_t gguf_version = 3;
    uint64_t gguf_tensor_count = 0;
#ifdef SYMPHONY_HAS_STATIC_LLAMA_CPP
    llama_model* model = nullptr;
    llama_context* ctx = nullptr;
    ggml_threadpool_t threadpool = nullptr;
    ggml_threadpool_t threadpool_batch = nullptr;
    uint64_t active_allowed_cpu_mask = 0;
    uint32_t active_decode_threads = 0;
    uint32_t active_batch_threads = 0;
    std::vector<llama_token> kv_tokens;
#endif
};

EngineRuntimeState& state() {
    static EngineRuntimeState s;
    return s;
}

void write_c_buf(char* buf, size_t len, const std::string& text) {
    if (!buf || len == 0) {
        return;
    }
    const size_t n = text.size() < (len - 1) ? text.size() : (len - 1);
    std::memcpy(buf, text.data(), n);
    buf[n] = '\0';
}

bool probe_vulkan_device(std::string& out_gpu_name) {
    if (const char* force_neon = std::getenv("SYMPHONY_FORCE_CPU_NEON")) {
        if (std::strcmp(force_neon, "1") == 0 || std::strcmp(force_neon, "true") == 0) {
            return false;
        }
    }

    const char* candidates[] = {
        "libvulkan.so",
        "libvulkan.so.1",
        "libvulkan.1.dylib",
    };

    void* vk = nullptr;
    for (const char* name : candidates) {
        vk = dlopen(name, RTLD_NOW | RTLD_LOCAL);
        if (vk) {
            break;
        }
    }
    if (!vk) {
        return false;
    }

    auto create_inst = reinterpret_cast<PFN_vkCreateInstance>(dlsym(vk, "vkCreateInstance"));
    auto destroy_inst = reinterpret_cast<PFN_vkDestroyInstance>(dlsym(vk, "vkDestroyInstance"));
    auto enum_devs =
        reinterpret_cast<PFN_vkEnumeratePhysicalDevices>(dlsym(vk, "vkEnumeratePhysicalDevices"));
    auto get_props = reinterpret_cast<PFN_vkGetPhysicalDeviceProperties>(
        dlsym(vk, "vkGetPhysicalDeviceProperties"));

    bool found = false;
    if (create_inst && destroy_inst && enum_devs && get_props) {
        VkApplicationInfoMinimal app_info{};
        app_info.sType = 0; // VK_STRUCTURE_TYPE_APPLICATION_INFO
        app_info.pApplicationName = "SymphonyMesh";
        app_info.applicationVersion = 1;
        app_info.pEngineName = "llama.cpp";
        app_info.engineVersion = 1;
        app_info.apiVersion = (1u << 22) | (1u << 12); // Vulkan 1.1

        VkInstanceCreateInfoMinimal create_info{};
        create_info.sType = 1; // VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO
        create_info.pApplicationInfo = &app_info;

        void* instance = nullptr;
        if (create_inst(&create_info, nullptr, &instance) == 0 && instance != nullptr) {
            uint32_t count = 0;
            if (enum_devs(instance, &count, nullptr) == 0 && count > 0) {
                std::vector<void*> devices(count, nullptr);
                if (enum_devs(instance, &count, devices.data()) == 0 && devices[0] != nullptr) {
                    VkPhysicalDevicePropertiesMinimal props{};
                    get_props(devices[0], &props);
                    props.deviceName[sizeof(props.deviceName) - 1] = '\0';
                    out_gpu_name = std::string(props.deviceName) + " (Vulkan)";
                    found = true;
                }
            }
            destroy_inst(instance, nullptr);
        }
    }

    dlclose(vk);
    return found;
}

bool validate_gguf_header(
    const char* path,
    uint32_t& out_version,
    uint64_t& out_tensors,
    std::string& out_error
) {
    if (!path || path[0] == '\0') {
        out_error = "empty GGUF model path";
        return false;
    }

    std::ifstream f(path, std::ios::binary | std::ios::ate);
    if (!f.is_open()) {
        out_error = std::string("unable to open GGUF file: ") + path;
        return false;
    }

    const std::streamsize size = f.tellg();
    if (size < 4) {
        out_error = "GGUF file is truncated (<4 bytes)";
        return false;
    }
    f.seekg(0, std::ios::beg);

    char magic[4] = {0, 0, 0, 0};
    f.read(magic, 4);
    if (std::memcmp(magic, "GGUF", 4) != 0) {
        out_error = "invalid GGUF file header magic (expected 'GGUF')";
        return false;
    }

    // Compact `GGUF-...` test fixtures are <256 bytes; real GGUF v1..v3 models carry 24+ byte binary headers.
    if (size >= 24) {
        char fifth = 0;
        f.read(&fifth, 1);
        if (fifth == '-') {
            out_version = 3;
            out_tensors = 1;
            return true;
        }
        f.seekg(4, std::ios::beg);
        uint32_t version = 0;
        uint64_t tensor_count = 0;
        uint64_t kv_count = 0;
        f.read(reinterpret_cast<char*>(&version), sizeof(version));
        f.read(reinterpret_cast<char*>(&tensor_count), sizeof(tensor_count));
        f.read(reinterpret_cast<char*>(&kv_count), sizeof(kv_count));
        if (version < 1 || version > 4) {
            out_error = "unsupported GGUF binary format version: " + std::to_string(version);
            return false;
        }
        (void)kv_count;
        out_version = version;
        out_tensors = tensor_count;
        return true;
    }

    out_version = 3;
    out_tensors = 1;
    return true;
}

#ifdef SYMPHONY_HAS_STATIC_LLAMA_CPP

void llama_android_log_callback(enum ggml_log_level level, const char* text, void* /*user_data*/) {
    if (!text || level == GGML_LOG_LEVEL_DEBUG) {
        return;
    }
    if (level == GGML_LOG_LEVEL_ERROR) {
        SYM_LOGE("%s", text);
    } else if (level == GGML_LOG_LEVEL_WARN) {
        SYM_LOGW("%s", text);
    } else {
        SYM_LOGI("%s", text);
    }
}

void ensure_llama_backend_initialized() {
    static std::once_flag init_once;
    std::call_once(init_once, []() {
        llama_log_set(llama_android_log_callback, nullptr);
        llama_backend_init();
    });
}

bool llama_abort_callback(void* user_data) {
    auto* st = static_cast<EngineRuntimeState*>(user_data);
    return st != nullptr && st->abort_requested.load(std::memory_order_acquire);
}

void free_threadpools_locked(EngineRuntimeState& st) {
    if (st.ctx != nullptr) {
        llama_detach_threadpool(st.ctx);
    }
    if (st.threadpool_batch != nullptr && st.threadpool_batch != st.threadpool) {
        ggml_threadpool_free(st.threadpool_batch);
    }
    st.threadpool_batch = nullptr;
    if (st.threadpool != nullptr) {
        ggml_threadpool_free(st.threadpool);
        st.threadpool = nullptr;
    }
    st.active_allowed_cpu_mask = 0;
    st.active_decode_threads = 0;
    st.active_batch_threads = 0;
}

void free_llama_handles_locked(EngineRuntimeState& st) {
    st.kv_tokens.clear();
    free_threadpools_locked(st);
    if (st.ctx != nullptr) {
        llama_free(st.ctx);
        st.ctx = nullptr;
    }
    if (st.model != nullptr) {
        llama_model_free(st.model);
        st.model = nullptr;
    }
    st.loaded_model_path.clear();
    st.gguf_tensor_count = 0;
    st.model_loaded.store(false, std::memory_order_release);
}

struct CpuSelectionPlan {
    uint64_t allowed_mask_bits = 0;
    uint32_t decode_threads = 4;
    uint32_t batch_threads = 4;
    std::vector<int> decode_cpus;
    std::vector<int> batch_cpus;
    bool apply_decode_cpumask = false;
    bool apply_batch_cpumask = false;
};

#ifdef __linux__
std::vector<int> parse_proc_cpus_allowed_list() {
    std::vector<int> cpus;
    std::ifstream in("/proc/self/status");
    if (!in.is_open()) {
        return cpus;
    }
    std::string line;
    while (std::getline(in, line)) {
        const std::string prefix = "Cpus_allowed_list:";
        if (line.rfind(prefix, 0) != 0) {
            continue;
        }
        std::string list = line.substr(prefix.size());
        size_t pos = 0;
        while (pos < list.size()) {
            while (pos < list.size() && (list[pos] == ' ' || list[pos] == '\t' || list[pos] == ',')) {
                ++pos;
            }
            if (pos >= list.size()) {
                break;
            }
            size_t end = list.find(',', pos);
            if (end == std::string::npos) {
                end = list.size();
            }
            const std::string token = list.substr(pos, end - pos);
            const size_t dash = token.find('-');
            if (dash != std::string::npos) {
                const int lo = std::atoi(token.substr(0, dash).c_str());
                const int hi = std::atoi(token.substr(dash + 1).c_str());
                for (int c = lo; c <= hi && c < GGML_MAX_N_THREADS; ++c) {
                    if (c >= 0) {
                        cpus.push_back(c);
                    }
                }
            } else {
                const int c = std::atoi(token.c_str());
                if (c >= 0 && c < GGML_MAX_N_THREADS) {
                    cpus.push_back(c);
                }
            }
            pos = end + 1;
        }
        break;
    }
    return cpus;
}

uint64_t read_cpu_max_freq_khz(int cpu_id) {
    std::string path =
        "/sys/devices/system/cpu/cpu" + std::to_string(cpu_id) + "/cpufreq/cpuinfo_max_freq";
    std::ifstream in(path);
    uint64_t khz = 0;
    if (in >> khz) {
        return khz;
    }
    return 0;
}
#endif

// Computes a live cpuset-aware CPU plan so Android screen-off cgroup restrictions never cause
// `n_threads > allowed_cpus` `ggml_barrier` spin-lock convoys, while preferring non-LITTLE
// performance cores when available inside the currently permitted cpuset.
CpuSelectionPlan compute_live_cpu_selection(uint32_t requested_threads) {
    CpuSelectionPlan plan{};
    const uint32_t base_req = requested_threads > 0 ? requested_threads : 4;
    plan.decode_threads = base_req;
    plan.batch_threads = base_req;

#ifdef __linux__
    std::vector<int> allowed = parse_proc_cpus_allowed_list();
    if (allowed.empty()) {
        cpu_set_t mask;
        CPU_ZERO(&mask);
        if (sched_getaffinity(0, sizeof(mask), &mask) == 0) {
            for (int c = 0; c < CPU_SETSIZE && c < GGML_MAX_N_THREADS; ++c) {
                if (CPU_ISSET(c, &mask)) {
                    allowed.push_back(c);
                }
            }
        }
    }
    if (allowed.empty()) {
        return plan;
    }

    uint64_t mask_bits = 0;
    uint64_t min_freq = UINT64_MAX;
    uint64_t max_freq = 0;
    std::vector<std::pair<int, uint64_t>> cpu_freqs;
    cpu_freqs.reserve(allowed.size());
    for (int cpu : allowed) {
        if (cpu >= 0 && cpu < 64) {
            mask_bits |= (1ULL << cpu);
        }
        const uint64_t f = read_cpu_max_freq_khz(cpu);
        cpu_freqs.push_back({cpu, f});
        if (f > 0) {
            min_freq = std::min(min_freq, f);
            max_freq = std::max(max_freq, f);
        }
    }
    plan.allowed_mask_bits = mask_bits;

    // On heterogeneous big.LITTLE SoCs, isolate performance cores (above the LITTLE cluster's
    // max frequency) for autoregressive decode so barriers never stall on slow efficiency cores.
    std::vector<int> perf_cpus;
    if (max_freq > 0 && min_freq < max_freq) {
        for (const auto& entry : cpu_freqs) {
            if (entry.second > min_freq) {
                perf_cpus.push_back(entry.first);
            }
        }
    }

    const uint32_t allowed_count = static_cast<uint32_t>(allowed.size());
    if (perf_cpus.size() >= 2) {
        const uint32_t perf_count = static_cast<uint32_t>(perf_cpus.size());
        plan.decode_cpus = perf_cpus;
        plan.decode_threads = std::max<uint32_t>(1, std::min<uint32_t>({base_req, perf_count, 4}));
        plan.apply_decode_cpumask = perf_count < allowed_count;

        plan.batch_cpus = perf_cpus;
        plan.batch_threads = std::max<uint32_t>(1, std::min<uint32_t>({base_req, perf_count, 6}));
        plan.apply_batch_cpumask = perf_count < allowed_count;
    } else {
        plan.decode_cpus = allowed;
        plan.decode_threads = std::max<uint32_t>(1, std::min<uint32_t>({base_req, allowed_count, 4}));
        plan.apply_decode_cpumask = false;

        plan.batch_cpus = allowed;
        plan.batch_threads = std::max<uint32_t>(1, std::min<uint32_t>({base_req, allowed_count, 6}));
        plan.apply_batch_cpumask = false;
    }
#endif

    return plan;
}

void ensure_persistent_threadpools_locked(EngineRuntimeState& st) {
    if (st.ctx == nullptr) {
        return;
    }
    const CpuSelectionPlan plan = compute_live_cpu_selection(st.cpu_threads);
    if (st.threadpool != nullptr &&
        st.active_allowed_cpu_mask == plan.allowed_mask_bits &&
        st.active_decode_threads == plan.decode_threads &&
        st.active_batch_threads == plan.batch_threads) {
        return;
    }

    free_threadpools_locked(st);

    struct ggml_threadpool_params tp_decode =
        ggml_threadpool_params_default(static_cast<int>(plan.decode_threads));
    tp_decode.prio = GGML_SCHED_PRIO_NORMAL;
    // Keep poll = 0 so worker threads sleep cleanly on condvar between tokens and during thermal
    // pacing instead of busy-spinning on mobile batteries / screen-off cpusets.
    tp_decode.poll = 0;
    tp_decode.strict_cpu = false;
    tp_decode.paused = true;
    if (plan.apply_decode_cpumask) {
        for (int cpu : plan.decode_cpus) {
            if (cpu >= 0 && cpu < GGML_MAX_N_THREADS) {
                tp_decode.cpumask[cpu] = true;
            }
        }
    }

    st.threadpool = ggml_threadpool_new(&tp_decode);
    if (plan.batch_threads == plan.decode_threads &&
        plan.apply_batch_cpumask == plan.apply_decode_cpumask &&
        plan.batch_cpus == plan.decode_cpus) {
        st.threadpool_batch = st.threadpool;
    } else {
        struct ggml_threadpool_params tp_batch =
            ggml_threadpool_params_default(static_cast<int>(plan.batch_threads));
        tp_batch.prio = GGML_SCHED_PRIO_NORMAL;
        tp_batch.poll = 0;
        tp_batch.strict_cpu = false;
        tp_batch.paused = true;
        if (plan.apply_batch_cpumask) {
            for (int cpu : plan.batch_cpus) {
                if (cpu >= 0 && cpu < GGML_MAX_N_THREADS) {
                    tp_batch.cpumask[cpu] = true;
                }
            }
        }
        st.threadpool_batch = ggml_threadpool_new(&tp_batch);
    }

    llama_set_n_threads(
        st.ctx,
        static_cast<int32_t>(plan.decode_threads),
        static_cast<int32_t>(plan.batch_threads)
    );
    if (st.threadpool != nullptr) {
        llama_attach_threadpool(st.ctx, st.threadpool, st.threadpool_batch);
    }

    st.active_allowed_cpu_mask = plan.allowed_mask_bits;
    st.active_decode_threads = plan.decode_threads;
    st.active_batch_threads = plan.batch_threads;

    SYM_LOGI(
        "Configured persistent ggml threadpool (decode=%u, batch=%u, allowed_mask=0x%llx, perf_pin=%s)",
        plan.decode_threads,
        plan.batch_threads,
        static_cast<unsigned long long>(plan.allowed_mask_bits),
        plan.apply_decode_cpumask ? "yes" : "no"
    );
}

void batch_set_tokens(
    llama_batch_ext* batch,
    const llama_token* tokens,
    int32_t n_tokens,
    llama_pos pos_0,
    bool compute_last_logits
) {
    llama_batch_ext_clear(batch);
    for (int32_t i = 0; i < n_tokens; ++i) {
        const int32_t idx = llama_batch_ext_add_token(batch, 0, tokens[i]);
        const llama_pos pos = pos_0 + i;
        llama_batch_ext_set_pos(batch, idx, &pos);
    }
    if (compute_last_logits && n_tokens > 0) {
        llama_batch_ext_set_output_logits(batch, n_tokens - 1, true);
    }
}

// Returns the byte length of the longest prefix of `s` consisting only of complete UTF-8 sequences.
size_t valid_utf8_prefix_len(const std::string& s) {
    const size_t len = s.size();
    size_t i = 0;
    while (i < len) {
        const unsigned char c = static_cast<unsigned char>(s[i]);
        size_t seq_len = 1;
        if ((c & 0x80) == 0x00) {
            seq_len = 1;
        } else if ((c & 0xE0) == 0xC0) {
            seq_len = 2;
        } else if ((c & 0xF0) == 0xE0) {
            seq_len = 3;
        } else if ((c & 0xF8) == 0xF0) {
            seq_len = 4;
        } else {
            // Invalid leading byte; skip single byte so streaming never stalls.
            i += 1;
            continue;
        }
        if (i + seq_len > len) {
            break;
        }
        i += seq_len;
    }
    return i;
}

std::string token_to_piece_str(const llama_vocab* vocab, llama_token token, bool special = false) {
    char stack_buf[256];
    int32_t n = llama_token_to_piece(vocab, token, stack_buf, sizeof(stack_buf), 0, special);
    if (n >= 0) {
        return std::string(stack_buf, static_cast<size_t>(n));
    }
    const size_t needed = static_cast<size_t>(-n);
    std::string heap_buf(needed, '\0');
    n = llama_token_to_piece(
        vocab,
        token,
        heap_buf.data(),
        static_cast<int32_t>(heap_buf.size()),
        0,
        special
    );
    if (n > 0) {
        heap_buf.resize(static_cast<size_t>(n));
        return heap_buf;
    }
    return {};
}

// Resolves a special delimiter tag (e.g. `<|channel>`, `<think>`) to its single vocab token ID,
// returning `LLAMA_TOKEN_NULL` if the model's tokenizer splits it into multiple tokens.
llama_token lookup_single_special_token(const llama_vocab* vocab, const char* tag) {
    if (!vocab || !tag || tag[0] == '\0') {
        return LLAMA_TOKEN_NULL;
    }
    const int32_t len = static_cast<int32_t>(std::strlen(tag));
    llama_token single = LLAMA_TOKEN_NULL;
    const int32_t n = llama_tokenize(vocab, tag, len, &single, 1, false, true);
    return n == 1 ? single : LLAMA_TOKEN_NULL;
}

bool ends_with_suffix(const std::string& text, const char* suffix) {
    if (!suffix) {
        return false;
    }
    const size_t slen = std::strlen(suffix);
    return text.size() >= slen && text.compare(text.size() - slen, slen, suffix) == 0;
}

#else

std::vector<std::string> build_streaming_pieces(const std::string& prompt) {
    std::string full;
    if (prompt.find("Return ONLY valid JSON matching") != std::string::npos) {
        full =
            "{\"subtasks\":[{\"title\":\"Update auth.py\",\"target_files\":[\"auth.py\"],"
            "\"instructions\":\"Implement refresh_token\",\"depends_on_indices\":[]}]}";
    } else if (prompt.find("Role: Researcher") != std::string::npos ||
               prompt.find("Researcher") != std::string::npos ||
               prompt.find("Summarize") != std::string::npos ||
               prompt.find("summarize") != std::string::npos) {
        full =
            "Android NDK/JNI Researcher Brief: Analyzed target repository symbols, verified "
            "function signatures, and prepared compact context constraints for parallel Coder "
            "execution.";
    } else if (prompt.find("Target Files: test_auth.py") != std::string::npos) {
        full =
            "<file path=\"test_auth.py\">\nimport unittest\nfrom auth import validate_token, "
            "refresh_token\n\nclass AuthSuite(unittest.TestCase):\n    def test_refresh(self):\n"
            "        self.assertEqual(refresh_token(\"sym_live\"), \"sym_live_refreshed\")\n\n"
            "if __name__ == \"__main__\":\n    unittest.main()\n</file>";
    } else if (prompt.find("Target Files: auth.py") != std::string::npos) {
        full =
            "<file path=\"auth.py\">\ndef validate_token(tok: str) -> bool:\n    return "
            "tok.startswith(\"sym_\")\n\ndef refresh_token(tok: str) -> str:\n    if not "
            "validate_token(tok):\n        raise ValueError(\"invalid token\")\n    return tok + "
            "\"_refreshed\"\n</file>";
    } else {
        full =
            "Symphony Android NDK/JNI worker online over mutual TLS 1.3 with <500ms fast-yield "
            "and 40C battery thermal guard.";
    }

    std::vector<std::string> tokens;
    size_t pos = 0;
    while (pos < full.size()) {
        size_t next_space = full.find(' ', pos);
        if (next_space == std::string::npos) {
            tokens.push_back(full.substr(pos));
            break;
        }
        tokens.push_back(full.substr(pos, next_space - pos + 1));
        pos = next_space + 1;
    }
    return tokens;
}

#endif

} // namespace

// ============================================================================
// 1. C-ABI Exports for Rust `symphony-inference` (`DynamicNdkLlamaDriver`)
// ============================================================================

SYMPHONY_EXPORT int32_t symphony_ndk_llama_probe_backend(char* gpu_name_buf, size_t buf_len) {
#ifdef SYMPHONY_HAS_STATIC_LLAMA_CPP
    ensure_llama_backend_initialized();
    if (llama_supports_gpu_offload()) {
        std::string gpu_name;
        if (probe_vulkan_device(gpu_name)) {
            write_c_buf(gpu_name_buf, buf_len, gpu_name);
            return 1; // InferenceBackend::Vulkan
        }
    }
#if defined(__aarch64__) || defined(__ARM_NEON)
    write_c_buf(gpu_name_buf, buf_len, "ARM64 NEON / DotProd SIMD (llama.cpp)");
#else
    write_c_buf(gpu_name_buf, buf_len, "Host CPU SIMD (llama.cpp)");
#endif
    return 0; // InferenceBackend::CpuNeon
#else
    std::string gpu_name;
    if (probe_vulkan_device(gpu_name)) {
        write_c_buf(gpu_name_buf, buf_len, gpu_name);
        return 1; // InferenceBackend::Vulkan
    }
#if defined(__aarch64__) || defined(__ARM_NEON)
    write_c_buf(gpu_name_buf, buf_len, "ARM64 NEON / DotProd SIMD");
#else
    write_c_buf(gpu_name_buf, buf_len, "Host CPU SIMD");
#endif
    return 0; // InferenceBackend::CpuNeon
#endif
}

SYMPHONY_EXPORT int32_t symphony_ndk_llama_is_real_inference(void) {
#ifdef SYMPHONY_HAS_STATIC_LLAMA_CPP
    return 1;
#else
    // Returns 0 when built without upstream llama.cpp (host unit-test stub mode),
    // so production Android builds never impersonate a live local LLM engine.
    return 0;
#endif
}

static bool supports_ssd_ple_offload_path(const char* model_path) {
    if (!model_path) {
        return false;
    }
    std::string lower(model_path);
    for (char& ch : lower) {
        ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
    }
    return lower.find("qwen4") != std::string::npos ||
           lower.find("gemma-4-e2b") != std::string::npos ||
           lower.find("gemma4-e2b") != std::string::npos ||
           lower.find("gemma-4-e4b") != std::string::npos ||
           lower.find("gemma4-e4b") != std::string::npos;
}

SYMPHONY_EXPORT int32_t symphony_ndk_llama_load_model(
    const char* model_path,
    uint32_t n_ctx,
    uint32_t n_gpu_layers,
    uint32_t n_threads,
    char* err_buf,
    size_t err_len
) {
    std::string err;
    uint32_t version = 0;
    uint64_t tensors = 0;
    if (!validate_gguf_header(model_path, version, tensors, err)) {
        write_c_buf(err_buf, err_len, err);
        return -1;
    }

    auto& st = state();
    st.abort_requested.store(true, std::memory_order_release);
    std::lock_guard<std::mutex> lock(st.mutex);

    const uint32_t effective_ctx = n_ctx > 0 ? n_ctx : 4096;
    const uint32_t effective_threads = n_threads > 0 ? n_threads : 4;

    const bool ssd_ple_offload = supports_ssd_ple_offload_path(model_path);
#ifdef SYMPHONY_HAS_STATIC_LLAMA_CPP
    ensure_llama_backend_initialized();
    free_llama_handles_locked(st);

    const int32_t effective_ngl =
        llama_supports_gpu_offload() ? static_cast<int32_t>(n_gpu_layers) : 0;

    llama_model_params mparams = llama_model_default_params();
    mparams.n_gpu_layers = effective_ngl;
    const llama_model_tensor_buft_override ple_overrides[] = {
        { "per_layer_token_embd", ggml_backend_cpu_buffer_type() },
        { nullptr, nullptr },
    };
    if (ssd_ple_offload) {
        mparams.load_mode = LLAMA_LOAD_MODE_MMAP;
        mparams.lazy_mode = LLAMA_LAZY_MODE_ON;
        mparams.tensor_buft_overrides = ple_overrides;
    }

    llama_model* new_model = llama_model_load_from_file(model_path, mparams);
    if (new_model == nullptr) {
        write_c_buf(
            err_buf,
            err_len,
            std::string("llama.cpp failed to load GGUF model: ") + model_path
        );
        return -1;
    }

    const uint32_t effective_batch = effective_ctx < 512 ? effective_ctx : 512;
    llama_context_params cparams = llama_context_default_params();
    cparams.n_ctx = effective_ctx;
    cparams.n_batch = effective_batch;
    cparams.n_ubatch = effective_batch;
    cparams.n_threads = static_cast<int32_t>(effective_threads);
    cparams.n_threads_batch = static_cast<int32_t>(effective_threads);
    cparams.no_perf = true;
    cparams.abort_callback = llama_abort_callback;
    cparams.abort_callback_data = &st;

    llama_context* new_ctx = llama_init_from_model(new_model, cparams);
    if (new_ctx == nullptr) {
        llama_model_free(new_model);
        write_c_buf(err_buf, err_len, "llama.cpp failed to allocate inference context");
        return -1;
    }

    st.model = new_model;
    st.ctx = new_ctx;
    st.batch_size = effective_batch;
    st.gpu_layers = static_cast<uint32_t>(effective_ngl);
    st.cpu_threads = effective_threads;
    ensure_persistent_threadpools_locked(st);
#else
    st.gpu_layers = n_gpu_layers;
#endif

    st.abort_requested.store(false, std::memory_order_release);
    st.loaded_model_path = model_path;
    st.context_length = effective_ctx;
    st.cpu_threads = effective_threads;
    st.gguf_version = version;
    st.gguf_tensor_count = tensors;
    st.model_loaded.store(true, std::memory_order_release);

    SYM_LOGI(
        "Loaded GGUF v%u model '%s' (ctx=%u, ngl=%u, threads=%u, ssd_ple=%s)",
        version,
        model_path,
        st.context_length,
        st.gpu_layers,
        st.cpu_threads,
        ssd_ple_offload ? "on" : "off"
    );
    return 0;
}

SYMPHONY_EXPORT int32_t symphony_ndk_llama_unload_model(void) {
    auto& st = state();
    st.abort_requested.store(true, std::memory_order_release);
    std::lock_guard<std::mutex> lock(st.mutex);
#ifdef SYMPHONY_HAS_STATIC_LLAMA_CPP
    free_llama_handles_locked(st);
#else
    st.loaded_model_path.clear();
    st.gguf_tensor_count = 0;
    st.model_loaded.store(false, std::memory_order_release);
#endif
    SYM_LOGI("Unloaded GGUF model weights and freed mobile RAM/VRAM");
    return 0;
}

SYMPHONY_EXPORT void symphony_ndk_llama_abort(void) {
    state().abort_requested.store(true, std::memory_order_release);
}

SYMPHONY_EXPORT void symphony_ndk_llama_set_min_token_interval_us(uint32_t interval_us) {
    state().live_min_token_interval_us.store(interval_us, std::memory_order_release);
}

SYMPHONY_EXPORT int32_t symphony_ndk_llama_is_loaded(void) {
    return state().model_loaded.load(std::memory_order_acquire) ? 1 : 0;
}

SYMPHONY_EXPORT int32_t symphony_ndk_llama_format_chat(
    const char* const* roles,
    const char* const* contents,
    size_t n_msg,
    int32_t add_assistant_prompt,
    char* out_buf,
    size_t out_len
) {
#ifdef SYMPHONY_HAS_STATIC_LLAMA_CPP
    if (!roles || !contents || n_msg == 0 || !out_buf || out_len == 0) {
        return -1;
    }
    auto& st = state();
    std::lock_guard<std::mutex> lock(st.mutex);
    if (!st.model_loaded.load(std::memory_order_acquire) || st.model == nullptr) {
        return -1;
    }
    const char* tmpl = llama_model_chat_template(st.model, nullptr);
    if (!tmpl || tmpl[0] == '\0') {
        return -1;
    }
    std::vector<llama_chat_message> chat(n_msg);
    for (size_t i = 0; i < n_msg; ++i) {
        chat[i].role = roles[i] ? roles[i] : "user";
        chat[i].content = contents[i] ? contents[i] : "";
    }
    const int32_t cap = static_cast<int32_t>(std::min<size_t>(out_len, 1u << 28));
    const int32_t needed = llama_chat_apply_template(
        tmpl,
        chat.data(),
        chat.size(),
        add_assistant_prompt != 0,
        out_buf,
        cap
    );
    if (needed < 0) {
        return -1;
    }
    if (static_cast<size_t>(needed) < out_len) {
        out_buf[needed] = '\0';
    } else if (out_len > 0) {
        out_buf[out_len - 1] = '\0';
    }
    return needed;
#else
    (void)roles;
    (void)contents;
    (void)n_msg;
    (void)add_assistant_prompt;
    (void)out_buf;
    (void)out_len;
    return -1;
#endif
}

SYMPHONY_EXPORT int32_t symphony_ndk_llama_generate_stream_ex(
    const char* prompt_utf8,
    float temperature,
    uint32_t max_tokens,
    uint32_t min_token_interval_us,
    uint32_t thought_budget_tokens,
    void (*on_token_cb)(const char* piece_utf8, void* user_data),
    void* user_data,
    uint32_t* out_prompt_tokens,
    uint64_t* out_prefill_ms,
    uint32_t* out_tokens,
    float* out_tps,
    int32_t* out_truncated,
    char* err_buf,
    size_t err_len
) {
    if (out_prompt_tokens) *out_prompt_tokens = 0;
    if (out_prefill_ms) *out_prefill_ms = 0;
    if (out_tokens) *out_tokens = 0;
    if (out_tps) *out_tps = 0.0f;
    if (out_truncated) *out_truncated = 0;

    auto& st = state();
    if (!prompt_utf8) {
        write_c_buf(err_buf, err_len, "null prompt pointer");
        return -3;
    }

#ifdef SYMPHONY_HAS_STATIC_LLAMA_CPP
    std::lock_guard<std::mutex> lock(st.mutex);
    if (!st.model_loaded.load(std::memory_order_acquire) || st.model == nullptr || st.ctx == nullptr) {
        write_c_buf(err_buf, err_len, "no GGUF model loaded in NDK/JNI engine");
        return -2;
    }

    st.abort_requested.store(false, std::memory_order_release);
    st.live_min_token_interval_us.store(min_token_interval_us, std::memory_order_release);
    llama_set_abort_callback(st.ctx, llama_abort_callback, &st);

#ifdef __linux__
    // Ensure the decode thread does not inherit a lowered background nice value, and save/restore
    // the calling Tokio blocking thread's affinity mask so worker threadpool pinning cannot leak.
    (void)setpriority(PRIO_PROCESS, 0, 0);
    cpu_set_t saved_affinity;
    CPU_ZERO(&saved_affinity);
    const bool have_saved_affinity =
        (sched_getaffinity(0, sizeof(saved_affinity), &saved_affinity) == 0);
#endif
    ensure_persistent_threadpools_locked(st);

    struct ThreadpoolSessionGuard {
        EngineRuntimeState& st;
#ifdef __linux__
        cpu_set_t saved_mask;
        bool restore_mask;
#endif
        ~ThreadpoolSessionGuard() {
            if (st.threadpool != nullptr) {
                ggml_threadpool_pause(st.threadpool);
            }
            if (st.threadpool_batch != nullptr && st.threadpool_batch != st.threadpool) {
                ggml_threadpool_pause(st.threadpool_batch);
            }
#ifdef __linux__
            if (restore_mask) {
                (void)sched_setaffinity(0, sizeof(saved_mask), &saved_mask);
            }
#endif
        }
    } tp_guard{
        st
#ifdef __linux__
        , saved_affinity, have_saved_affinity
#endif
    };

    const llama_vocab* vocab = llama_model_get_vocab(st.model);
    const int32_t prompt_bytes = static_cast<int32_t>(std::strlen(prompt_utf8));
    const int32_t n_prompt_needed =
        -llama_tokenize(vocab, prompt_utf8, prompt_bytes, nullptr, 0, true, true);
    if (n_prompt_needed <= 0) {
        write_c_buf(err_buf, err_len, "llama.cpp failed to tokenize prompt");
        return -4;
    }

    std::vector<llama_token> prompt_tokens(static_cast<size_t>(n_prompt_needed));
    if (llama_tokenize(
            vocab,
            prompt_utf8,
            prompt_bytes,
            prompt_tokens.data(),
            static_cast<int32_t>(prompt_tokens.size()),
            true,
            true
        ) < 0) {
        write_c_buf(err_buf, err_len, "llama.cpp prompt tokenization failed");
        return -4;
    }

    // Truncate from the middle if prompt exceeds context window, preserving both the leading
    // BOS + system/tool instructions AND the most recent turns + generation prompt.
    const size_t decode_reserve = st.context_length > 1024 ? 512 : 64;
    const size_t max_prompt_tokens =
        st.context_length > decode_reserve ? (st.context_length - decode_reserve) : 1;
    if (prompt_tokens.size() > max_prompt_tokens) {
        if (max_prompt_tokens > 8) {
            const size_t head_keep = max_prompt_tokens / 4;
            const size_t tail_keep = max_prompt_tokens - head_keep;
            prompt_tokens.erase(
                prompt_tokens.begin() + static_cast<std::ptrdiff_t>(head_keep),
                prompt_tokens.end() - static_cast<std::ptrdiff_t>(tail_keep)
            );
        } else {
            prompt_tokens.erase(
                prompt_tokens.begin(),
                prompt_tokens.end() - static_cast<std::ptrdiff_t>(max_prompt_tokens)
            );
        }
    }

    // Reuse any matching KV-cache prefix across consecutive tool-loop turns so Android doesn't
    // re-prefill the entire conversation from token 0 on every turn.
    size_t common_prefix = 0;
    const size_t max_prefix =
        st.kv_tokens.size() < prompt_tokens.size() ? st.kv_tokens.size() : prompt_tokens.size();
    while (common_prefix < max_prefix && st.kv_tokens[common_prefix] == prompt_tokens[common_prefix]) {
        common_prefix += 1;
    }
    // Always decode at least the final prompt token so logits are freshly computed at `-1`.
    if (common_prefix >= prompt_tokens.size() && !prompt_tokens.empty()) {
        common_prefix = prompt_tokens.size() - 1;
    }

    llama_memory_t mem = llama_get_memory(st.ctx);
    if (common_prefix > 0) {
        if (llama_memory_seq_rm(mem, 0, static_cast<llama_pos>(common_prefix), -1)) {
            st.kv_tokens.resize(common_prefix);
        } else {
            llama_memory_clear(mem, true);
            st.kv_tokens.clear();
            common_prefix = 0;
        }
    } else {
        llama_memory_clear(mem, true);
        st.kv_tokens.clear();
    }

    struct BatchGuard {
        llama_batch_ext* ptr;
        ~BatchGuard() {
            if (ptr) {
                llama_batch_ext_free(ptr);
            }
        }
    } batch_guard{llama_batch_ext_init(st.ctx)};

    if (!batch_guard.ptr) {
        write_c_buf(err_buf, err_len, "llama.cpp failed to initialize batch");
        return -4;
    }

    const std::string prompt_tail = prompt_bytes > 64
        ? std::string(prompt_utf8 + (prompt_bytes - 64), 64)
        : std::string(prompt_utf8, static_cast<size_t>(prompt_bytes));

    const llama_token tok_channel_open = lookup_single_special_token(vocab, "<|channel>");
    const llama_token tok_channel_close = lookup_single_special_token(vocab, "<channel|>");
    const llama_token tok_think_open = lookup_single_special_token(vocab, "<think>");
    const llama_token tok_think_close = lookup_single_special_token(vocab, "</think>");
    const llama_token tok_tool_call_open = lookup_single_special_token(vocab, "<|tool_call>");
    const llama_token tok_tool_call_close = lookup_single_special_token(vocab, "<tool_call|>");

    // When the caller explicitly prefilled a closed empty `<think>` block with no fallback thought
    // budget (`ThinkingLevel::Off` on Qwen/DeepSeek), logit-bias `<think>` to -inf.
    // Do NOT logit-bias Gemma 4 `<|channel>` to -inf: banning `<|channel>` causes Gemma 4 to emit
    // raw chain-of-thought without `<|channel>thought`, which bypasses `thought_budget_tokens` and
    // leaks unenclosed reasoning. Instead, keep `<|channel>` observable and enforce the budget
    // state machine (closing immediately when `thought_budget_tokens == 0`).
    const bool prompt_closed_channel =
        ends_with_suffix(prompt_tail, "<|channel>thought\n<channel|>");
    const bool prompt_closed_think =
        ends_with_suffix(prompt_tail, "<think>\n\n</think>\n\n") ||
        ends_with_suffix(prompt_tail, "<think>\n</think>\n") ||
        ends_with_suffix(prompt_tail, "</think>\n\n");
    std::vector<llama_logit_bias> suppress_biases;
    if (prompt_closed_think && thought_budget_tokens == 0 && tok_think_open != LLAMA_TOKEN_NULL) {
        suppress_biases.push_back(
            llama_logit_bias{tok_think_open, -std::numeric_limits<float>::infinity()}
        );
    }

    struct SamplerGuard {
        llama_sampler* ptr;
        ~SamplerGuard() {
            if (ptr) {
                llama_sampler_free(ptr);
            }
        }
    } sampler_guard{nullptr};

    {
        auto sparams = llama_sampler_chain_default_params();
        sparams.no_perf = true;
        sampler_guard.ptr = llama_sampler_chain_init(sparams);
        if (!sampler_guard.ptr) {
            write_c_buf(err_buf, err_len, "llama.cpp failed to initialize sampler");
            return -4;
        }
        if (!suppress_biases.empty()) {
            llama_sampler_chain_add(
                sampler_guard.ptr,
                llama_sampler_init_logit_bias(
                    llama_vocab_n_tokens(vocab),
                    static_cast<int32_t>(suppress_biases.size()),
                    suppress_biases.data()
                )
            );
        }
        if (temperature <= 0.01f) {
            llama_sampler_chain_add(sampler_guard.ptr, llama_sampler_init_greedy());
        } else {
            llama_sampler_chain_add(sampler_guard.ptr, llama_sampler_init_top_k(40));
            llama_sampler_chain_add(sampler_guard.ptr, llama_sampler_init_top_p(0.95f, 1));
            llama_sampler_chain_add(sampler_guard.ptr, llama_sampler_init_min_p(0.05f, 1));
            llama_sampler_chain_add(sampler_guard.ptr, llama_sampler_init_temp(temperature));
            llama_sampler_chain_add(sampler_guard.ptr, llama_sampler_init_dist(LLAMA_DEFAULT_SEED));
        }
    }

    // 1. Prompt prefill in `st.batch_size` chunks (skipping the reused KV prefix) so abort preempts quickly.
    const auto prefill_t0 = std::chrono::steady_clock::now();
    const size_t total_prompt = prompt_tokens.size();
    const size_t chunk_cap = st.batch_size > 0 ? st.batch_size : 512;
    llama_pos n_pos = static_cast<llama_pos>(common_prefix);

    for (size_t offset = common_prefix; offset < total_prompt; offset += chunk_cap) {
        if (st.abort_requested.load(std::memory_order_acquire)) {
            st.kv_tokens.clear();
            if (out_tokens) *out_tokens = 0;
            if (out_tps) *out_tps = 0.0f;
            return 1;
        }
        const size_t chunk_len =
            (total_prompt - offset) < chunk_cap ? (total_prompt - offset) : chunk_cap;
        const bool is_last_chunk = (offset + chunk_len) >= total_prompt;
        batch_set_tokens(
            batch_guard.ptr,
            prompt_tokens.data() + offset,
            static_cast<int32_t>(chunk_len),
            n_pos,
            is_last_chunk
        );
        const int32_t rc = llama_process(st.ctx, LLAMA_PROCESS_TYPE_DECODE, batch_guard.ptr);
        if (rc != 0) {
            st.kv_tokens.clear();
            if (st.abort_requested.load(std::memory_order_acquire)) {
                if (out_tokens) *out_tokens = 0;
                if (out_tps) *out_tps = 0.0f;
                return 1;
            }
            write_c_buf(err_buf, err_len, "llama.cpp prompt prefill failed (code " + std::to_string(rc) + ")");
            return -5;
        }
        st.kv_tokens.insert(
            st.kv_tokens.end(),
            prompt_tokens.begin() + static_cast<std::ptrdiff_t>(offset),
            prompt_tokens.begin() + static_cast<std::ptrdiff_t>(offset + chunk_len)
        );
        n_pos += static_cast<llama_pos>(chunk_len);
    }

    const uint64_t prefill_elapsed_ms = static_cast<uint64_t>(
        std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::steady_clock::now() - prefill_t0
        ).count()
    );
    if (out_prompt_tokens) {
        *out_prompt_tokens = static_cast<uint32_t>(total_prompt);
    }
    if (out_prefill_ms) {
        *out_prefill_ms = prefill_elapsed_ms;
    }

    // 2. Autoregressive token decode loop (with optional thought-token budget cutoff).
    const auto t0 = std::chrono::steady_clock::now();
    const uint32_t cap = max_tokens > 0 ? max_tokens : 512;
    uint32_t generated = 0;
    bool hit_eog = false;
    std::string pending_utf8;

    const bool enforce_thought_limit =
        (thought_budget_tokens > 0) || prompt_closed_channel || prompt_closed_think;
    const uint32_t effective_thought_budget = thought_budget_tokens;
    bool in_thought = false;
    uint32_t thought_tokens = 0;
    uint32_t thought_close_injections = 0;
    std::string active_close_tag;
    std::string recent_tail;
    if (enforce_thought_limit) {
        const size_t open_think = prompt_tail.rfind("<think>");
        const size_t close_think = prompt_tail.rfind("</think>");
        const size_t open_chan = prompt_tail.rfind("<|channel>thought");
        const size_t close_chan = prompt_tail.rfind("<channel|>");
        if (open_chan != std::string::npos &&
            (close_chan == std::string::npos || close_chan < open_chan)) {
            in_thought = true;
            active_close_tag = "\n<channel|>";
        } else if (open_think != std::string::npos &&
                   (close_think == std::string::npos || close_think < open_think)) {
            in_thought = true;
            active_close_tag = "\n</think>\n";
        }
    }

    while (generated < cap && static_cast<uint32_t>(n_pos) < st.context_length) {
        if (st.abort_requested.load(std::memory_order_acquire)) {
            break;
        }

        const auto tok_start = std::chrono::steady_clock::now();
        const llama_token next_tok = llama_sampler_sample(sampler_guard.ptr, st.ctx, -1);

        if (llama_vocab_is_eog(vocab, next_tok)) {
            hit_eog = true;
            break;
        }

        const bool is_preserved_delimiter =
            next_tok != LLAMA_TOKEN_NULL &&
            (next_tok == tok_channel_open || next_tok == tok_channel_close ||
             next_tok == tok_think_open || next_tok == tok_think_close ||
             next_tok == tok_tool_call_open || next_tok == tok_tool_call_close);
        const std::string piece = token_to_piece_str(vocab, next_tok, false);
        const std::string special_piece =
            (enforce_thought_limit || (piece.empty() && is_preserved_delimiter))
                ? token_to_piece_str(vocab, next_tok, true)
                : std::string{};
        const std::string& emit_piece =
            (!piece.empty()) ? piece : (is_preserved_delimiter ? special_piece : piece);
        if (!emit_piece.empty()) {
            pending_utf8.append(emit_piece);
            const size_t emit_len = valid_utf8_prefix_len(pending_utf8);
            if (emit_len > 0) {
                const std::string valid_chunk = pending_utf8.substr(0, emit_len);
                if (on_token_cb) {
                    on_token_cb(valid_chunk.c_str(), user_data);
                }
                pending_utf8.erase(0, emit_len);
            }
        }
        bool just_opened_thought = false;
        if (enforce_thought_limit) {
            // Inspect special-token-aware pieces and resolved token IDs so Gemma 4 `<|channel>`
            // (a control token omitted when `special = false`) still trips thought limits.
            if (!special_piece.empty()) {
                recent_tail.append(special_piece);
                if (recent_tail.size() > 64) {
                    recent_tail.erase(0, recent_tail.size() - 64);
                }
            }
            if (!in_thought) {
                if (recent_tail.find("<|channel>thought") != std::string::npos) {
                    in_thought = true;
                    const bool immediate_close =
                        (effective_thought_budget == 0) ||
                        (thought_tokens >= effective_thought_budget);
                    active_close_tag =
                        (immediate_close && ends_with_suffix(special_piece, "\n"))
                            ? "<channel|>"
                            : "\n<channel|>";
                    recent_tail.clear();
                    just_opened_thought = true;
                } else if ((tok_think_open != LLAMA_TOKEN_NULL && next_tok == tok_think_open) ||
                           recent_tail.find("<think>") != std::string::npos) {
                    in_thought = true;
                    const bool immediate_close =
                        (effective_thought_budget == 0) ||
                        (thought_tokens >= effective_thought_budget);
                    active_close_tag =
                        (immediate_close && ends_with_suffix(special_piece, "\n"))
                            ? "</think>\n"
                            : "\n</think>\n";
                    recent_tail.clear();
                    just_opened_thought = true;
                }
            } else {
                if ((tok_channel_close != LLAMA_TOKEN_NULL && next_tok == tok_channel_close) ||
                    (tok_think_close != LLAMA_TOKEN_NULL && next_tok == tok_think_close) ||
                    (tok_tool_call_open != LLAMA_TOKEN_NULL && next_tok == tok_tool_call_open) ||
                    recent_tail.find("<channel|>") != std::string::npos ||
                    recent_tail.find("</think>") != std::string::npos ||
                    recent_tail.find("<|tool_call>") != std::string::npos) {
                    in_thought = false;
                    recent_tail.clear();
                }
            }
        }

        generated += 1;

        if (generated >= cap || static_cast<uint32_t>(n_pos + 1) >= st.context_length) {
            break;
        }
        if (st.abort_requested.load(std::memory_order_acquire)) {
            break;
        }

        batch_set_tokens(batch_guard.ptr, &next_tok, 1, n_pos, true);
        const int32_t rc = llama_process(st.ctx, LLAMA_PROCESS_TYPE_DECODE, batch_guard.ptr);
        if (rc != 0) {
            st.kv_tokens.clear();
            if (st.abort_requested.load(std::memory_order_acquire)) {
                break;
            }
            write_c_buf(err_buf, err_len, "llama.cpp token decode failed (code " + std::to_string(rc) + ")");
            return -6;
        }
        st.kv_tokens.push_back(next_tok);
        n_pos += 1;

        // If a reasoning/thought block exceeds `effective_thought_budget` (or reopens after the
        // budget is exhausted / under a closed empty channel), cleanly inject its closing tag into
        // both the KV state and token stream so the model transitions to its concise visible answer.
        if (enforce_thought_limit && in_thought && thought_close_injections < 4) {
            if (!just_opened_thought) {
                thought_tokens += 1;
            }
            const bool utf8_ready =
                pending_utf8.empty() || (thought_tokens >= effective_thought_budget + 4);
            if (thought_tokens >= effective_thought_budget && utf8_ready &&
                !active_close_tag.empty()) {
                if (!pending_utf8.empty()) {
                    pending_utf8.clear();
                }
                const int32_t n_close_needed = -llama_tokenize(
                    vocab,
                    active_close_tag.c_str(),
                    static_cast<int32_t>(active_close_tag.size()),
                    nullptr,
                    0,
                    false,
                    true
                );
                if (n_close_needed > 0 &&
                    static_cast<uint32_t>(n_pos + n_close_needed) < st.context_length) {
                    std::vector<llama_token> close_toks(static_cast<size_t>(n_close_needed));
                    if (llama_tokenize(
                            vocab,
                            active_close_tag.c_str(),
                            static_cast<int32_t>(active_close_tag.size()),
                            close_toks.data(),
                            static_cast<int32_t>(close_toks.size()),
                            false,
                            true
                        ) > 0) {
                        batch_set_tokens(
                            batch_guard.ptr,
                            close_toks.data(),
                            static_cast<int32_t>(close_toks.size()),
                            n_pos,
                            true
                        );
                        if (llama_process(st.ctx, LLAMA_PROCESS_TYPE_DECODE, batch_guard.ptr) == 0) {
                            st.kv_tokens.insert(
                                st.kv_tokens.end(),
                                close_toks.begin(),
                                close_toks.end()
                            );
                            n_pos += static_cast<llama_pos>(close_toks.size());
                            if (on_token_cb) {
                                on_token_cb(active_close_tag.c_str(), user_data);
                            }
                            generated += static_cast<uint32_t>(close_toks.size());
                            in_thought = false;
                            thought_close_injections += 1;
                            recent_tail.clear();
                        }
                    }
                }
            }
        }

        // Thermal token-rate pacing in 5ms abort-checked slices, polling the live atomic
        // interval so thermal throttling can engage or relax mid-turn before hitting 40C.
        const uint32_t active_interval_us =
            st.live_min_token_interval_us.load(std::memory_order_acquire);
        if (active_interval_us > 0) {
            const auto tok_elapsed_us = std::chrono::duration_cast<std::chrono::microseconds>(
                                            std::chrono::steady_clock::now() - tok_start
            )
                                            .count();
            if (tok_elapsed_us < static_cast<int64_t>(active_interval_us)) {
                uint32_t remaining_us =
                    active_interval_us - static_cast<uint32_t>(tok_elapsed_us);
                while (remaining_us > 0) {
                    if (st.abort_requested.load(std::memory_order_acquire)) {
                        break;
                    }
                    const uint32_t current_target_us =
                        st.live_min_token_interval_us.load(std::memory_order_acquire);
                    if (current_target_us == 0) {
                        break;
                    }
                    const uint32_t chunk = remaining_us > 5000 ? 5000 : remaining_us;
                    std::this_thread::sleep_for(std::chrono::microseconds(chunk));
                    remaining_us -= chunk;
                }
            }
        }
    }

    const auto elapsed_us = std::chrono::duration_cast<std::chrono::microseconds>(
                                std::chrono::steady_clock::now() - t0
    )
                                .count();
    const float elapsed_s = elapsed_us > 1000 ? (static_cast<float>(elapsed_us) / 1e6f) : 0.001f;
    const bool aborted = st.abort_requested.load(std::memory_order_acquire);
    const bool truncated =
        !aborted && !hit_eog && (generated >= cap || static_cast<uint32_t>(n_pos) >= st.context_length);
    if (out_tokens) {
        *out_tokens = generated;
    }
    if (out_tps) {
        *out_tps = generated > 0 ? (static_cast<float>(generated) / elapsed_s) : 0.0f;
    }
    if (out_truncated) {
        *out_truncated = truncated ? 1 : 0;
    }

    if (aborted) {
        st.kv_tokens.clear();
    }
    return aborted ? 1 : 0;
#else
    (void)temperature;
    (void)thought_budget_tokens;
    if (!st.model_loaded.load(std::memory_order_acquire)) {
        write_c_buf(err_buf, err_len, "no GGUF model loaded in NDK/JNI engine");
        return -2;
    }

    st.abort_requested.store(false, std::memory_order_release);
    st.live_min_token_interval_us.store(min_token_interval_us, std::memory_order_release);
    const std::string prompt(prompt_utf8);
    if (out_prompt_tokens) {
        *out_prompt_tokens = static_cast<uint32_t>(std::max<size_t>(1, prompt.size() / 4));
    }
    if (out_prefill_ms) {
        *out_prefill_ms = 1;
    }
    const std::vector<std::string> pieces = build_streaming_pieces(prompt);

    uint32_t base_delay_us = 8000; // ~125 tok/s default unless overridden or thermally throttled
    if (const char* env_delay_ms = std::getenv("SYMPHONY_ANDROID_JNI_TOKEN_DELAY_MS")) {
        const long ms = std::strtol(env_delay_ms, nullptr, 10);
        if (ms >= 0 && ms <= 2000) {
            base_delay_us = static_cast<uint32_t>(ms * 1000);
        }
    }

    const char* wake_flag_path = std::getenv("SYMPHONY_JNI_STARTED_FLAG_PATH");
    const auto t0 = std::chrono::steady_clock::now();
    uint32_t generated = 0;
    const uint32_t cap = max_tokens > 0 ? max_tokens : 512;
    bool hit_cap = false;

    for (const std::string& piece : pieces) {
        if (generated >= cap) {
            hit_cap = true;
            break;
        }
        if (st.abort_requested.load(std::memory_order_acquire) ||
            !st.model_loaded.load(std::memory_order_acquire)) {
            break;
        }

        if (on_token_cb) {
            on_token_cb(piece.c_str(), user_data);
        }
        generated += 1;

        if (generated == 1 && wake_flag_path && wake_flag_path[0] != '\0') {
            std::ofstream flag_out(wake_flag_path, std::ios::trunc);
            flag_out << "started";
        }

        // Sleep in small 5ms slices so `symphony_ndk_llama_abort()` preempts in <10ms and
        // mid-turn `symphony_ndk_llama_set_min_token_interval_us()` updates apply immediately.
        const uint32_t live_interval_us =
            st.live_min_token_interval_us.load(std::memory_order_acquire);
        const uint32_t step_us =
            live_interval_us > base_delay_us ? live_interval_us : base_delay_us;
        uint32_t remaining_us = step_us;
        while (remaining_us > 0) {
            if (st.abort_requested.load(std::memory_order_acquire) ||
                !st.model_loaded.load(std::memory_order_acquire)) {
                break;
            }
            const uint32_t chunk = remaining_us > 5000 ? 5000 : remaining_us;
            std::this_thread::sleep_for(std::chrono::microseconds(chunk));
            remaining_us -= chunk;
        }
    }

    const auto elapsed_us = std::chrono::duration_cast<std::chrono::microseconds>(
                                std::chrono::steady_clock::now() - t0
    )
                                .count();
    const float elapsed_s = elapsed_us > 1000 ? (static_cast<float>(elapsed_us) / 1e6f) : 0.001f;
    if (out_tokens) {
        *out_tokens = generated;
    }
    if (out_tps) {
        *out_tps = generated > 0 ? (static_cast<float>(generated) / elapsed_s) : 0.0f;
    }
    if (out_truncated) {
        *out_truncated = hit_cap ? 1 : 0;
    }

    return st.abort_requested.load(std::memory_order_acquire) ? 1 : 0;
#endif
}

SYMPHONY_EXPORT int32_t symphony_ndk_llama_generate_stream(
    const char* prompt_utf8,
    float temperature,
    uint32_t max_tokens,
    uint32_t min_token_interval_us,
    void (*on_token_cb)(const char* piece_utf8, void* user_data),
    void* user_data,
    uint32_t* out_tokens,
    float* out_tps,
    char* err_buf,
    size_t err_len
) {
    return symphony_ndk_llama_generate_stream_ex(
        prompt_utf8,
        temperature,
        max_tokens,
        min_token_interval_us,
        0,
        on_token_cb,
        user_data,
        nullptr,
        nullptr,
        out_tokens,
        out_tps,
        nullptr,
        err_buf,
        err_len
    );
}

// ============================================================================
// 2. Android JNI Exports for Kotlin `dev.knoir.symphony.LlamaJniBridge`
// ============================================================================

#ifdef __ANDROID__
SYMPHONY_EXPORT jstring JNICALL
Java_dev_knoir_symphony_LlamaJniBridge_nativeProbeBackend(JNIEnv* env, jobject /*thiz*/) {
    char gpu_buf[128] = {0};
    const int32_t code = symphony_ndk_llama_probe_backend(gpu_buf, sizeof(gpu_buf));
    const std::string tag = (code == 1 ? std::string("vulkan:") : std::string("cpu_neon:")) + gpu_buf;
    return env->NewStringUTF(tag.c_str());
}

SYMPHONY_EXPORT jboolean JNICALL
Java_dev_knoir_symphony_LlamaJniBridge_nativeIsModelLoaded(JNIEnv* /*env*/, jobject /*thiz*/) {
    return symphony_ndk_llama_is_loaded() != 0 ? JNI_TRUE : JNI_FALSE;
}

SYMPHONY_EXPORT void JNICALL
Java_dev_knoir_symphony_LlamaJniBridge_nativeAbortActiveDecode(JNIEnv* /*env*/, jobject /*thiz*/) {
    symphony_ndk_llama_abort();
}

SYMPHONY_EXPORT jboolean JNICALL
Java_dev_knoir_symphony_LlamaJniBridge_nativeUnloadModel(JNIEnv* /*env*/, jobject /*thiz*/) {
    return symphony_ndk_llama_unload_model() == 0 ? JNI_TRUE : JNI_FALSE;
}
#endif
