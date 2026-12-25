# Only the verified Boost headers may satisfy libtorrent's find_package request.
# Never search the package registry or silently add a binary Boost component.
if(Boost_FIND_COMPONENTS OR NOT EXISTS "${ITO_BOOST_ROOT}/boost/version.hpp")
    message(FATAL_ERROR "Expected the pinned header-only Boost distribution")
endif()
file(STRINGS "${ITO_BOOST_ROOT}/boost/version.hpp" definition REGEX "^#define BOOST_VERSION [0-9]+$")
string(REGEX REPLACE "^#define BOOST_VERSION " "" Boost_VERSION "${definition}")
math(EXPR Boost_MAJOR_VERSION "${Boost_VERSION} / 100000")
math(EXPR Boost_MINOR_VERSION "(${Boost_VERSION} / 100) % 1000")
math(EXPR patch "${Boost_VERSION} % 100")
if(NOT "boost_${Boost_MAJOR_VERSION}_${Boost_MINOR_VERSION}_${patch}" STREQUAL ITO_BOOST_DIRECTORY)
    message(FATAL_ERROR "Boost headers do not match sources.lock")
endif()
add_library(Boost::headers INTERFACE IMPORTED)
if(MSVC)
    # Asio is header-only. Every consumer must share the socket factory,
    # including both sides of a loopback test.
    set(asio_guard "${CMAKE_CURRENT_LIST_DIR}/../../../tools/native/asio_source.py")
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
        "${asio_guard}" "${ITO_BOOST_ROOT}/boost/asio/detail/impl/socket_ops.ipp"
        "${ITO_BOOST_ROOT}/boost/asio/detail/impl/win_iocp_socket_service_base.ipp")
    execute_process(COMMAND "${Python3_EXECUTABLE}" -B "${asio_guard}" "${CMAKE_BINARY_DIR}"
                    COMMAND_ERROR_IS_FATAL ANY)
    set_property(TARGET Boost::headers PROPERTY INTERFACE_INCLUDE_DIRECTORIES
                 "${CMAKE_BINARY_DIR}/ito_asio_headers")
endif()
set_property(TARGET Boost::headers APPEND PROPERTY INTERFACE_INCLUDE_DIRECTORIES "${ITO_BOOST_ROOT}")
set(Boost_FOUND TRUE)
