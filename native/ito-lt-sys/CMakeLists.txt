cmake_minimum_required(VERSION 3.20)
if(POLICY CMP0141)
    cmake_policy(SET CMP0141 NEW)
endif()
project(ito_lt LANGUAGES C CXX)
include(cmake/BridgeOptions.cmake)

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

# Use only the upstream built-in peer protocol. Tracker TLS is outside this build.
foreach(package IN ITEMS OpenSSL GnuTLS LibGcrypt)
    set(CMAKE_DISABLE_FIND_PACKAGE_${package} ON)
endforeach()
foreach(feature IN ITEMS BUILD_SHARED_LIBS static_runtime deprecated-functions i2p
        gnutls mutable-torrents python-bindings
        python-egg-info python-install-system-dir build_tests build_examples build_tools)
    set(${feature} OFF CACHE BOOL "Ito native configuration" FORCE)
endforeach()
# Logging affects the C++ interface. Sessions choose diagnostic categories via
# alert_mask, so collecting extra evidence never requires a different binary.
foreach(feature IN ITEMS exceptions extensions streaming logging encryption dht)
    set(${feature} ON CACHE BOOL "Ito native configuration" FORCE)
endforeach()

set(checks off)
if(ITO_SANITIZER AND MSVC)
    set(checks on)
elseif(ITO_SANITIZER)
    if(NOT CMAKE_SYSTEM_NAME STREQUAL "Linux" OR NOT CMAKE_CXX_COMPILER_ID STREQUAL "GNU"
       OR NOT ITO_SANITIZER MATCHES "^(address|undefined)$")
        message(FATAL_ERROR "Sanitizers require Linux GCC and address or undefined")
    endif()
    set(checks on)
    add_compile_options(-fsanitize=${ITO_SANITIZER} -fno-omit-frame-pointer
                        -fno-sanitize-recover=all -O1)
    add_link_options(-fsanitize=${ITO_SANITIZER})
endif()
set(developer-options ${checks} CACHE BOOL "Expose upstream checks" FORCE)
set(asserts ${checks} CACHE STRING "Keep upstream assertions in sanitized builds" FORCE)
set(invariant-checks ${checks} CACHE STRING "Check invariants in sanitized builds" FORCE)

add_subdirectory(vendor/libtorrent EXCLUDE_FROM_ALL)
if(MSVC)
    target_link_libraries(torrent-rasterbar PUBLIC advapi32)
    # The release ASan build also enables upstream assertion backtraces.
    if(ITO_SANITIZER)
        target_link_libraries(torrent-rasterbar PUBLIC dbghelp)
    endif()
endif()
include(cmake/PeerRead.cmake)
include(cmake/Discovery.cmake)
include(cmake/Handshake.cmake)
get_target_property(upstream_version torrent-rasterbar VERSION)
if(NOT "v${upstream_version}" STREQUAL tag)
    message(FATAL_ERROR "libtorrent headers do not match sources.lock")
endif()
add_library(ito_lt STATIC cpp/abi.cpp cpp/session.cpp cpp/session/network.cpp
    cpp/discovery/api.cpp cpp/discovery/session.cpp cpp/discovery/operations.cpp
    cpp/torrent/api.cpp cpp/torrent/io_api.cpp cpp/torrent/readback.cpp cpp/torrent/metainfo.cpp
    cpp/torrent/swarm.cpp cpp/torrent/transport.cpp cpp/torrent/withdrawal.cpp cpp/torrent/startup.cpp
    cpp/torrent/tracker.cpp cpp/torrent/tracker/api.cpp cpp/torrent/tracker/roster.cpp
    cpp/torrent/tracker/rotation.cpp cpp/torrent/tracker/pex.cpp cpp/torrent/tracker/pex_api.cpp
    cpp/disk/disk.cpp cpp/disk/interface.cpp cpp/disk/jobs.cpp cpp/disk/transfer.cpp
    cpp/disk/upload.cpp)
# Cargo and standalone CMake builds use the same per-session contract.
foreach(limit IN ITEMS connections rate)
    set(ceiling "${CMAKE_CURRENT_SOURCE_DIR}/../../limits/bt_session_${limit}.inc")
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${ceiling}")
    file(READ "${ceiling}" value)
    string(STRIP "${value}" value)
    if(NOT value MATCHES "^[1-9][0-9]*$")
        message(FATAL_ERROR "Invalid BT session ${limit} ceiling")
    endif()
    string(TOUPPER "${limit}" name)
    target_compile_definitions(ito_lt PUBLIC ITO_LT_SESSION_${name}=${value})
endforeach()
ito_bridge_options(ito_lt)
target_include_directories(ito_lt PUBLIC include)
target_link_libraries(ito_lt PRIVATE torrent-rasterbar)

enable_testing()
add_subdirectory(tests/native)
add_subdirectory(probe EXCLUDE_FROM_ALL)
include(cmake/Leaf.cmake)
