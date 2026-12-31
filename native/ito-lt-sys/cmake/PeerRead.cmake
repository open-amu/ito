# Keep peer reads and receive pressure in one audited projection.
set(peer_guard "${CMAKE_CURRENT_SOURCE_DIR}/../../tools/native/peer_source.py")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
    "${peer_guard}" "${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/peer_connection.cpp")
execute_process(
    COMMAND "${Python3_EXECUTABLE}" -B "${peer_guard}"
            "${CMAKE_CURRENT_BINARY_DIR}"
    COMMAND_ERROR_IS_FATAL ANY)
set_source_files_properties("${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/peer_connection.cpp"
    TARGET_DIRECTORY torrent-rasterbar PROPERTIES HEADER_FILE_ONLY ON)
set_source_files_properties("${CMAKE_CURRENT_BINARY_DIR}/ito_peer_connection.cpp"
    TARGET_DIRECTORY torrent-rasterbar PROPERTIES
    INCLUDE_DIRECTORIES "${CMAKE_CURRENT_SOURCE_DIR}/cpp/disk")
target_sources(torrent-rasterbar PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/ito_peer_connection.cpp")
