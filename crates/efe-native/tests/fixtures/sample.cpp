/* C++17 fixture verifying identical descriptor bytes and exception containment via EFE_NATIVE_GUARD_*. */
#define EFE_NATIVE_IMPLEMENTATION
#include "efe_native.h"

#include <stdexcept>

struct Vec3 {
    float x;
    float y;
    float z;
};

struct Flagged {
    bool flag;
    uint8_t _pad1[3];
    uint32_t id;
    EfeNativeEntity owner;
    float weights[2];
};

EFE_NATIVE_STATIC_ASSERT(sizeof(Vec3) == 12, "Vec3 size");
EFE_NATIVE_STATIC_ASSERT(sizeof(Flagged) == 24, "Flagged size");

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
    { "Vec3", static_cast<uint32_t>(sizeof(Vec3)), static_cast<uint32_t>(alignof(Vec3)), k_vec3_fields, 3u },
    { "Flagged", static_cast<uint32_t>(sizeof(Flagged)), static_cast<uint32_t>(alignof(Flagged)), k_flagged_fields, 4u },
};

static const EfeNativeParamMeta k_dot_params[] = {
    { "a", EFE_NATIVE_TYPE_STRUCT, "Vec3" },
    { "b", EFE_NATIVE_TYPE_STRUCT, "Vec3" },
};
static const EfeNativeParamMeta k_dot_res[] = { { "result", EFE_NATIVE_TYPE_F32, nullptr } };
static const EfeNativeParamMeta k_add_params[] = { { "delta", EFE_NATIVE_TYPE_I32, nullptr } };
static const EfeNativeParamMeta k_add_res[] = { { "result", EFE_NATIVE_TYPE_I32, nullptr } };
static const EfeNativeParamMeta k_check_params[] = {
    { "f", EFE_NATIVE_TYPE_STRUCT, "Flagged" },
    { "tag", EFE_NATIVE_TYPE_STR, nullptr },
    { "buf", EFE_NATIVE_TYPE_BYTES, nullptr },
};
static const EfeNativeParamMeta k_check_res[] = { { "result", EFE_NATIVE_TYPE_BOOL, nullptr } };
static const EfeNativeParamMeta k_scale_params[] = {
    { "k", EFE_NATIVE_TYPE_F64, nullptr },
    { "e", EFE_NATIVE_TYPE_ENTITY, nullptr },
    { "v", EFE_NATIVE_TYPE_I64, nullptr },
};

static const EfeNativeFnMeta k_functions[] = {
    { 0u, "dot", "Return the dot product.", k_dot_params, 2u, k_dot_res, 1u, 0u },
    { 1u, "add_count", "Add delta to the instance counter.", k_add_params, 1u, k_add_res, 1u, 0u },
    { 2u, "check_flag", "Toggle flag, scale weights, and xor buf.", k_check_params, 3u, k_check_res, 1u, 0u },
    { 3u, "scale_all", "Accumulate scaled values into state.", k_scale_params, 3u, nullptr, 0u, 0u },
    { 4u, "trigger_trap", "Raise an explicit trap.", nullptr, 0u, nullptr, 0u, 0u },
    { 5u, "trigger_panic", "Trigger a contained panic or exception.", nullptr, 0u, nullptr, 0u, 0u },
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

struct State {
    int32_t count = 10;
};

static EfeNativeHandleTable g_handles = {};

extern "C" {

uint32_t efe_native_describe_v1(uint8_t *out, uint32_t capacity, uint32_t *written) {
    EFE_NATIVE_GUARD_BEGIN
    return efe_native_encode_descriptor(&k_module, out, capacity, written);
    EFE_NATIVE_GUARD_END
}

uint32_t efe_native_create_v1(uint32_t abi_version, uint64_t *out_state) {
    EFE_NATIVE_GUARD_BEGIN
    if (out_state == nullptr) return EFE_NATIVE_STATUS_INVALID_ARG;
    *out_state = 0u;
    if (abi_version != EFE_NATIVE_ABI_VERSION) return EFE_NATIVE_STATUS_VERSION_MISMATCH;
    State *st = new State();
    uint32_t rc = efe_native_handle_create(&g_handles, abi_version, st, out_state);
    if (rc != EFE_NATIVE_STATUS_OK) delete st;
    return rc;
    EFE_NATIVE_GUARD_END
}

uint32_t efe_native_destroy_v1(uint64_t state) {
    EFE_NATIVE_GUARD_BEGIN
    void *ptr = nullptr;
    uint32_t rc = efe_native_handle_destroy(&g_handles, state, &ptr);
    if (rc == EFE_NATIVE_STATUS_OK && ptr != nullptr) delete static_cast<State *>(ptr);
    return rc;
    EFE_NATIVE_GUARD_END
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
    EFE_NATIVE_GUARD_BEGIN
    if (output_len == nullptr) return EFE_NATIVE_STATUS_INVALID_ARG;
    *output_len = 0u;
    void *raw = nullptr;
    uint32_t rc = efe_native_handle_get(&g_handles, state, &raw);
    if (rc != EFE_NATIVE_STATUS_OK) return rc;
    if (function_id == 5u) {
        (void)efe_native_handle_poison(&g_handles, state);
        throw std::runtime_error("cpp exception must not cross ABI");
    }
    (void)input;
    (void)input_len;
    (void)output;
    (void)output_capacity;
    return EFE_NATIVE_STATUS_UNKNOWN_FUNCTION;
    EFE_NATIVE_GUARD_END
}

} /* extern "C" */
