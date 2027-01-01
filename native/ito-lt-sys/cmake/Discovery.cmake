# Both session roles use the same checked copies. Keep the upstream UDP
# unit on Unix, where the Windows protection option does not exist.
set(discovery_guard "${CMAKE_CURRENT_SOURCE_DIR}/../../tools/native/dht_source.py")
set(discovery_originals
    "${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/kademlia/get_peers.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/kademlia/node.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/kademlia/rpc_manager.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/kademlia/dht_tracker.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/session_impl.cpp")
set(discovery_copies
    "${CMAKE_CURRENT_BINARY_DIR}/ito_get_peers.cpp"
    "${CMAKE_CURRENT_BINARY_DIR}/ito_node.cpp"
    "${CMAKE_CURRENT_BINARY_DIR}/ito_rpc_manager.cpp"
    "${CMAKE_CURRENT_BINARY_DIR}/ito_dht_tracker.cpp"
    "${CMAKE_CURRENT_BINARY_DIR}/ito_session_impl.cpp")
if(WIN32)
    list(APPEND discovery_originals "${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent/src/udp_socket.cpp")
    list(APPEND discovery_copies "${CMAKE_CURRENT_BINARY_DIR}/ito_udp_socket.cpp")
endif()
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
    "${discovery_guard}" ${discovery_originals})
execute_process(
    COMMAND "${Python3_EXECUTABLE}" -B "${discovery_guard}" "${CMAKE_CURRENT_BINARY_DIR}"
    COMMAND_ERROR_IS_FATAL ANY)
set_source_files_properties(${discovery_originals}
    TARGET_DIRECTORY torrent-rasterbar PROPERTIES HEADER_FILE_ONLY ON)
set_source_files_properties("${CMAKE_CURRENT_BINARY_DIR}/ito_dht_tracker.cpp"
    "${CMAKE_CURRENT_BINARY_DIR}/ito_get_peers.cpp"
    "${CMAKE_CURRENT_BINARY_DIR}/ito_node.cpp"
    TARGET_DIRECTORY torrent-rasterbar PROPERTIES
    INCLUDE_DIRECTORIES "${CMAKE_CURRENT_SOURCE_DIR}/cpp/discovery")
target_sources(torrent-rasterbar PRIVATE ${discovery_copies})
