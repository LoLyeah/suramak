# M14a — Windows static-CRT toolchain file (plan D4).
#
# Reached through the `CMAKE_TOOLCHAIN_FILE` environment variable, which both
# cmake-rs (libopus via opusic-sys) and whisper-rs-sys (whisper.cpp) honour, so
# every CMake-built C dependency of the workspace sees it. A strict no-op on
# non-Windows hosts — Linux and macOS builds are untouched even if the variable
# is set (and `scripts/android/build.sh` exports its own NDK toolchain file,
# which wins over the environment because cargo/CI only set this one there).
#
# Why it exists: Rust is compiled with `-C target-feature=+crt-static`
# (`.cargo/config.toml`), so the C objects must use the static CRT (`/MT`) too.
# A mismatch is a hard `LNK2038: mismatch detected for 'RuntimeLibrary'` at link
# time, and any surviving VCRUNTIME/MSVCP import fails the CI `dumpbin` step.

if(NOT CMAKE_HOST_SYSTEM_NAME STREQUAL "Windows")
  return()
endif()

# CMake's own switch — whisper.cpp + ggml. The CI job also exports
# `CMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded` as an environment variable, which
# whisper-rs-sys forwards as a CMake define; this is the same value.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded" CACHE STRING "" FORCE)

# libopus overrides `CMAKE_MSVC_RUNTIME_LIBRARY` from its own option
# (opus/CMakeLists.txt: `if(OPUS_STATIC_RUNTIME) set(CMAKE_MSVC_RUNTIME_LIBRARY
# "MultiThreaded")`), and opusic-sys forwards no `CMAKE_*` environment
# variables, so this file is the only way to reach that switch.
set(OPUS_STATIC_RUNTIME ON CACHE BOOL "" FORCE)

# Ninja + MSVC needs `cl.exe` discoverable by CMake itself (it is not on PATH
# unless the Visual Studio developer environment is active, which the runners
# do not activate). Defining a toolchain file makes cmake-rs skip its own
# `-DCMAKE_C_COMPILER=<cl>` hint (cmake-rs only passes that hint when no
# toolchain file is defined), and opusic-sys picks Ninja whenever `ninja`
# exists — as it does on the GitHub windows runners. So locate cl.exe here:
# first on PATH, then in a standard Visual Studio (2022, 2025, or 18) install
# across ProgramFiles, ProgramW6432, and ProgramFiles(x86). If neither finds
# it, CMake's own detection runs exactly as it would have without this block.
# `link.exe`/`lib.exe` live next to `cl.exe`, so the MSVC platform modules
# resolve the rest from the compiler path.
if(CMAKE_GENERATOR MATCHES "Ninja" AND NOT CMAKE_C_COMPILER)
  find_program(MSVC_CL NAMES cl.exe)
  if(NOT MSVC_CL)
    set(MSVC_CL_CANDIDATES "")
    foreach(PF_VAR IN ITEMS "ProgramFiles" "ProgramW6432" "ProgramFiles(x86)")
      if(DEFINED ENV{${PF_VAR}} AND NOT "$ENV{${PF_VAR}}" STREQUAL "")
        foreach(VS_VER IN ITEMS "2022" "2025" "18")
          file(GLOB _MSVC_FOUND
            "$ENV{${PF_VAR}}/Microsoft Visual Studio/${VS_VER}/*/VC/Tools/MSVC/*/bin/Hostx64/x64/cl.exe")
          if(_MSVC_FOUND)
            list(APPEND MSVC_CL_CANDIDATES ${_MSVC_FOUND})
          endif()
        endforeach()
      endif()
    endforeach()
    if(MSVC_CL_CANDIDATES)
      list(LENGTH MSVC_CL_CANDIDATES MSVC_CL_COUNT)
      math(EXPR MSVC_CL_LAST "${MSVC_CL_COUNT} - 1")
      list(GET MSVC_CL_CANDIDATES ${MSVC_CL_LAST} MSVC_CL)
    endif()
  endif()
  if(MSVC_CL)
    message(STATUS "suramak: Ninja + MSVC — using cl.exe at ${MSVC_CL}")
    set(CMAKE_C_COMPILER "${MSVC_CL}" CACHE FILEPATH "" FORCE)
    set(CMAKE_CXX_COMPILER "${MSVC_CL}" CACHE FILEPATH "" FORCE)
  endif()
endif()

# M29.1: Vulkan SDK 1.4.370+ (shaderc 2026+) rejects duplicate
# `OpExecutionMode %main RoundingModeRTE 16` emitted when `copy_to_quant.comp`
# includes `rte.glsl` both directly and via `generic_binary_head.glsl`.
# `whisper-rs-sys 0.15.0`'s bundled `whisper.cpp` predates the upstream include
# guard in `rte.glsl`. Patch the writable copy inside Cargo's `OUT_DIR` before
# `vulkan-shaders-gen` runs (strict no-op once upstream ships the guard).
set(_SURAMAK_RTE_GLSL "${CMAKE_SOURCE_DIR}/ggml/src/ggml-vulkan/vulkan-shaders/rte.glsl")
if(EXISTS "${_SURAMAK_RTE_GLSL}")
  file(READ "${_SURAMAK_RTE_GLSL}" _SURAMAK_RTE_CONTENT)
  string(FIND "${_SURAMAK_RTE_CONTENT}" "RTE_GLSL" _SURAMAK_RTE_GUARDED)
  if(_SURAMAK_RTE_GUARDED EQUAL -1)
    message(STATUS "suramak: adding include guard to ${_SURAMAK_RTE_GLSL} for shaderc 2026+ compatibility")
    file(WRITE "${_SURAMAK_RTE_GLSL}"
      "#ifndef RTE_GLSL\n#define RTE_GLSL\n${_SURAMAK_RTE_CONTENT}\n#endif // RTE_GLSL\n")
  endif()
endif()

# M29.1: Keep `vulkan-shaders-gen`'s ExternalProject paths under Windows's
# 260-char MAX_PATH limit when building with Visual Studio / MSBuild. Without
# explicit short PREFIX/BINARY_DIR overrides, MSBuild's FileTracker (`FTK1011`)
# exceeds 260 chars inside `ggml/src/ggml-vulkan/vulkan-shaders-gen-prefix/src/
# vulkan-shaders-gen-build/CMakeFiles/CMakeScratch/.../*.tlog`.
set(_SURAMAK_VK_CMAKE "${CMAKE_SOURCE_DIR}/ggml/src/ggml-vulkan/CMakeLists.txt")
if(EXISTS "${_SURAMAK_VK_CMAKE}")
  file(READ "${_SURAMAK_VK_CMAKE}" _SURAMAK_VK_CMAKE_CONTENT)
  string(FIND "${_SURAMAK_VK_CMAKE_CONTENT}" "SURAMAK_SHORT_EP_DIR" _SURAMAK_VK_PATCHED)
  if(_SURAMAK_VK_PATCHED EQUAL -1)
    string(REPLACE
      "    ExternalProject_Add(\n        vulkan-shaders-gen\n        SOURCE_DIR \${CMAKE_CURRENT_SOURCE_DIR}/vulkan-shaders"
      "    # SURAMAK_SHORT_EP_DIR\n    ExternalProject_Add(\n        vulkan-shaders-gen\n        PREFIX \"\${CMAKE_BINARY_DIR}/v\"\n        TMP_DIR \"\${CMAKE_BINARY_DIR}/v/t\"\n        STAMP_DIR \"\${CMAKE_BINARY_DIR}/v/s\"\n        BINARY_DIR \"\${CMAKE_BINARY_DIR}/v/b\"\n        SOURCE_DIR \${CMAKE_CURRENT_SOURCE_DIR}/vulkan-shaders"
      _SURAMAK_VK_CMAKE_NEW
      "${_SURAMAK_VK_CMAKE_CONTENT}")
    if(NOT _SURAMAK_VK_CMAKE_NEW STREQUAL _SURAMAK_VK_CMAKE_CONTENT)
      message(STATUS "suramak: shortening vulkan-shaders-gen ExternalProject dirs in ${_SURAMAK_VK_CMAKE} (MAX_PATH / FTK1011)")
      file(WRITE "${_SURAMAK_VK_CMAKE}" "${_SURAMAK_VK_CMAKE_NEW}")
    endif()
  endif()
endif()
