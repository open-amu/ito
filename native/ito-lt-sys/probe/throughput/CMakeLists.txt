# The source, bare control and independent receiver use the same pinned
# library and peer settings. No Ito disk or bridge enters this executable.
add_executable(probe_throughput main.cpp sample.cpp synthetic.cpp fixture.cpp participant.cpp
               window.cpp receiver_tests.cpp startup.cpp)
target_link_libraries(probe_throughput PRIVATE probe_fixture)
ito_bridge_options(probe_throughput)

# No timed benchmark in CI. Exercise only correctness with a short tail.
add_dependencies(ito_lt_checks probe_throughput)
add_test(NAME synthetic_payload_contract COMMAND "${Python3_EXECUTABLE}" -B "${CMAKE_CURRENT_SOURCE_DIR}/contract.py"
         $<TARGET_FILE:probe_throughput>)
set_tests_properties(synthetic_payload_contract PROPERTIES TIMEOUT 120)
