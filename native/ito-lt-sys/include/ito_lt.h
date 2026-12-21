#ifndef ITO_LT_H
#define ITO_LT_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Check this before any other entry point. No ownership crosses the ABI. */
uint32_t ito_lt_abi_version(void);

/* The linked libtorrent version in MMmmtt form, or zero on inconsistency. */
uint32_t ito_lt_library_version(void);

#ifdef __cplusplus
}
#endif

#endif
