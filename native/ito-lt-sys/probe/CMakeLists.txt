# These targets consume the same native configuration as the bridge. No
# experiment, fixture peer or test hook is linked into the Rust package.
add_library(probe_disk STATIC disk/probe.cpp disk/files.cpp disk/jobs.cpp
            disk/interface.cpp disk/transfer.cpp disk/recheck.cpp disk/recovery.cpp)
if(WIN32)
    target_sources(probe_disk PRIVATE disk/windows.cpp)
else()
    target_sources(probe_disk PRIVATE disk/posix.cpp)
endif()
target_link_libraries(probe_disk PUBLIC torrent-rasterbar)
add_executable(probe_disk_tests disk/tests/main.cpp)
target_link_libraries(probe_disk_tests PRIVATE probe_disk)
add_test(NAME disk_contract COMMAND probe_disk_tests)
set_tests_properties(disk_contract PROPERTIES TIMEOUT 30)

add_executable(probe_address fixture/address.cpp)
target_link_libraries(probe_address PRIVATE torrent-rasterbar)
target_include_directories(probe_address PRIVATE ../include)
add_dependencies(ito_lt_checks probe_address)

add_executable(probe_scale fixture/scale.cpp)
target_link_libraries(probe_scale PRIVATE torrent-rasterbar)
add_test(NAME metadata_scale COMMAND probe_scale)
set_tests_properties(metadata_scale PROPERTIES TIMEOUT 180)

add_dependencies(ito_lt_checks probe_scale probe_disk_tests)

add_library(probe_fixture STATIC fixture/layout.cpp fixture/network.cpp)
target_link_libraries(probe_fixture PUBLIC torrent-rasterbar)
add_executable(probe_seed fixture/seed.cpp throughput/sample.cpp)
target_link_libraries(probe_seed PRIVATE probe_fixture)
add_executable(probe_client client/main.cpp client/alerts.cpp client/session.cpp
               client/selection.cpp client/pieces.cpp client/stop.cpp)
target_link_libraries(probe_client PRIVATE probe_fixture probe_disk)
add_dependencies(ito_lt_checks probe_seed probe_client)

foreach(kind IN ITEMS v1 v2 hybrid)
    add_test(NAME bt_${kind} COMMAND "${Python3_EXECUTABLE}" -B "${CMAKE_CURRENT_SOURCE_DIR}/run.py"
             $<TARGET_FILE:probe_seed> $<TARGET_FILE:probe_client> ${kind})
    set_tests_properties(bt_${kind} PROPERTIES TIMEOUT 825)
endforeach()

add_test(NAME process_contract COMMAND "${Python3_EXECUTABLE}" -B -m unittest discover
         -s "${CMAKE_CURRENT_SOURCE_DIR}/tests")
set_tests_properties(process_contract PROPERTIES TIMEOUT 90)

add_executable(probe_segment client/segment.cpp)
target_link_libraries(probe_segment PRIVATE probe_disk)
add_dependencies(ito_lt_checks probe_segment)
add_test(NAME segmented_contract COMMAND "${Python3_EXECUTABLE}" -B "${CMAKE_CURRENT_SOURCE_DIR}/segment.py"
         $<TARGET_FILE:probe_segment>)
set_tests_properties(segmented_contract PROPERTIES TIMEOUT 180)

# Built explicitly by the opt-in network check, outside the contract suite.
add_subdirectory(throughput EXCLUDE_FROM_ALL)

# Same disk and work queue as the production driver, without session or peer I/O.
add_executable(probe_contention EXCLUDE_FROM_ALL contention/main.cpp)
target_include_directories(probe_contention PRIVATE ../tests/native)
target_link_libraries(probe_contention PRIVATE ito_lt torrent-rasterbar)
add_dependencies(ito_lt_checks probe_contention)
# Exercise the bridge handshake and ordinary schedules before the full benchmark.
add_test(NAME disk_contention_contract COMMAND probe_contention 1 0)
set_tests_properties(disk_contention_contract PROPERTIES TIMEOUT 120)
add_test(NAME disk_verification_contract COMMAND probe_contention verify 1)
set_tests_properties(disk_verification_contract PROPERTIES TIMEOUT 30)
add_subdirectory(playback EXCLUDE_FROM_ALL)

foreach(target IN ITEMS probe_disk probe_disk_tests probe_address probe_scale probe_fixture
        probe_seed probe_client probe_segment probe_contention)
    ito_bridge_options(${target})
endforeach()

if(CMAKE_SYSTEM_NAME STREQUAL "Linux" OR CMAKE_SYSTEM_NAME STREQUAL "Darwin")
    add_subdirectory(seeding EXCLUDE_FROM_ALL)
endif()
