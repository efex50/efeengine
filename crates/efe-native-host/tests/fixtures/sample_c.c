/* C11 test fixture built against crates/efe-native/include/efe_native.h. */
#define EFE_NATIVE_IMPLEMENTATION
#include "efe_native.h"

#include <stdlib.h>

#ifndef MOD_ID
#define MOD_ID "cmod"
#endif

#ifndef ADD_BIAS
#define ADD_BIAS 0
#endif

typedef struct Point3 {
    float x;
    float y;
    float z;
} Point3;

static const EfeNativeFieldMeta k_vec3_fields[] = {
    EFE_NATIVE_FIELD(Point3, x, EFE_NATIVE_PRIM_F32, 1),
    EFE_NATIVE_FIELD(Point3, y, EFE_NATIVE_PRIM_F32, 1),
    EFE_NATIVE_FIELD(Point3, z, EFE_NATIVE_PRIM_F32, 1),
};

static const EfeNativeLayoutMeta k_layouts[] = {
    {
        "Point3",
        (uint32_t)sizeof(Point3),
        (uint32_t)EFE_NATIVE_ALIGNOF(Point3),
        k_vec3_fields,
        3u,
    },
};

static const EfeNativeParamMeta k_add_params[] = {
    {"a", EFE_NATIVE_TYPE_I32, NULL},
    {"b", EFE_NATIVE_TYPE_I32, NULL},
};
static const EfeNativeParamMeta k_add_results[] = {
    {"out", EFE_NATIVE_TYPE_I32, NULL},
};

static const EfeNativeParamMeta k_scale_params[] = {
    {"v", EFE_NATIVE_TYPE_STRUCT, "Point3"},
    {"factor", EFE_NATIVE_TYPE_F32, NULL},
};
static const EfeNativeParamMeta k_scale_results[] = {
    {"sum", EFE_NATIVE_TYPE_F32, NULL},
};

static const EfeNativeParamMeta k_xor_params[] = {
    {"data", EFE_NATIVE_TYPE_BYTES, NULL},
    {"key", EFE_NATIVE_TYPE_I32, NULL},
};
static const EfeNativeParamMeta k_xor_results[] = {
    {"len", EFE_NATIVE_TYPE_I32, NULL},
};

static const EfeNativeParamMeta k_str_params[] = {
    {"s", EFE_NATIVE_TYPE_STR, NULL},
};
static const EfeNativeParamMeta k_str_results[] = {
    {"len", EFE_NATIVE_TYPE_I32, NULL},
};

static const EfeNativeFnMeta k_fns[] = {
    {0u, "add_i32", "Add two i32 values.", k_add_params, 2u, k_add_results, 1u, 0u},
    {1u, "scale_vec", "Scale Point3 in place and return sum.", k_scale_params, 2u, k_scale_results, 1u, 0u},
    {2u, "xor_bytes", "XOR bytes in place and return length.", k_xor_params, 2u, k_xor_results, 1u, 0u},
    {3u, "str_len", "Return UTF-8 byte length.", k_str_params, 1u, k_str_results, 1u, 0u},
};

static const EfeNativeModuleMeta k_module = {
    MOD_ID,
    "1.0.0",
    EFE_NATIVE_MODULE_FLAG_STATEFUL,
    k_layouts,
    1u,
    k_fns,
    4u,
};

typedef struct CModState {
    uint32_t calls;
} CModState;

static EfeNativeHandleTable g_handles = {0};

static uint64_t vec3_hash(void) {
    return efe_native_layout_hash(&k_layouts[0]);
}

EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_describe_v1(uint8_t *out, uint32_t capacity, uint32_t *written) {
    return efe_native_encode_descriptor(&k_module, out, capacity, written);
}

EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_create_v1(uint32_t abi_version, uint64_t *out_state) {
    if (out_state == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
    *out_state = 0u;
    if (abi_version != EFE_NATIVE_ABI_VERSION) return EFE_NATIVE_STATUS_VERSION_MISMATCH;
    CModState *st = (CModState *)calloc(1u, sizeof(CModState));
    if (st == NULL) return EFE_NATIVE_STATUS_CREATE_FAILED;
    uint32_t rc = efe_native_handle_create(&g_handles, abi_version, st, out_state);
    if (rc != EFE_NATIVE_STATUS_OK) free(st);
    return rc;
}

EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_destroy_v1(uint64_t state) {
    void *ptr = NULL;
    uint32_t rc = efe_native_handle_destroy(&g_handles, state, &ptr);
    if (rc == EFE_NATIVE_STATUS_OK && ptr != NULL) free(ptr);
    return rc;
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
    if (output_len == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
    *output_len = 0u;
    void *ptr = NULL;
    uint32_t rc = efe_native_handle_get(&g_handles, state, &ptr);
    if (rc != EFE_NATIVE_STATUS_OK) return rc;
    CModState *st = (CModState *)ptr;
    st->calls += 1u;

    EfeNativeReader r;
    EfeNativeWriter w;

    if (function_id == 0u) {
        int32_t a = 0, b = 0;
        rc = efe_native_reader_init(&r, input, input_len, 2u);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_read_i32(&r, &a);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_read_i32(&r, &b);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_reader_finish(&r);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        int32_t sum = (int32_t)((uint32_t)a + (uint32_t)b + (uint32_t)(ADD_BIAS));
        efe_native_writer_init(&w, output, output_capacity, 1u, 0u);
        efe_native_write_i32(&w, sum);
        return efe_native_writer_finish(&w, output_len);
    }

    if (function_id == 1u) {
        const uint8_t *vbytes = NULL;
        float factor = 0.0f;
        uint64_t lhash = vec3_hash();
        rc = efe_native_reader_init(&r, input, input_len, 2u);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_read_struct(&r, lhash, (uint32_t)sizeof(Point3), &vbytes);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_read_f32(&r, &factor);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_reader_finish(&r);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        Point3 v;
        memcpy(&v, vbytes, sizeof(v));
        v.x *= factor;
        v.y *= factor;
        v.z *= factor;
        float sum = v.x + v.y + v.z;
        efe_native_writer_init(&w, output, output_capacity, 1u, 1u);
        efe_native_write_f32(&w, sum);
        efe_native_writeback_struct(&w, 0u, lhash, (const uint8_t *)&v, (uint32_t)sizeof(v));
        return efe_native_writer_finish(&w, output_len);
    }

    if (function_id == 2u) {
        const uint8_t *raw = NULL;
        uint32_t len = 0u;
        int32_t key = 0;
        rc = efe_native_reader_init(&r, input, input_len, 2u);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_read_bytes(&r, &raw, &len);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_read_i32(&r, &key);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_reader_finish(&r);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        uint8_t *tmp = len > 0u ? (uint8_t *)malloc(len) : NULL;
        if (len > 0u && tmp == NULL) return EFE_NATIVE_STATUS_INTERNAL;
        for (uint32_t i = 0u; i < len; ++i) tmp[i] = (uint8_t)(raw[i] ^ (uint8_t)key);
        efe_native_writer_init(&w, output, output_capacity, 1u, 1u);
        efe_native_write_i32(&w, (int32_t)len);
        efe_native_writeback_bytes(&w, 0u, tmp, len);
        rc = efe_native_writer_finish(&w, output_len);
        free(tmp);
        return rc;
    }

    if (function_id == 3u) {
        const char *raw = NULL;
        uint32_t len = 0u;
        rc = efe_native_reader_init(&r, input, input_len, 1u);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_read_str(&r, &raw, &len);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        rc = efe_native_reader_finish(&r);
        if (rc != EFE_NATIVE_STATUS_OK) return rc;
        efe_native_writer_init(&w, output, output_capacity, 1u, 0u);
        efe_native_write_i32(&w, (int32_t)len);
        return efe_native_writer_finish(&w, output_len);
    }

    return EFE_NATIVE_STATUS_UNKNOWN_FUNCTION;
}
