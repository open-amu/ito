/* Compile the public header as C, including both calls and their exact widths. */
#include "ito_lt.h"

int main(void)
{
    if (ito_lt_abi_version() != 1) return 1;
    return ito_lt_library_version() == 20016 ? 0 : 2;
}
