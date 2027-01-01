# LibRaw as a shared library, made in the same way on every system. Its own files
# need a different tool on each, and on Windows leave out OpenMP. cmake -DSOURCE=<unpacked LibRaw>
cmake_minimum_required(VERSION 3.22)
project(raw LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
find_package(OpenMP REQUIRED COMPONENTS CXX)
find_package(JPEG REQUIRED)
find_package(ZLIB REQUIRED)

file(GLOB_RECURSE SOURCES "${SOURCE}/src/*.cpp")
# Each of these stands in for others, without what they do.
list(FILTER SOURCES EXCLUDE REGEX "_ph\\.cpp$")

# The name of the thread-safe build elsewhere.
add_library(raw_r SHARED ${SOURCES})
target_include_directories(raw_r PRIVATE "${SOURCE}")
target_compile_definitions(raw_r PRIVATE LIBRAW_BUILDLIB USE_JPEG USE_JPEG8 USE_ZLIB)
target_link_libraries(raw_r PRIVATE OpenMP::OpenMP_CXX JPEG::JPEG ZLIB::ZLIB)
if(WIN32)
  target_link_libraries(raw_r PRIVATE ws2_32)
else()
  set_target_properties(raw_r PROPERTIES VERSION 25.0.0 SOVERSION 25)
endif()
if(MSVC)
  target_compile_options(raw_r PRIVATE /w /EHsc)
  target_compile_definitions(raw_r PRIVATE _CRT_SECURE_NO_WARNINGS)
else()
  target_compile_options(raw_r PRIVATE -w)
endif()
if(UNIX AND NOT APPLE)
  # Keeps its own copies of zlib and libjpeg from being taken for the system's.
  target_link_options(raw_r PRIVATE -Wl,--exclude-libs,ALL)
endif()

install(TARGETS raw_r)
install(DIRECTORY "${SOURCE}/libraw" DESTINATION include)
