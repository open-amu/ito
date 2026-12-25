# Keep the exact upstream source including its license and change only
# peer read attribution and cancellation. Never compile both objects.
execute_process(
    COMMAND "${Python3_EXECUTABLE}" -B "${CMAKE_CURRENT_SOURCE_DIR}/../../tools/native/peer_source.py"
            "${CMAKE_CURRENT_BINARY_DIR}"
    COMMAND_ERROR_IS_FATAL ANY)
set_source_files_properties("${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/peer_connection.cpp"
    TARGET_DIRECTORY torrent-rasterbar PROPERTIES HEADER_FILE_ONLY ON)
target_sources(torrent-rasterbar PRIVATE "${CMAKE_CURRENT_BINARY_DIR}/ito_peer_connection.cpp")
