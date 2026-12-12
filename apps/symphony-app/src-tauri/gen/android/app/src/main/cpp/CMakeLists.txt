cmake_minimum_required(VERSION 3.22.1)
project(symphony_llama_jni LANGUAGES C CXX)

set(CMAKE_C_STANDARD 11)
set(CMAKE_C_STANDARD_REQUIRED ON)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

# Upstream llama.cpp source integration:
# 1. Explicit -DLLAMA_CPP_DIR=/path/to/llama.cpp
# 2. Local checkout at <repo>/third_party/llama.cpp (populated by scripts/build-android-arm64.sh)
# 3. Automatic FetchContent fallback for Android builds when neither is present.
set(LLAMA_CPP_DIR "" CACHE PATH "Optional path to upstream llama.cpp checkout")
set(SYMPHONY_LLAMA_CPP_TAG "v1.1.1" CACHE STRING "Pinned ggml-org/llama.cpp git tag for Android builds")
set(SYMPHONY_ANDROID_ARM_ARCH "armv8.2-a+fp16+dotprod" CACHE STRING "ARM64 architecture flags for Android ggml-cpu")

get_filename_component(SYMPHONY_REPO_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../../../../../../../../.." ABSOLUTE)
if(NOT LLAMA_CPP_DIR AND EXISTS "${SYMPHONY_REPO_ROOT}/third_party/llama.cpp/CMakeLists.txt")
    set(LLAMA_CPP_DIR "${SYMPHONY_REPO_ROOT}/third_party/llama.cpp")
endif()

add_library(symphony_llama_jni SHARED
    symphony_llama_jni.cpp
)

if(CMAKE_SYSTEM_PROCESSOR MATCHES "aarch64|arm64")
    target_compile_options(symphony_llama_jni PRIVATE -O3 -ffast-math)
endif()

if(ANDROID AND NOT (LLAMA_CPP_DIR AND EXISTS "${LLAMA_CPP_DIR}/CMakeLists.txt"))
    include(FetchContent)
    message(STATUS "Symphony Android NDK: Fetching upstream llama.cpp (${SYMPHONY_LLAMA_CPP_TAG}) via FetchContent")
    FetchContent_Declare(
        llama_cpp
        GIT_REPOSITORY https://github.com/ggml-org/llama.cpp.git
        GIT_TAG "${SYMPHONY_LLAMA_CPP_TAG}"
        GIT_SHALLOW TRUE
    )
    FetchContent_GetProperties(llama_cpp)
    if(NOT llama_cpp_POPULATED)
        FetchContent_Populate(llama_cpp)
    endif()
    set(LLAMA_CPP_DIR "${llama_cpp_SOURCE_DIR}")
endif()

if(LLAMA_CPP_DIR AND EXISTS "${LLAMA_CPP_DIR}/CMakeLists.txt")
    message(STATUS "Symphony Android NDK: Linking upstream llama.cpp statically from ${LLAMA_CPP_DIR}")
    set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_TESTS OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_TOOLS OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_SERVER OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_COMMON OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_APP OFF CACHE BOOL "" FORCE)
    set(LLAMA_OPENSSL OFF CACHE BOOL "" FORCE)
    set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
    set(GGML_OPENMP OFF CACHE BOOL "" FORCE)
    set(GGML_LLAMAFILE OFF CACHE BOOL "" FORCE)
    set(GGML_BACKEND_DL OFF CACHE BOOL "" FORCE)
    set(GGML_CPU_ALL_VARIANTS OFF CACHE BOOL "" FORCE)
    if(ANDROID AND ANDROID_ABI STREQUAL "arm64-v8a")
        set(GGML_SYSTEM_ARCH "ARM" CACHE STRING "" FORCE)
        if(SYMPHONY_ANDROID_ARM_ARCH)
            set(GGML_CPU_ARM_ARCH "${SYMPHONY_ANDROID_ARM_ARCH}" CACHE STRING "" FORCE)
        endif()
    endif()
    add_subdirectory("${LLAMA_CPP_DIR}" "${CMAKE_CURRENT_BINARY_DIR}/llama_cpp_build" EXCLUDE_FROM_ALL)
    target_compile_definitions(symphony_llama_jni PRIVATE SYMPHONY_HAS_STATIC_LLAMA_CPP=1)
    target_include_directories(symphony_llama_jni PRIVATE "${LLAMA_CPP_DIR}/include" "${LLAMA_CPP_DIR}/ggml/include")
    target_link_libraries(symphony_llama_jni PRIVATE llama ggml)
endif()

if(ANDROID)
    find_library(ANDROID_LOG_LIB log)
    find_library(ANDROID_DL_LIB dl)
    target_link_libraries(symphony_llama_jni PRIVATE ${ANDROID_LOG_LIB} ${ANDROID_DL_LIB})
else()
    target_link_libraries(symphony_llama_jni PRIVATE ${CMAKE_DL_LIBS})
endif()
