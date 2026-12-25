# A localized cl.exe can print UTF-8 while CMake decodes the compiler
# identification output with the system ANSI code page. Ninja then accepts
# a build with zero header dependencies. Read the exact bytes it will see.
set(probe "${CMAKE_CURRENT_BINARY_DIR}/CMakeFiles/ito_prefix")
file(WRITE "${probe}.h" "")
file(WRITE "${probe}.c" "#include \"ito_prefix.h\"\n")
execute_process(
    COMMAND "${CMAKE_C_COMPILER}" /nologo /TC /Zs /showIncludes "${probe}.c"
    COMMAND_ERROR_IS_FATAL ANY ENCODING NONE OUTPUT_VARIABLE includes)
string(REGEX MATCH "([^\r\n]+: +)[a-zA-Z]:[^\r\n]*ito_prefix\\.h" marker "${includes}")
if(NOT marker)
    message(FATAL_ERROR "Cannot identify MSVC header dependency records")
endif()
set(CMAKE_CL_SHOWINCLUDES_PREFIX "${CMAKE_MATCH_1}")
