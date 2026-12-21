# These targets consume the same native configuration as the bridge. No
# experiment, fixture peer or test hook is linked into the Rust package.
add_compile_options(-Wall -Wextra -Wpedantic)

add_library(probe_disk STATIC disk/probe.cpp disk/files.cpp disk/jobs.cpp
            disk/interface.cpp disk/transfer.cpp)
target_link_libraries(probe_disk PUBLIC torrent-rasterbar)
add_executable(probe_disk_tests disk/tests/main.cpp)
target_link_libraries(probe_disk_tests PRIVATE probe_disk)
add_test(NAME disk_contract COMMAND probe_disk_tests)
set_tests_properties(disk_contract PROPERTIES TIMEOUT 30)

add_executable(probe_scale fixture/scale.cpp)
target_link_libraries(probe_scale PRIVATE torrent-rasterbar)
add_test(NAME metadata_scale COMMAND probe_scale)
set_tests_properties(metadata_scale PROPERTIES TIMEOUT 180)

add_dependencies(ito_lt_checks probe_scale probe_disk_tests)
