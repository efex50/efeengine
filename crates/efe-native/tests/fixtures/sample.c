/* C11 fixture implementing the exact same ABI v1 module schema as the Rust test fixture. */
#define EFE_NATIVE_IMPLEMENTATION
#include "efe_native.h"

#include <stdlib.h>

typedef struct Vec3 {
    float x;
    float y;
    float z;
} Vec3;

typedef struct Flagged {
    bool flag;
    uint8_t _pad1[3];
    uint32_t id;
    EfeNativeEntity owner;
    float weights[2];
} Flagged;

EFE_NATIVE_STATIC_ASSERT(sizeof(Vec3) == 12, "Vec3 size");
EFE_NATIVE_STATIC_ASSERT(sizeof(Flagged) == 24, "Flagged size");
EFE_NATIVE_STATIC_ASSERT(offsetof(Flagged, id) == 4, "Flagged.id");
EFE_NATIVE_STATIC_ASSERT(offsetof(Flagged, owner) == 8, "Flagged.owner");
EFE_NATIVE_STATIC_ASSERT(offsetof(Flagged, weights) == 16, "Flagged.weights");

static const EfeNativeFieldMeta k_vec3_fields[] = {
    EFE_NATIVE_FIELD(Vec3, x, EFE_NATIVE_PRIM_F32, 1u),
    EFE_NATIVE_FIELD(Vec3, y, EFE_NATIVE_PRIM_F32, 1u),
    EFE_NATIVE_FIELD(Vec3, z, EFE_NATIVE_PRIM_F32, 1u),
};

static const EfeNativeFieldMeta k_flagged_fields[] = {
    EFE_NATIVE_FIELD(Flagged, flag, EFE_NATIVE_PRIM_BOOL, 1u),
    EFE_NATIVE_FIELD(Flagged, id, EFE_NATIVE_PRIM_U32, 1u),
    EFE_NATIVE_FIELD(Flagged, owner, EFE_NATIVE_PRIM_ENTITY, 1u),
    EFE_NATIVE_FIELD(Flagged, weights, EFE_NATIVE_PRIM_F32, 2u),
};

static const EfeNativeLayoutMeta k_layouts[] = {
    { "Vec3", (uint32_t)sizeof(Vec3), (uint32_t)EFE_NATIVE_ALIGNOF(Vec3), k_vec3_fields, 3u },
    { "Flagged", (uint32_t)sizeof(Flagged), (uint32_t)EFE_NATIVE_ALIGNOF(Flagged), k_flagged_fields, 4u },
};

static const EfeNativeParamMeta k_dot_params[] = {
    { "a", EFE_NATIVE_TYPE_STRUCT, "Vec3" },
    { "b", EFE_NATIVE_TYPE_STRUCT, "Vec3" },
};
static const EfeNativeParamMeta k_dot_res[] = { { "result", EFE_NATIVE_TYPE_F32, NULL } };

static const EfeNativeParamMeta k_add_params[] = { { "delta", EFE_NATIVE_TYPE_I32, NULL } };
static const EfeNativeParamMeta k_add_res[] = { { "result", EFE_NATIVE_TYPE_I32, NULL } };

static const EfeNativeParamMeta k_check_params[] = {
    { "f", EFE_NATIVE_TYPE_STRUCT, "Flagged" },
    { "tag", EFE_NATIVE_TYPE_STR, NULL },
    { "buf", EFE_NATIVE_TYPE_BYTES, NULL },
};
static const EfeNativeParamMeta k_check_res[] = { { "result", EFE_NATIVE_TYPE_BOOL, NULL } };

static const EfeNativeParamMeta k_scale_params[] = {
    { "k", EFE_NATIVE_TYPE_F64, NULL },
    { "e", EFE_NATIVE_TYPE_ENTITY, NULL },
    { "v", EFE_NATIVE_TYPE_I64, NULL },
};

static const EfeNativeFnMeta k_functions[] = {
    { 0u, "dot", "Return the dot product.", k_dot_params, 2u, k_dot_res, 1u, 0u },
    { 1u, "add_count", "Add delta to the instance counter.", k_add_params, 1u, k_add_res, 1u, 0u },
    { 2u, "check_flag", "Toggle flag, scale weights, and xor buf.", k_check_params, 3u, k_check_res, 1u, 0u },
    { 3u, "scale_all", "Accumulate scaled values into state.", k_scale_params, 3u, NULL, 0u, 0u },
    { 4u, "trigger_trap", "Raise an explicit trap.", NULL, 0u, NULL, 0u, 0u },
    { 5u, "trigger_panic", "Trigger a contained panic or exception.", NULL, 0u, NULL, 0u, 0u },
};

static const EfeNativeModuleMeta k_module = {
    "fixture",
    "1.0.0",
    EFE_NATIVE_MODULE_FLAG_STATEFUL,
    k_layouts,
    2u,
    k_functions,
    6u,
};

typedef struct CounterState {
    int32_t count;
    int64_t accum;
} CounterState;

static EfeNativeHandleTable g_handles = { { { 0u, 0u, NULL } } };

uint32_t efe_native_describe_v1(uint8_t *out, uint32_t capacity, uint32_t *written) {
    return efe_native_encode_descriptor(&k_module, out, capacity, written);
}

uint32_t efe_native_create_v1(uint32_t abi_version, uint64_t *out_state) {
    if (out_state == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
    *out_state = 0u;
    if (abi_version != EFE_NATIVE_ABI_VERSION) return EFE_NATIVE_STATUS_VERSION_MISMATCH;
    CounterState *st = (CounterState *)calloc(1u, sizeof(CounterState));
    if (st == NULL) return EFE_NATIVE_STATUS_CREATE_FAILED;
    st->count = 10;
    uint32_t rc = efe_native_handle_create(&g_handles, abi_version, st, out_state);
    if (rc != EFE_NATIVE_STATUS_OK) free(st);
    return rc;
}

uint32_t efe_native_destroy_v1(uint64_t state) {
    void *ptr = NULL;
    uint32_t rc = efe_native_handle_destroy(&g_handles, state, &ptr);
    if (rc == EFE_NATIVE_STATUS_OK && ptr != NULL) free(ptr);
    return rc;
}

uint32_t efe_native_call_v1(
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
    if (input_len > EFE_NATIVE_MAX_CALL_INPUT_BYTES) return EFE_NATIVE_STATUS_BAD_INPUT;
    if (input_len > 0u && input == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;

    void *raw = NULL;
    uint32_t rc = efe_native_handle_get(&g_handles, state, &raw);
    if (rc != EFE_NATIVE_STATUS_OK) return rc;
    CounterState *st = (CounterState *)raw;

    uint64_t vec3_hash = efe_native_layout_hash(&k_layouts[0]);
    uint64_t flagged_hash = efe_native_layout_hash(&k_layouts[1]);
    EfeNativeReader r;
    EfeNativeWriter w;

    switch (function_id) {
        case 0u: {
            const uint8_t *ap = NULL, *bp = NULL;
            Vec3 a, b;
            rc = efe_native_reader_init(&r, input, input_len, 2u);
            if (rc != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_read_struct(&r, vec3_hash, (uint32_t)sizeof(Vec3), &ap)) != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_read_struct(&r, vec3_hash, (uint32_t)sizeof(Vec3), &bp)) != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_reader_finish(&r)) != EFE_NATIVE_STATUS_OK) return rc;
            memcpy(&a, ap, sizeof(Vec3));
            memcpy(&b, bp, sizeof(Vec3));
            float res = a.x * b.x + a.y * b.y + a.z * b.z;
            efe_native_writer_init(&w, output, output_capacity, 1u, 0u);
            efe_native_write_f32(&w, res);
            return efe_native_writer_finish(&w, output_len);
        }
        case 1u: {
            int32_t delta = 0;
            rc = efe_native_reader_init(&r, input, input_len, 1u);
            if (rc != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_read_i32(&r, &delta)) != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_reader_finish(&r)) != EFE_NATIVE_STATUS_OK) return rc;
            st->count += delta;
            efe_native_writer_init(&w, output, output_capacity, 1u, 0u);
            efe_native_write_i32(&w, st->count);
            return efe_native_writer_finish(&w, output_len);
        }
        case 2u: {
            const uint8_t *fp = NULL, *bp = NULL;
            const char *tp = NULL;
            uint32_t tlen = 0, blen = 0, i;
            Flagged f;
            rc = efe_native_reader_init(&r, input, input_len, 3u);
            if (rc != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_read_struct(&r, flagged_hash, (uint32_t)sizeof(Flagged), &fp)) != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_read_str(&r, &tp, &tlen)) != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_read_bytes(&r, &bp, &blen)) != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_reader_finish(&r)) != EFE_NATIVE_STATUS_OK) return rc;
            if (fp[0] > 1u) return EFE_NATIVE_STATUS_BAD_INPUT;
            memset(&f, 0, sizeof(f));
            memcpy(&f, fp, sizeof(Flagged));
            f.flag = !f.flag;
            f.id += tlen;
            f.weights[0] *= 2.0f;
            f.weights[1] += 1.0f;
            memset(f._pad1, 0, sizeof(f._pad1));
            uint8_t *wb = (blen > 0u) ? (uint8_t *)malloc(blen) : NULL;
            if (blen > 0u && wb == NULL) return EFE_NATIVE_STATUS_INTERNAL;
            for (i = 0; i < blen; i++) wb[i] = (uint8_t)(bp[i] ^ 0x5au);
            efe_native_writer_init(&w, output, output_capacity, 1u, 2u);
            efe_native_write_bool(&w, f.flag);
            efe_native_writeback_struct(&w, 0u, flagged_hash, (const uint8_t *)&f, (uint32_t)sizeof(Flagged));
            efe_native_writeback_bytes(&w, 2u, wb, blen);
            free(wb);
            return efe_native_writer_finish(&w, output_len);
        }
        case 3u: {
            double k = 0.0;
            EfeNativeEntity e = { 0u };
            int64_t v = 0;
            rc = efe_native_reader_init(&r, input, input_len, 3u);
            if (rc != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_read_f64(&r, &k)) != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_read_entity(&r, &e)) != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_read_i64(&r, &v)) != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_reader_finish(&r)) != EFE_NATIVE_STATUS_OK) return rc;
            st->accum += v + (int64_t)e.bits + (int64_t)k;
            efe_native_writer_init(&w, output, output_capacity, 0u, 0u);
            return efe_native_writer_finish(&w, output_len);
        }
        case 4u:
            rc = efe_native_reader_init(&r, input, input_len, 0u);
            if (rc != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_reader_finish(&r)) != EFE_NATIVE_STATUS_OK) return rc;
            (void)efe_native_handle_poison(&g_handles, state);
            return EFE_NATIVE_STATUS_TRAP;
        case 5u:
            rc = efe_native_reader_init(&r, input, input_len, 0u);
            if (rc != EFE_NATIVE_STATUS_OK) return rc;
            if ((rc = efe_native_reader_finish(&r)) != EFE_NATIVE_STATUS_OK) return rc;
            (void)efe_native_handle_poison(&g_handles, state);
            return EFE_NATIVE_STATUS_PANIC;
        default:
            return EFE_NATIVE_STATUS_UNKNOWN_FUNCTION;
    }
}
