# Deliberately independent. DHT changes the libtorrent ABI and cannot be
# linked with the E4 archive, its consumers or the managed bridge.
cmake_minimum_required(VERSION 3.20)
project(ito_discovery LANGUAGES C CXX)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
set(CMAKE_FIND_PACKAGE_PREFER_CONFIG OFF)
get_filename_component(bridge "../.." ABSOLUTE)
list(PREPEND CMAKE_MODULE_PATH "${bridge}/cmake")
file(READ "${bridge}/sources.lock" sources)
string(JSON ITO_BOOST_DIRECTORY GET "${sources}" boost directory)
string(JSON tag GET "${sources}" libtorrent tag)
set(ITO_BOOST_ROOT "${bridge}/../../target/native-src/${ITO_BOOST_DIRECTORY}")

foreach(package IN ITEMS OpenSSL GnuTLS LibGcrypt)
    set(CMAKE_DISABLE_FIND_PACKAGE_${package} ON)
endforeach()
foreach(feature IN ITEMS BUILD_SHARED_LIBS static_runtime deprecated-functions i2p
        gnutls mutable-torrents python-bindings python-egg-info python-install-system-dir
        build_tests build_examples build_tools)
    set(${feature} OFF CACHE BOOL "Discovery configuration" FORCE)
endforeach()
foreach(feature IN ITEMS exceptions extensions streaming logging encryption dht)
    set(${feature} ON CACHE BOOL "Discovery configuration" FORCE)
endforeach()
set(checks off)
if(ITO_SANITIZER)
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

set(upstream "${bridge}/vendor/libtorrent")
add_subdirectory("${upstream}" upstream EXCLUDE_FROM_ALL)
get_target_property(upstream_version torrent-rasterbar VERSION)
if(NOT "v${upstream_version}" STREQUAL tag)
    message(FATAL_ERROR "libtorrent headers do not match sources.lock")
endif()

# Keep the large archive identical for all three variants and exclude
# both interchangeable objects. Each executable gets exactly one pair.
execute_process(COMMAND python3 -B "${CMAKE_CURRENT_SOURCE_DIR}/egress.py" "${CMAKE_BINARY_DIR}"
                COMMAND_ERROR_IS_FATAL ANY)
set_source_files_properties("${upstream}/src/kademlia/dht_tracker.cpp" "${upstream}/src/session_impl.cpp"
    TARGET_DIRECTORY torrent-rasterbar PROPERTIES HEADER_FILE_ONLY ON)

function(upstream_object name file)
    add_library(${name} OBJECT "${file}")
    target_include_directories(${name} PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}")
    target_compile_definitions(${name} PRIVATE $<TARGET_PROPERTY:torrent-rasterbar,COMPILE_DEFINITIONS>)
    target_compile_options(${name} PRIVATE $<TARGET_PROPERTY:torrent-rasterbar,COMPILE_OPTIONS>)
    target_link_libraries(${name} PRIVATE torrent-rasterbar)
endfunction()

upstream_object(original_exit "${CMAKE_BINARY_DIR}/ito_dht_control.cpp")
upstream_object(checked_exit "${CMAKE_BINARY_DIR}/ito_dht_tracker.cpp")
upstream_object(original_listener "${upstream}/src/session_impl.cpp")
upstream_object(udp_listener "${CMAKE_BINARY_DIR}/ito_session_impl.cpp")

# Distinct targets avoid reusing a stale command when two configurations
# would otherwise update the same Makefile in a single clock tick.
add_custom_target(probe_discovery)
function(variant name sender listener)
    add_executable(${name} discovery.cpp)
    target_include_directories(${name} PRIVATE "${bridge}/include")
    target_compile_options(${name} PRIVATE -Wall -Wextra -Wpedantic -Werror)
    target_link_libraries(${name} PRIVATE ${sender} ${listener} torrent-rasterbar)
    add_dependencies(probe_discovery ${name})
endfunction()

variant(discovery_control original_exit original_listener)
target_compile_definitions(discovery_control PRIVATE ITO_DISCOVERY_CONTROL=1)
variant(discovery_filtered checked_exit original_listener)
variant(discovery_udp checked_exit udp_listener)
target_compile_definitions(discovery_udp PRIVATE ITO_DISCOVERY_UDP_ONLY=1)
