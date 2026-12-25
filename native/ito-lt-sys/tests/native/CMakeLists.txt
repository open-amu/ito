# Exercise the C consumer separately from the Rust boundary. Any
# unresolved platform dependency must surface before a driver starts using it.
add_executable(ito_lt_archive EXCLUDE_FROM_ALL abi.c)
target_link_libraries(ito_lt_archive PRIVATE ito_lt)
set_target_properties(ito_lt_archive PROPERTIES LINKER_LANGUAGE CXX)
if(MSVC)
    target_compile_options(ito_lt_archive PRIVATE /std:c11)
    target_link_options(ito_lt_archive PRIVATE "/WHOLEARCHIVE:$<TARGET_FILE:torrent-rasterbar>")
elseif(APPLE)
    target_link_options(ito_lt_archive PRIVATE "LINKER:-force_load,$<TARGET_FILE:torrent-rasterbar>")
else()
    target_link_options(ito_lt_archive PRIVATE
        "LINKER:--whole-archive,$<TARGET_FILE:torrent-rasterbar>,--no-whole-archive")
endif()

# Supply the test's version() symbol before the ordinary archive search.
add_executable(ito_lt_incompatible EXCLUDE_FROM_ALL incompatible.cpp)
target_link_libraries(ito_lt_incompatible PRIVATE ito_lt torrent-rasterbar)

add_executable(ito_lt_sessions EXCLUDE_FROM_ALL session.cpp)
target_link_libraries(ito_lt_sessions PRIVATE ito_lt torrent-rasterbar)

foreach(component IN ITEMS disk torrent transport)
    add_executable(ito_lt_${component} EXCLUDE_FROM_ALL ${component}.cpp)
    target_link_libraries(ito_lt_${component} PRIVATE ito_lt torrent-rasterbar)
    add_test(NAME managed_${component}_contract COMMAND ito_lt_${component})
    set_tests_properties(managed_${component}_contract PROPERTIES TIMEOUT 60)
endforeach()

foreach(test IN ITEMS ito_lt_archive ito_lt_incompatible ito_lt_sessions ito_lt_disk ito_lt_torrent ito_lt_transport)
    ito_bridge_options(${test})
endforeach()

add_custom_target(ito_lt_checks DEPENDS ito_lt_archive ito_lt_incompatible ito_lt_sessions
    ito_lt_disk ito_lt_torrent ito_lt_transport)
if(WIN32)
    add_executable(ito_lt_ipv6_protection EXCLUDE_FROM_ALL ipv6_protection.cpp)
    target_link_libraries(ito_lt_ipv6_protection PRIVATE torrent-rasterbar ws2_32)
    ito_bridge_options(ito_lt_ipv6_protection)
    add_dependencies(ito_lt_checks ito_lt_ipv6_protection)
    add_test(NAME windows_ipv6_protection COMMAND ito_lt_ipv6_protection)
    set_tests_properties(windows_ipv6_protection PROPERTIES TIMEOUT 30)
endif()
add_test(NAME session_contract COMMAND ito_lt_sessions)
set_tests_properties(session_contract PROPERTIES TIMEOUT 60)
add_test(NAME c_consumer COMMAND ito_lt_archive)
add_test(NAME incompatible_library COMMAND ito_lt_incompatible)
add_test(NAME disk_pressure_restart COMMAND "${Python3_EXECUTABLE}" -I -B "${CMAKE_CURRENT_SOURCE_DIR}/restart.py"
    disk "$<TARGET_FILE:ito_lt_disk>")
add_test(NAME incompatible_restart COMMAND "${Python3_EXECUTABLE}" -I -B "${CMAKE_CURRENT_SOURCE_DIR}/restart.py"
    torrent "$<TARGET_FILE:ito_lt_torrent>" "$<TARGET_FILE:ito_lt_incompatible>")
set_tests_properties(disk_pressure_restart incompatible_restart PROPERTIES TIMEOUT 120)
