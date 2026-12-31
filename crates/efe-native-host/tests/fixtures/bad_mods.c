/* Parameterized faulty ABI v1 fixtures for testing loader validation and error mapping. */
#define EFE_NATIVE_IMPLEMENTATION
#include "efe_native.h"

#include <stdio.h>

#define MODE_BAD_ABI_DESCRIBE 1
#define MODE_BAD_DESC_OVERSIZE 2
#define MODE_BAD_DESC_MAGIC 3
#define MODE_BAD_DESC_WRITTEN_LIE 4
#define MODE_BAD_OUT_LEN 5
#define MODE_CALL_INTERNAL_ERR 6
#define MODE_CALL_TRAP 7
#define MODE_CREATE_FAIL 8
#define MODE_CREATE_ZERO 9
#define MODE_MISSING_SYM 10
#define MODE_BUFFER_TOO_SMALL_ONCE 11

static const EfeNativeParamMeta k_one_i32[] = {
    {"x", EFE_NATIVE_TYPE_I32, NULL},
};
static const EfeNativeParamMeta k_res_i32[] = {
    {"y", EFE_NATIVE_TYPE_I32, NULL},
};
static const EfeNativeFnMeta k_fns[] = {
    {0u, "op", "Fault test export.", k_one_i32, 1u, k_res_i32, 1u, 0u},
};
static const EfeNativeModuleMeta k_module = {
    "badmod",
    "1.0.0",
    0u,
    NULL,
    0u,
    k_fns,
    1u,
};

static EfeNativeHandleTable g_handles = {0};

EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_describe_v1(uint8_t *out, uint32_t capacity, uint32_t *written) {
    if (written == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
#if MODE == MODE_BAD_ABI_DESCRIBE
    *written = 0u;
    return EFE_NATIVE_STATUS_VERSION_MISMATCH;
#elif MODE == MODE_BAD_DESC_OVERSIZE
    *written = 100000u;
    return EFE_NATIVE_STATUS_BUFFER_TOO_SMALL;
#elif MODE == MODE_BAD_DESC_MAGIC
    if (out == NULL || capacity < 48u) {
        *written = 48u;
        return EFE_NATIVE_STATUS_BUFFER_TOO_SMALL;
    }
    memset(out, 0, 48u);
    out[0] = 'N'; out[1] = 'O'; out[2] = 'P'; out[3] = 'E';
    *written = 48u;
    return EFE_NATIVE_STATUS_OK;
#elif MODE == MODE_BAD_DESC_WRITTEN_LIE
    if (out == NULL || capacity < 64u) {
        *written = 64u;
        return EFE_NATIVE_STATUS_BUFFER_TOO_SMALL;
    }
    memset(out, 0, 64u);
    *written = 128u;
    return EFE_NATIVE_STATUS_OK;
#else
    return efe_native_encode_descriptor(&k_module, out, capacity, written);
#endif
}

#if MODE != MODE_MISSING_SYM
EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_create_v1(uint32_t abi_version, uint64_t *out_state) {
    if (out_state == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
#if MODE == MODE_CREATE_FAIL
    *out_state = 0u;
    return EFE_NATIVE_STATUS_CREATE_FAILED;
#elif MODE == MODE_CREATE_ZERO
    (void)abi_version;
    *out_state = 0u;
    return EFE_NATIVE_STATUS_OK;
#else
    return efe_native_handle_create(&g_handles, abi_version, NULL, out_state);
#endif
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
    if (output_len == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
    *output_len = 0u;
#if MODE == MODE_BAD_OUT_LEN
    *output_len = 2u * 1024u * 1024u;
    return EFE_NATIVE_STATUS_OK;
#elif MODE == MODE_CALL_INTERNAL_ERR
    return EFE_NATIVE_STATUS_INTERNAL;
#elif MODE == MODE_CALL_TRAP
    return EFE_NATIVE_STATUS_TRAP;
#elif MODE == MODE_BUFFER_TOO_SMALL_ONCE
    static uint32_t g_calls = 0u;
    g_calls += 1u;
#ifdef CALL_COUNT_PATH
    FILE *f = fopen(CALL_COUNT_PATH, "wb");
    if (f != NULL) {
        fprintf(f, "%u", g_calls);
        fclose(f);
    }
#endif
    *output_len = output_capacity + 16u;
    return EFE_NATIVE_STATUS_BUFFER_TOO_SMALL;
#else
    return EFE_NATIVE_STATUS_UNKNOWN_FUNCTION;
#endif
}
#endif
