cmake_minimum_required(VERSION 3.20)
project(ito_lt LANGUAGES C CXX)

# Keep the ABI, Boost and torrent-rasterbar on the same compiler settings.
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
set(CMAKE_ARCHIVE_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/lib")
set(CMAKE_FIND_PACKAGE_PREFER_CONFIG OFF)
list(PREPEND CMAKE_MODULE_PATH "${CMAKE_CURRENT_SOURCE_DIR}/cmake")
file(READ "${CMAKE_CURRENT_SOURCE_DIR}/sources.lock" sources)
string(JSON ITO_BOOST_DIRECTORY GET "${sources}" boost directory)
string(JSON tag GET "${sources}" libtorrent tag)
set(ITO_BOOST_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../../target/native-src/${ITO_BOOST_DIRECTORY}")

# Upstream probes crypto packages even with peer encryption disabled.
foreach(package IN ITEMS OpenSSL GnuTLS LibGcrypt)
    set(CMAKE_DISABLE_FIND_PACKAGE_${package} ON)
endforeach()
foreach(feature IN ITEMS BUILD_SHARED_LIBS static_runtime deprecated-functions dht i2p
        logging encryption gnutls mutable-torrents developer-options python-bindings
        python-egg-info python-install-system-dir build_tests build_examples build_tools)
    set(${feature} OFF CACHE BOOL "Ito native configuration" FORCE)
endforeach()
foreach(feature IN ITEMS exceptions extensions streaming)
    set(${feature} ON CACHE BOOL "Ito native configuration" FORCE)
endforeach()

if(ITO_SANITIZER)
    if(NOT CMAKE_SYSTEM_NAME STREQUAL "Linux" OR NOT CMAKE_CXX_COMPILER_ID STREQUAL "GNU"
       OR NOT ITO_SANITIZER MATCHES "^(address|undefined)$")
        message(FATAL_ERROR "Sanitizers require Linux GCC and address or undefined")
    endif()
    add_compile_options(-fsanitize=${ITO_SANITIZER} -fno-omit-frame-pointer
                        -fno-sanitize-recover=all -O1)
    add_link_options(-fsanitize=${ITO_SANITIZER})
endif()

add_subdirectory(vendor/libtorrent EXCLUDE_FROM_ALL)
get_target_property(upstream_version torrent-rasterbar VERSION)
if(NOT "v${upstream_version}" STREQUAL tag)
    message(FATAL_ERROR "libtorrent headers do not match sources.lock")
endif()
add_library(ito_lt STATIC cpp/abi.cpp)
target_include_directories(ito_lt PUBLIC include)
target_link_libraries(ito_lt PRIVATE torrent-rasterbar)

enable_testing()
add_subdirectory(tests/native)
