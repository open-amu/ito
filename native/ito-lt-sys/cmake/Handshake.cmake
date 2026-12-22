# Built-in holepunch dispatch runs before extensions. Compile only the
# guarded source, preserving all public headers and vendor files.
execute_process(
    COMMAND python3 -B "${CMAKE_CURRENT_SOURCE_DIR}/../../tools/native/handshake_source.py"
            "${CMAKE_CURRENT_BINARY_DIR}"
    COMMAND_ERROR_IS_FATAL ANY)
set_source_files_properties("${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/bt_peer_connection.cpp"
    TARGET_DIRECTORY torrent-rasterbar PROPERTIES HEADER_FILE_ONLY ON)
target_sources(torrent-rasterbar PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/ito_bt_peer_connection.cpp")
