# The source, bare control and independent receiver use the same pinned
# library and peer settings. No Ito disk or bridge enters this executable.
add_executable(probe_throughput main.cpp sample.cpp)
target_link_libraries(probe_throughput PRIVATE probe_fixture)
