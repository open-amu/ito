# Pull in even the objects the minimal Rust probe does not reach yet. Any
# unresolved platform dependency must surface before a driver starts using it.
add_executable(ito_lt_archive EXCLUDE_FROM_ALL abi.c)
target_link_libraries(ito_lt_archive PRIVATE ito_lt)
set_target_properties(ito_lt_archive PROPERTIES LINKER_LANGUAGE CXX)
if(APPLE)
    target_link_options(ito_lt_archive PRIVATE "LINKER:-force_load,$<TARGET_FILE:torrent-rasterbar>")
else()
    target_link_options(ito_lt_archive PRIVATE
        "LINKER:--whole-archive,$<TARGET_FILE:torrent-rasterbar>,--no-whole-archive")
endif()

# Supply the test's version() symbol before the ordinary archive search.
add_executable(ito_lt_incompatible EXCLUDE_FROM_ALL incompatible.cpp)
target_link_libraries(ito_lt_incompatible PRIVATE ito_lt torrent-rasterbar)

add_custom_target(ito_lt_checks DEPENDS ito_lt_archive ito_lt_incompatible)
add_test(NAME c_consumer COMMAND ito_lt_archive)
add_test(NAME incompatible_library COMMAND ito_lt_incompatible)
