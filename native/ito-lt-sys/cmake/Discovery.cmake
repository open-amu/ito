# Both session roles use this exact archive. Only the two pinned copies
# are compiled. The upstream checkout is never written.
execute_process(
    COMMAND python3 -B "${CMAKE_CURRENT_SOURCE_DIR}/../../tools/native/dht_source.py"
            "${CMAKE_CURRENT_BINARY_DIR}"
    COMMAND_ERROR_IS_FATAL ANY)
set_source_files_properties(
    "${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/kademlia/dht_tracker.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/session_impl.cpp"
    TARGET_DIRECTORY torrent-rasterbar PROPERTIES HEADER_FILE_ONLY ON)
set_source_files_properties("${CMAKE_CURRENT_BINARY_DIR}/ito_dht_tracker.cpp"
    TARGET_DIRECTORY torrent-rasterbar PROPERTIES
    INCLUDE_DIRECTORIES "${CMAKE_CURRENT_SOURCE_DIR}/cpp/discovery")
target_sources(torrent-rasterbar PRIVATE
    "${CMAKE_CURRENT_BINARY_DIR}/ito_dht_tracker.cpp"
    "${CMAKE_CURRENT_BINARY_DIR}/ito_session_impl.cpp")
