# The product gets the Rust object through ito-lt-sys. Only standalone C++
# consumers need the staticlib. Do not add this dependency to ito_lt itself:
# its build is already running inside Cargo and bundles just two C++ archives.
if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    set(leaf_archive "${CMAKE_CURRENT_BINARY_DIR}/libv2_leaf.a")
    add_custom_target(ito_leaf_archive
        COMMAND "${Python3_EXECUTABLE}" -B "${CMAKE_CURRENT_SOURCE_DIR}/../../tools/native/v2_leaf.py"
                "${CMAKE_CURRENT_BINARY_DIR}"
        BYPRODUCTS "${leaf_archive}"
        VERBATIM)
    foreach(consumer IN ITEMS ito_lt_archive ito_lt_incompatible ito_lt_sessions
            ito_lt_disk ito_lt_torrent ito_lt_transport probe_contention probe_disk seed_disk)
        add_dependencies(${consumer} ito_leaf_archive)
        target_link_libraries(${consumer} PRIVATE "${leaf_archive}" ${CMAKE_DL_LIBS})
    endforeach()
endif()
