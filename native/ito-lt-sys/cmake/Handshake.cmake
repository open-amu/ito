# Keep the authorized roster as the only retry source. Every C++ target
# must see the same connection view, retry declaration and RPC layout.
set(source_guard "${CMAKE_CURRENT_SOURCE_DIR}/../../tools/native/handshake_source.py")
set(torrent_root "${CMAKE_CURRENT_SOURCE_DIR}/vendor/libtorrent")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
    "${source_guard}" "${torrent_root}/src/bt_peer_connection.cpp"
    "${CMAKE_CURRENT_SOURCE_DIR}/../../tools/native/dht_transactions.py"
    "${torrent_root}/include/libtorrent/kademlia/rpc_manager.hpp"
    "${torrent_root}/src/peer_list.cpp" "${torrent_root}/include/libtorrent/aux_/session_impl.hpp"
    "${torrent_root}/include/libtorrent/torrent.hpp"
    "${torrent_root}/include/libtorrent/peer_connection.hpp")
execute_process(
    COMMAND "${Python3_EXECUTABLE}" -B "${source_guard}" "${CMAKE_CURRENT_BINARY_DIR}"
    COMMAND_ERROR_IS_FATAL ANY)
set_source_files_properties(
    "${torrent_root}/src/bt_peer_connection.cpp"
    "${torrent_root}/src/peer_list.cpp"
    TARGET_DIRECTORY torrent-rasterbar PROPERTIES HEADER_FILE_ONLY ON)
target_sources(torrent-rasterbar PRIVATE
    "${CMAKE_CURRENT_BINARY_DIR}/ito_bt_peer_connection.cpp"
    "${CMAKE_CURRENT_BINARY_DIR}/ito_peer_list.cpp")
target_include_directories(torrent-rasterbar BEFORE PUBLIC
    "$<BUILD_INTERFACE:${CMAKE_CURRENT_BINARY_DIR}/ito_session_headers>")
