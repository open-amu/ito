# Independent of the bridge. Only the encrypted loopback fixture is shared.
add_executable(probe_playback main.cpp sample.cpp reference.cpp)
target_link_libraries(probe_playback PRIVATE probe_fixture)
ito_bridge_options(probe_playback)

add_executable(probe_cancels cancels.cpp sample.cpp)
target_link_libraries(probe_cancels PRIVATE probe_fixture)
ito_bridge_options(probe_cancels)
