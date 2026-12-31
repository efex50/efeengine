/* Test fixture whose constructor writes a marker file if the OS ever loads the library. */
#define EFE_NATIVE_IMPLEMENTATION
#include "efe_native.h"

#include <stdio.h>

#ifndef MARKER_PATH
#error "MARKER_PATH must be defined"
#endif

__attribute__((constructor)) static void efe_test_ctor(void) {
    FILE *f = fopen(MARKER_PATH, "wb");
    if (f != NULL) {
        fputs("loaded", f);
        fclose(f);
    }
}

static const EfeNativeModuleMeta k_module = {
    "ctormark",
    "1.0.0",
    0u,
    NULL,
    0u,
    NULL,
    0u,
};

static EfeNativeHandleTable g_handles = {0};

EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_describe_v1(uint8_t *out, uint32_t capacity, uint32_t *written) {
    return efe_native_encode_descriptor(&k_module, out, capacity, written);
}

EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_create_v1(uint32_t abi_version, uint64_t *out_state) {
    return efe_native_handle_create(&g_handles, abi_version, NULL, out_state);
}

EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_destroy_v1(uint64_t state) {
    void *unused = NULL;
    return efe_native_handle_destroy(&g_handles, state, &unused);
}

EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_call_v1(
    uint64_t state,
    uint32_t function_id,
    const uint8_t *input,
    uint32_t input_len,
    uint8_t *output,
    uint32_t output_capacity,
    uint32_t *output_len
) {
    (void)state; (void)function_id; (void)input; (void)input_len; (void)output; (void)output_capacity;
    if (output_len != NULL) *output_len = 0u;
    return EFE_NATIVE_STATUS_UNKNOWN_FUNCTION;
}
