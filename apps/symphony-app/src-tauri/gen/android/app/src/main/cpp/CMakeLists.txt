cmake_minimum_required(VERSION 3.22.1)
project(symphony_llama_jni LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

# Optional full upstream llama.cpp source integration:
# Pass -DLLAMA_CPP_DIR=/path/to/llama.cpp (or place checkout at third_party/llama.cpp)
# to statically/dynamically link ggml + llama (Vulkan + ARMv8 NEON/dotprod) into the APK.
set(LLAMA_CPP_DIR "" CACHE PATH "Optional path to upstream llama.cpp checkout")
if(NOT LLAMA_CPP_DIR AND EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/../../../../../../../../third_party/llama.cpp/CMakeLists.txt")
    set(LLAMA_CPP_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../../../../../../../third_party/llama.cpp")
endif()

add_library(symphony_llama_jni SHARED
    symphony_llama_jni.cpp
)

if(CMAKE_SYSTEM_PROCESSOR MATCHES "aarch64|arm64")
    target_compile_options(symphony_llama_jni PRIVATE -O3 -ffast-math)
endif()

if(LLAMA_CPP_DIR AND EXISTS "${LLAMA_CPP_DIR}/CMakeLists.txt")
    message(STATUS "Symphony Android NDK: Linking upstream llama.cpp from ${LLAMA_CPP_DIR}")
    set(LLAMA_BUILD_TESTS OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
    set(LLAMA_BUILD_SERVER OFF CACHE BOOL "" FORCE)
    set(GGML_OPENMP OFF CACHE BOOL "" FORCE)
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
