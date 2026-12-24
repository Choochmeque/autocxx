# Copyright 2026 Vladimir Pankratov
#
# Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
# https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
# <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
# option. This file may not be copied, modified, or distributed
# except according to those terms.

# Builds the autocxx-clang extractor against an installed LLVM 22:
#
#   cmake -S clang/extractor -B <build dir> -DCMAKE_BUILD_TYPE=Release \
#         -DCMAKE_PREFIX_PATH=<LLVM prefix>
#   cmake --build <build dir>

cmake_minimum_required(VERSION 3.20)
# C as well: LLVM's CMake package runs C checks.
project(autocxx_clang C CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

option(AUTOCXX_CLANG_WERROR "Treat compiler warnings as errors" OFF)

find_package(LLVM REQUIRED CONFIG)
find_package(Clang REQUIRED CONFIG)
if(NOT LLVM_VERSION_MAJOR EQUAL 22)
  message(FATAL_ERROR "autocxx-clang supports LLVM 22 only, found LLVM ${LLVM_PACKAGE_VERSION} at ${LLVM_DIR}; set CMAKE_PREFIX_PATH to an LLVM 22 installation")
endif()
message(STATUS "LLVM ${LLVM_PACKAGE_VERSION} from ${LLVM_DIR}")

# The workspace version, so that the tool reports the release it belongs to.
file(STRINGS "${CMAKE_CURRENT_SOURCE_DIR}/../../Cargo.toml" WORKSPACE_VERSION REGEX "^version = \"[^\"]+\"" LIMIT_COUNT 1)
if(NOT WORKSPACE_VERSION MATCHES "\"([^\"]+)\"")
  message(FATAL_ERROR "no workspace version in ${CMAKE_CURRENT_SOURCE_DIR}/../../Cargo.toml")
endif()
set(AUTOCXX_CLANG_VERSION "${CMAKE_MATCH_1}")

# Builtin headers of the same LLVM, used when none sit beside the executable.
set(DEFAULT_RESOURCE_DIR "${LLVM_LIBRARY_DIR}/clang/${LLVM_VERSION_MAJOR}")

add_executable(autocxx-clang
  src/main.cpp
  src/request.cpp
  src/extract.cpp)
target_include_directories(autocxx-clang SYSTEM PRIVATE ${LLVM_INCLUDE_DIRS} ${CLANG_INCLUDE_DIRS})
separate_arguments(LLVM_DEFINITIONS_LIST NATIVE_COMMAND ${LLVM_DEFINITIONS})
target_compile_definitions(autocxx-clang PRIVATE
  ${LLVM_DEFINITIONS_LIST}
  AUTOCXX_CLANG_VERSION="${AUTOCXX_CLANG_VERSION}"
  AUTOCXX_CLANG_DEFAULT_RESOURCE_DIR="${DEFAULT_RESOURCE_DIR}")

if(MSVC)
  # The official Windows libraries are built by clang-cl; a cl-built tool
  # crashes on the first standard library header.
  if(NOT CMAKE_CXX_COMPILER_ID STREQUAL "Clang")
    message(FATAL_ERROR "build the extractor with clang-cl on Windows")
  endif()
  # LLVM's static release libraries: static runtime, no RTTI, no exceptions.
  set_property(TARGET autocxx-clang PROPERTY MSVC_RUNTIME_LIBRARY MultiThreaded)
  target_compile_options(autocxx-clang PRIVATE /W4 /GR- /EHs-c-)
  # The stack clang.exe itself gets; deep templates need it.
  target_link_options(autocxx-clang PRIVATE /STACK:10000000)
  if(AUTOCXX_CLANG_WERROR)
    target_compile_options(autocxx-clang PRIVATE /WX)
  endif()
  # The official libraries name the DIA SDK at the path of the machine that
  # built them. Use the one of the Visual Studio in use, same architecture.
  if(TARGET LLVMDebugInfoPDB)
    get_target_property(pdb_link LLVMDebugInfoPDB INTERFACE_LINK_LIBRARIES)
    set(pdb_link_here)
    foreach(entry IN LISTS pdb_link)
      if(entry MATCHES "/DIA SDK/(lib/(.*/)?diaguids\\.lib)$" AND NOT EXISTS "${entry}")
        set(dia_lib "${CMAKE_MATCH_1}")
        if(NOT DEFINED ENV{VSINSTALLDIR})
          message(FATAL_ERROR "LLVM needs ${entry}: configure in a Visual Studio developer environment, where VSINSTALLDIR names the DIA SDK")
        endif()
        file(TO_CMAKE_PATH "$ENV{VSINSTALLDIR}" vs_dir)
        string(REGEX REPLACE "/$" "" vs_dir "${vs_dir}")
        set(entry "${vs_dir}/DIA SDK/${dia_lib}")
        if(NOT EXISTS "${entry}")
          message(FATAL_ERROR "LLVM needs the DIA SDK library, not found at ${entry}")
        endif()
      endif()
      list(APPEND pdb_link_here "${entry}")
    endforeach()
    set_property(TARGET LLVMDebugInfoPDB PROPERTY INTERFACE_LINK_LIBRARIES "${pdb_link_here}")
  endif()
else()
  target_compile_options(autocxx-clang PRIVATE -Wall -Wextra -fno-rtti -fno-exceptions)
  if(AUTOCXX_CLANG_WERROR)
    target_compile_options(autocxx-clang PRIVATE -Werror)
  endif()
endif()

# The two shared libraries when the installation has them, the component
# libraries otherwise; never a mix, which would load LLVM twice.
if(TARGET clang-cpp AND TARGET LLVM)
  target_link_libraries(autocxx-clang PRIVATE clang-cpp LLVM)
else()
  # Their interface brings the LLVM libraries they need.
  target_link_libraries(autocxx-clang PRIVATE
    clangTooling clangFrontend clangDriver clangSerialization clangParse clangSema
    clangAnalysis clangEdit clangAST clangIndex clangLex clangBasic)
  # The official macOS archives ship these as LLVM bitcode, which Xcode's
  # linker reads only through the libLTO of the same LLVM.
  set(LLVM_LTO_LIBRARY "${LLVM_LIBRARY_DIR}/libLTO.dylib")
  if(APPLE AND CMAKE_CXX_COMPILER_ID STREQUAL "AppleClang" AND EXISTS "${LLVM_LTO_LIBRARY}")
    target_link_options(autocxx-clang PRIVATE "LINKER:-lto_library,${LLVM_LTO_LIBRARY}")
  endif()
endif()
