/* efe_native.h: C/C++ author SDK for efeengine native mods (ABI v1, package D1).
 *
 * Mirrors `crates/efe-native-abi` and `crates/efe-native` exactly.
 * Header-only; define `EFE_NATIVE_IMPLEMENTATION` in exactly one translation unit before
 * including this header to compile the encoder, decoder, FNV-1a hasher, and handle table helpers.
 *
 * ABI v1 rules:
 *   - Exports: `efe_native_describe_v1`, `efe_native_create_v1`,
 *              `efe_native_destroy_v1`, `efe_native_call_v1`.
 *   - Little-endian fixed-width values, zero raw pointers crossing the ABI.
 *   - Caller-owned buffers only; zero allocator ownership transfer.
 *   - Explicit create/destroy with generation-tagged opaque uint64_t handles; no callbacks.
 *   - No global constructors (`__attribute__((constructor))` / `DllMain`).
 *   - C++ mods MUST wrap export bodies with EFE_NATIVE_GUARD_BEGIN / EFE_NATIVE_GUARD_END
 *     so C++ exceptions never cross the C ABI boundary.
 */
#ifndef EFE_NATIVE_H
#define EFE_NATIVE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#ifdef __cplusplus
extern "C" {
#define EFE_NATIVE_STATIC_ASSERT static_assert
#define EFE_NATIVE_ALIGNOF alignof
#define EFE_NATIVE_GUARD_BEGIN try {
#define EFE_NATIVE_GUARD_END } catch (...) { return EFE_NATIVE_STATUS_PANIC; }
#else
#define EFE_NATIVE_STATIC_ASSERT _Static_assert
#define EFE_NATIVE_ALIGNOF _Alignof
#define EFE_NATIVE_GUARD_BEGIN do {
#define EFE_NATIVE_GUARD_END } while (0)
#endif

#if defined(_WIN32) || defined(__CYGWIN__)
#define EFE_NATIVE_EXPORT_SYMBOL __declspec(dllexport)
#elif defined(__GNUC__) || defined(__clang__)
#define EFE_NATIVE_EXPORT_SYMBOL __attribute__((visibility("default")))
#else
#define EFE_NATIVE_EXPORT_SYMBOL
#endif

#define EFE_NATIVE_ABI_VERSION          1u
#define EFE_NATIVE_DESCRIPTOR_MAGIC     0x4E454645u /* "EFEN" little-endian */

#define EFE_NATIVE_MAX_DESCRIPTOR_BYTES (64u * 1024u)
#define EFE_NATIVE_MAX_FUNCTIONS        256u
#define EFE_NATIVE_MAX_PARAMS           32u
#define EFE_NATIVE_MAX_LAYOUTS          256u
#define EFE_NATIVE_MAX_FIELDS           64u
#define EFE_NATIVE_MAX_LAYOUT_BYTES     (64u * 1024u)
#define EFE_NATIVE_MAX_CALL_INPUT_BYTES (1024u * 1024u)
#define EFE_NATIVE_MAX_CALL_OUTPUT_BYTES (1024u * 1024u)
#define EFE_NATIVE_MAX_NAME_BYTES       128u
#define EFE_NATIVE_MAX_DOC_BYTES        (16u * 1024u)
#define EFE_NATIVE_MAX_VERSION_BYTES    64u

#define EFE_NATIVE_MODULE_FLAG_STATEFUL (1u << 0)

#define EFE_NATIVE_STATUS_OK              0u
#define EFE_NATIVE_STATUS_INVALID_ARG     1u
/* From efe_native_call_v1: the function HAS run and its output is lost; the host must not retry. */
#define EFE_NATIVE_STATUS_BUFFER_TOO_SMALL 2u
#define EFE_NATIVE_STATUS_UNKNOWN_FUNCTION 3u
#define EFE_NATIVE_STATUS_BAD_INPUT       4u
#define EFE_NATIVE_STATUS_PANIC           5u
#define EFE_NATIVE_STATUS_VERSION_MISMATCH 6u
#define EFE_NATIVE_STATUS_INVALID_STATE   7u
#define EFE_NATIVE_STATUS_TRAP            8u
#define EFE_NATIVE_STATUS_OUTPUT_TOO_LARGE 9u
#define EFE_NATIVE_STATUS_INTERNAL        10u
#define EFE_NATIVE_STATUS_CREATE_FAILED   11u

#define EFE_NATIVE_TYPE_I32    0u
#define EFE_NATIVE_TYPE_I64    1u
#define EFE_NATIVE_TYPE_F32    2u
#define EFE_NATIVE_TYPE_F64    3u
#define EFE_NATIVE_TYPE_BOOL   4u
#define EFE_NATIVE_TYPE_ENTITY 5u
#define EFE_NATIVE_TYPE_STR    6u
#define EFE_NATIVE_TYPE_BYTES  7u
#define EFE_NATIVE_TYPE_STRUCT 8u

#define EFE_NATIVE_PRIM_U8     0u
#define EFE_NATIVE_PRIM_I8     1u
#define EFE_NATIVE_PRIM_U16    2u
#define EFE_NATIVE_PRIM_I16    3u
#define EFE_NATIVE_PRIM_U32    4u
#define EFE_NATIVE_PRIM_I32    5u
#define EFE_NATIVE_PRIM_U64    6u
#define EFE_NATIVE_PRIM_I64    7u
#define EFE_NATIVE_PRIM_F32    8u
#define EFE_NATIVE_PRIM_F64    9u
#define EFE_NATIVE_PRIM_BOOL   10u
#define EFE_NATIVE_PRIM_ENTITY 11u

#define EFE_NATIVE_MODULE_HEADER_SIZE   48u
#define EFE_NATIVE_FN_ENTRY_SIZE        48u
#define EFE_NATIVE_PARAM_ENTRY_SIZE     24u
#define EFE_NATIVE_LAYOUT_ENTRY_SIZE    32u
#define EFE_NATIVE_FIELD_ENTRY_SIZE     24u
#define EFE_NATIVE_CALL_INPUT_HDR_SIZE  8u
#define EFE_NATIVE_CALL_OUTPUT_HDR_SIZE 8u

/** Entity handle matching `efe_native::Entity` and `hecs::Entity::to_bits`. */
typedef struct EfeNativeEntity {
    uint64_t bits;
} EfeNativeEntity;

/** Fixed-width binary descriptor header (48 bytes, 4-byte aligned, no pointers). */
typedef struct EfeNativeModule {
    uint32_t magic;
    uint32_t abi_version;
    uint32_t descriptor_size;
    uint32_t function_count;
    uint32_t layout_count;
    uint32_t flags;
    uint32_t id_offset;
    uint32_t id_len;
    uint32_t version_offset;
    uint32_t version_len;
    uint32_t functions_offset;
    uint32_t layouts_offset;
} EfeNativeModule;

/** Fixed-width binary descriptor entry for one exported function (48 bytes, 8-byte aligned). */
typedef struct EfeNativeFn {
    uint32_t id;
    uint32_t name_offset;
    uint32_t name_len;
    uint32_t doc_offset;
    uint32_t doc_len;
    uint32_t params_offset;
    uint32_t param_count;
    uint32_t results_offset;
    uint32_t result_count;
    uint32_t flags;
    uint64_t signature_hash;
} EfeNativeFn;

/** Fixed-width binary descriptor entry for one parameter or result (24 bytes, 4-byte aligned). */
typedef struct EfeNativeParam {
    uint32_t name_offset;
    uint32_t name_len;
    uint32_t ty_tag;
    uint32_t struct_name_offset;
    uint32_t struct_name_len;
    uint32_t reserved;
} EfeNativeParam;

/** Fixed-width binary descriptor entry for one struct layout (32 bytes, 8-byte aligned). */
typedef struct EfeNativeLayout {
    uint32_t name_offset;
    uint32_t name_len;
    uint32_t size;
    uint32_t align;
    uint32_t fields_offset;
    uint32_t field_count;
    uint64_t layout_hash;
} EfeNativeLayout;

/** Fixed-width binary descriptor entry for one struct field (24 bytes, 4-byte aligned). */
typedef struct EfeNativeField {
    uint32_t name_offset;
    uint32_t name_len;
    uint32_t offset;
    uint32_t prim_tag;
    uint32_t count;
    uint32_t reserved;
} EfeNativeField;

EFE_NATIVE_STATIC_ASSERT(sizeof(EfeNativeModule) == 48, "EfeNativeModule size");
EFE_NATIVE_STATIC_ASSERT(EFE_NATIVE_ALIGNOF(EfeNativeModule) == 4, "EfeNativeModule align");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, magic) == 0, "EfeNativeModule.magic");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, abi_version) == 4, "EfeNativeModule.abi_version");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, descriptor_size) == 8, "EfeNativeModule.descriptor_size");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, function_count) == 12, "EfeNativeModule.function_count");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, layout_count) == 16, "EfeNativeModule.layout_count");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, flags) == 20, "EfeNativeModule.flags");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, id_offset) == 24, "EfeNativeModule.id_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, id_len) == 28, "EfeNativeModule.id_len");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, version_offset) == 32, "EfeNativeModule.version_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, version_len) == 36, "EfeNativeModule.version_len");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, functions_offset) == 40, "EfeNativeModule.functions_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeModule, layouts_offset) == 44, "EfeNativeModule.layouts_offset");

EFE_NATIVE_STATIC_ASSERT(sizeof(EfeNativeFn) == 48, "EfeNativeFn size");
EFE_NATIVE_STATIC_ASSERT(EFE_NATIVE_ALIGNOF(EfeNativeFn) == 8, "EfeNativeFn align");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, id) == 0, "EfeNativeFn.id");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, name_offset) == 4, "EfeNativeFn.name_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, name_len) == 8, "EfeNativeFn.name_len");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, doc_offset) == 12, "EfeNativeFn.doc_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, doc_len) == 16, "EfeNativeFn.doc_len");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, params_offset) == 20, "EfeNativeFn.params_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, param_count) == 24, "EfeNativeFn.param_count");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, results_offset) == 28, "EfeNativeFn.results_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, result_count) == 32, "EfeNativeFn.result_count");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, flags) == 36, "EfeNativeFn.flags");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeFn, signature_hash) == 40, "EfeNativeFn.signature_hash");

EFE_NATIVE_STATIC_ASSERT(sizeof(EfeNativeParam) == 24, "EfeNativeParam size");
EFE_NATIVE_STATIC_ASSERT(EFE_NATIVE_ALIGNOF(EfeNativeParam) == 4, "EfeNativeParam align");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeParam, name_offset) == 0, "EfeNativeParam.name_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeParam, name_len) == 4, "EfeNativeParam.name_len");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeParam, ty_tag) == 8, "EfeNativeParam.ty_tag");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeParam, struct_name_offset) == 12, "EfeNativeParam.struct_name_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeParam, struct_name_len) == 16, "EfeNativeParam.struct_name_len");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeParam, reserved) == 20, "EfeNativeParam.reserved");

EFE_NATIVE_STATIC_ASSERT(sizeof(EfeNativeLayout) == 32, "EfeNativeLayout size");
EFE_NATIVE_STATIC_ASSERT(EFE_NATIVE_ALIGNOF(EfeNativeLayout) == 8, "EfeNativeLayout align");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeLayout, name_offset) == 0, "EfeNativeLayout.name_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeLayout, name_len) == 4, "EfeNativeLayout.name_len");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeLayout, size) == 8, "EfeNativeLayout.size");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeLayout, align) == 12, "EfeNativeLayout.align");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeLayout, fields_offset) == 16, "EfeNativeLayout.fields_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeLayout, field_count) == 20, "EfeNativeLayout.field_count");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeLayout, layout_hash) == 24, "EfeNativeLayout.layout_hash");

EFE_NATIVE_STATIC_ASSERT(sizeof(EfeNativeField) == 24, "EfeNativeField size");
EFE_NATIVE_STATIC_ASSERT(EFE_NATIVE_ALIGNOF(EfeNativeField) == 4, "EfeNativeField align");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeField, name_offset) == 0, "EfeNativeField.name_offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeField, name_len) == 4, "EfeNativeField.name_len");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeField, offset) == 8, "EfeNativeField.offset");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeField, prim_tag) == 12, "EfeNativeField.prim_tag");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeField, count) == 16, "EfeNativeField.count");
EFE_NATIVE_STATIC_ASSERT(offsetof(EfeNativeField, reserved) == 20, "EfeNativeField.reserved");

/* Declarative C metadata structs passed to `efe_native_encode_descriptor`. */
typedef struct EfeNativeFieldMeta {
    const char *name;
    uint32_t offset;
    uint32_t prim_tag;
    uint32_t count;
} EfeNativeFieldMeta;

typedef struct EfeNativeLayoutMeta {
    const char *name;
    uint32_t size;
    uint32_t align;
    const EfeNativeFieldMeta *fields;
    uint32_t field_count;
} EfeNativeLayoutMeta;

typedef struct EfeNativeParamMeta {
    const char *name;
    uint32_t ty_tag;
    const char *struct_name; /* NULL unless ty_tag == EFE_NATIVE_TYPE_STRUCT */
} EfeNativeParamMeta;

typedef struct EfeNativeFnMeta {
    uint32_t id;
    const char *name;
    const char *doc;
    const EfeNativeParamMeta *params;
    uint32_t param_count;
    const EfeNativeParamMeta *results;
    uint32_t result_count;
    uint32_t flags;
} EfeNativeFnMeta;

typedef struct EfeNativeModuleMeta {
    const char *id;
    const char *version;
    uint32_t flags;
    const EfeNativeLayoutMeta *layouts;
    uint32_t layout_count;
    const EfeNativeFnMeta *functions;
    uint32_t function_count;
} EfeNativeModuleMeta;

/* ABI v1 exported entry points (implemented by every native mod library). */
EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_describe_v1(uint8_t *out, uint32_t capacity, uint32_t *written);
EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_create_v1(uint32_t abi_version, uint64_t *out_state);
EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_destroy_v1(uint64_t state);
EFE_NATIVE_EXPORT_SYMBOL uint32_t efe_native_call_v1(
    uint64_t state,
    uint32_t function_id,
    const uint8_t *input,
    uint32_t input_len,
    uint8_t *output,
    uint32_t output_capacity,
    uint32_t *output_len
);

/* Bounds-checked call input reader and output writer. */
typedef struct EfeNativeReader {
    const uint8_t *data;
    uint32_t len;
    uint32_t pos;
    uint32_t arg_count;
} EfeNativeReader;

typedef struct EfeNativeWriter {
    uint8_t *data;
    uint32_t capacity;
    uint32_t pos;
    bool overflow;
} EfeNativeWriter;

/* Small fixed-capacity generation-tagged opaque handle table for C mods. */
#ifndef EFE_NATIVE_HANDLE_CAP
#define EFE_NATIVE_HANDLE_CAP 64u
#endif

typedef struct EfeNativeHandleSlot {
    uint32_t gen;
    uint32_t state; /* 0 = empty, 1 = ready, 2 = poisoned */
    void *ptr;
} EfeNativeHandleSlot;

typedef struct EfeNativeHandleTable {
    EfeNativeHandleSlot slots[EFE_NATIVE_HANDLE_CAP];
} EfeNativeHandleTable;

/* Helper function declarations (defined under EFE_NATIVE_IMPLEMENTATION). */
uint64_t efe_native_fnv1a64_init(void);
uint64_t efe_native_fnv1a64_bytes(uint64_t h, const uint8_t *data, size_t len);
uint64_t efe_native_fnv1a64_u8(uint64_t h, uint8_t v);
uint64_t efe_native_fnv1a64_u32(uint64_t h, uint32_t v);
uint64_t efe_native_fnv1a64_u64(uint64_t h, uint64_t v);
uint64_t efe_native_fnv1a64_str(uint64_t h, const char *s);
uint64_t efe_native_layout_hash(const EfeNativeLayoutMeta *lay);
uint64_t efe_native_signature_hash(const EfeNativeFnMeta *fn, const EfeNativeLayoutMeta *layouts, uint32_t layout_count);
uint32_t efe_native_encode_descriptor(const EfeNativeModuleMeta *mod, uint8_t *out, uint32_t capacity, uint32_t *written);

uint32_t efe_native_reader_init(EfeNativeReader *r, const uint8_t *data, uint32_t len, uint32_t expected_args);
uint32_t efe_native_read_i32(EfeNativeReader *r, int32_t *out);
uint32_t efe_native_read_i64(EfeNativeReader *r, int64_t *out);
uint32_t efe_native_read_f32(EfeNativeReader *r, float *out);
uint32_t efe_native_read_f64(EfeNativeReader *r, double *out);
uint32_t efe_native_read_bool(EfeNativeReader *r, bool *out);
uint32_t efe_native_read_entity(EfeNativeReader *r, EfeNativeEntity *out);
uint32_t efe_native_read_str(EfeNativeReader *r, const char **out_ptr, uint32_t *out_len);
uint32_t efe_native_read_bytes(EfeNativeReader *r, const uint8_t **out_ptr, uint32_t *out_len);
uint32_t efe_native_read_struct(EfeNativeReader *r, uint64_t expected_hash, uint32_t expected_size, const uint8_t **out_ptr);
uint32_t efe_native_reader_finish(const EfeNativeReader *r);

void efe_native_writer_init(EfeNativeWriter *w, uint8_t *data, uint32_t capacity, uint32_t result_count, uint32_t writeback_count);
void efe_native_write_i32(EfeNativeWriter *w, int32_t v);
void efe_native_write_i64(EfeNativeWriter *w, int64_t v);
void efe_native_write_f32(EfeNativeWriter *w, float v);
void efe_native_write_f64(EfeNativeWriter *w, double v);
void efe_native_write_bool(EfeNativeWriter *w, bool v);
void efe_native_write_entity(EfeNativeWriter *w, EfeNativeEntity v);
void efe_native_writeback_bytes(EfeNativeWriter *w, uint32_t param_index, const uint8_t *ptr, uint32_t len);
void efe_native_writeback_struct(EfeNativeWriter *w, uint32_t param_index, uint64_t layout_hash, const uint8_t *ptr, uint32_t size);
uint32_t efe_native_writer_finish(const EfeNativeWriter *w, uint32_t *output_len);

/* Helper macros for C/C++ layout declarations (no global constructors). */
#define EFE_NATIVE_FIELD(Struct, field, prim_tag, count) \
    { #field, (uint32_t)offsetof(Struct, field), (prim_tag), (count) }

uint32_t efe_native_handle_create(EfeNativeHandleTable *t, uint32_t abi_version, void *ptr, uint64_t *out_state);
uint32_t efe_native_handle_get(const EfeNativeHandleTable *t, uint64_t handle, void **out_ptr);
uint32_t efe_native_handle_poison(EfeNativeHandleTable *t, uint64_t handle);
uint32_t efe_native_handle_destroy(EfeNativeHandleTable *t, uint64_t handle, void **out_ptr);

#ifdef EFE_NATIVE_IMPLEMENTATION

static uint32_t efe_native_prim_size_(uint32_t tag) {
    switch (tag) {
        case EFE_NATIVE_PRIM_U8:
        case EFE_NATIVE_PRIM_I8:
        case EFE_NATIVE_PRIM_BOOL: return 1u;
        case EFE_NATIVE_PRIM_U16:
        case EFE_NATIVE_PRIM_I16: return 2u;
        case EFE_NATIVE_PRIM_U32:
        case EFE_NATIVE_PRIM_I32:
        case EFE_NATIVE_PRIM_F32: return 4u;
        case EFE_NATIVE_PRIM_U64:
        case EFE_NATIVE_PRIM_I64:
        case EFE_NATIVE_PRIM_F64:
        case EFE_NATIVE_PRIM_ENTITY: return 8u;
        default: return 0u;
    }
}

static int efe_native_strcmp_u8_(const char *a, const char *b) {
    const unsigned char *ua = (const unsigned char *)a;
    const unsigned char *ub = (const unsigned char *)b;
    while (*ua && *ua == *ub) { ua++; ub++; }
    return (int)*ua - (int)*ub;
}

static void efe_native_put_u32_le_(uint8_t *dst, uint32_t v) {
    dst[0] = (uint8_t)(v & 0xffu);
    dst[1] = (uint8_t)((v >> 8) & 0xffu);
    dst[2] = (uint8_t)((v >> 16) & 0xffu);
    dst[3] = (uint8_t)((v >> 24) & 0xffu);
}

static void efe_native_put_u64_le_(uint8_t *dst, uint64_t v) {
    efe_native_put_u32_le_(dst, (uint32_t)(v & 0xffffffffu));
    efe_native_put_u32_le_(dst + 4, (uint32_t)(v >> 32));
}

static uint32_t efe_native_get_u32_le_(const uint8_t *src) {
    return ((uint32_t)src[0]) | ((uint32_t)src[1] << 8) | ((uint32_t)src[2] << 16) | ((uint32_t)src[3] << 24);
}

static uint64_t efe_native_get_u64_le_(const uint8_t *src) {
    return (uint64_t)efe_native_get_u32_le_(src) | ((uint64_t)efe_native_get_u32_le_(src + 4) << 32);
}

static bool efe_native_is_valid_utf8_(const uint8_t *s, uint32_t len) {
    uint32_t i = 0;
    while (i < len) {
        uint8_t b0 = s[i];
        if (b0 < 0x80u) {
            i += 1u;
        } else if ((b0 & 0xe0u) == 0xc0u) {
            if (i + 2u > len || b0 < 0xc2u || (s[i + 1u] & 0xc0u) != 0x80u) return false;
            i += 2u;
        } else if ((b0 & 0xf0u) == 0xe0u) {
            if (i + 3u > len) return false;
            uint8_t b1 = s[i + 1u], b2 = s[i + 2u];
            if ((b1 & 0xc0u) != 0x80u || (b2 & 0xc0u) != 0x80u) return false;
            if ((b0 == 0xe0u && b1 < 0xa0u) || (b0 == 0xedu && b1 >= 0xa0u)) return false;
            i += 3u;
        } else if ((b0 & 0xf8u) == 0xf0u) {
            if (i + 4u > len) return false;
            uint8_t b1 = s[i + 1u], b2 = s[i + 2u], b3 = s[i + 3u];
            if ((b1 & 0xc0u) != 0x80u || (b2 & 0xc0u) != 0x80u || (b3 & 0xc0u) != 0x80u) return false;
            if ((b0 == 0xf0u && b1 < 0x90u) || (b0 == 0xf4u && b1 >= 0x90u) || b0 > 0xf4u) return false;
            i += 4u;
        } else {
            return false;
        }
    }
    return true;
}

uint64_t efe_native_fnv1a64_init(void) { return 0xcbf29ce484222325ULL; }

uint64_t efe_native_fnv1a64_bytes(uint64_t h, const uint8_t *data, size_t len) {
    size_t i;
    for (i = 0; i < len; i++) {
        h ^= (uint64_t)data[i];
        h *= 0x00000100000001b3ULL;
    }
    return h;
}

uint64_t efe_native_fnv1a64_u8(uint64_t h, uint8_t v) { return efe_native_fnv1a64_bytes(h, &v, 1); }

uint64_t efe_native_fnv1a64_u32(uint64_t h, uint32_t v) {
    uint8_t b[4];
    efe_native_put_u32_le_(b, v);
    return efe_native_fnv1a64_bytes(h, b, 4);
}

uint64_t efe_native_fnv1a64_u64(uint64_t h, uint64_t v) {
    uint8_t b[8];
    efe_native_put_u64_le_(b, v);
    return efe_native_fnv1a64_bytes(h, b, 8);
}

uint64_t efe_native_fnv1a64_str(uint64_t h, const char *s) {
    size_t n = strlen(s);
    h = efe_native_fnv1a64_u32(h, (uint32_t)n);
    return efe_native_fnv1a64_bytes(h, (const uint8_t *)s, n);
}

uint64_t efe_native_layout_hash(const EfeNativeLayoutMeta *lay) {
    uint32_t order[EFE_NATIVE_MAX_FIELDS];
    uint32_t i, j;
    if (lay == NULL || lay->name == NULL || lay->field_count > EFE_NATIVE_MAX_FIELDS) return 0u;
    for (i = 0; i < lay->field_count; i++) order[i] = i;
    for (i = 1; i < lay->field_count; i++) {
        uint32_t cur = order[i];
        j = i;
        while (j > 0) {
            const EfeNativeFieldMeta *a = &lay->fields[order[j - 1u]];
            const EfeNativeFieldMeta *b = &lay->fields[cur];
            if (a->offset < b->offset || (a->offset == b->offset && efe_native_strcmp_u8_(a->name, b->name) <= 0)) break;
            order[j] = order[j - 1u];
            j--;
        }
        order[j] = cur;
    }
    uint64_t h = efe_native_fnv1a64_init();
    h = efe_native_fnv1a64_bytes(h, (const uint8_t *)"efe-native-layout-v1", 20);
    h = efe_native_fnv1a64_str(h, lay->name);
    h = efe_native_fnv1a64_u32(h, lay->size);
    h = efe_native_fnv1a64_u32(h, lay->align);
    h = efe_native_fnv1a64_u32(h, lay->field_count);
    for (i = 0; i < lay->field_count; i++) {
        const EfeNativeFieldMeta *f = &lay->fields[order[i]];
        h = efe_native_fnv1a64_str(h, f->name);
        h = efe_native_fnv1a64_u32(h, f->offset);
        h = efe_native_fnv1a64_u8(h, (uint8_t)f->prim_tag);
        h = efe_native_fnv1a64_u32(h, f->count);
    }
    return h;
}

uint64_t efe_native_signature_hash(const EfeNativeFnMeta *fn, const EfeNativeLayoutMeta *layouts, uint32_t layout_count) {
    uint64_t h = efe_native_fnv1a64_init();
    uint32_t i, k;
    h = efe_native_fnv1a64_bytes(h, (const uint8_t *)"efe-native-sig-v1", 17);
    h = efe_native_fnv1a64_u32(h, fn->id);
    h = efe_native_fnv1a64_str(h, fn->name);
    h = efe_native_fnv1a64_u32(h, fn->param_count);
    for (i = 0; i < fn->param_count; i++) {
        const EfeNativeParamMeta *p = &fn->params[i];
        h = efe_native_fnv1a64_str(h, p->name);
        h = efe_native_fnv1a64_u8(h, (uint8_t)p->ty_tag);
        if (p->ty_tag == EFE_NATIVE_TYPE_STRUCT && p->struct_name != NULL) {
            uint64_t lhash = 0;
            for (k = 0; k < layout_count; k++) {
                if (efe_native_strcmp_u8_(layouts[k].name, p->struct_name) == 0) {
                    lhash = efe_native_layout_hash(&layouts[k]);
                    break;
                }
            }
            h = efe_native_fnv1a64_str(h, p->struct_name);
            h = efe_native_fnv1a64_u64(h, lhash);
        }
    }
    h = efe_native_fnv1a64_u32(h, fn->result_count);
    for (i = 0; i < fn->result_count; i++) {
        const EfeNativeParamMeta *r = &fn->results[i];
        h = efe_native_fnv1a64_str(h, r->name);
        h = efe_native_fnv1a64_u8(h, (uint8_t)r->ty_tag);
    }
    return h;
}

static uint32_t efe_native_align_up_(uint32_t v, uint32_t a) {
    uint32_t rem = v % a;
    return rem == 0u ? v : (v + (a - rem));
}

typedef struct EfeNativeStrPool_ {
    uint8_t *buf;
    uint32_t base;
    uint32_t pos;
    uint32_t cap;
    bool dry;
    bool overflow;
} EfeNativeStrPool_;

static void efe_native_pool_add_(EfeNativeStrPool_ *pool, const char *s, uint32_t *off_out, uint32_t *len_out) {
    size_t slen = strlen(s);
    if (slen > EFE_NATIVE_MAX_DESCRIPTOR_BYTES || pool->pos > EFE_NATIVE_MAX_DESCRIPTOR_BYTES - (uint32_t)slen) {
        pool->overflow = true;
        *off_out = 0;
        *len_out = 0;
        return;
    }
    uint32_t n = (uint32_t)slen;
    *off_out = pool->base + pool->pos;
    *len_out = n;
    if (!pool->dry) {
        if (pool->base + pool->pos + n > pool->cap) {
            pool->overflow = true;
            return;
        }
        memcpy(pool->buf + pool->base + pool->pos, s, n);
    }
    pool->pos += n;
}

uint32_t efe_native_encode_descriptor(const EfeNativeModuleMeta *mod, uint8_t *out, uint32_t capacity, uint32_t *written) {
    uint32_t i, j;
    if (written == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
    *written = 0;
    if (mod == NULL || mod->id == NULL || mod->id[0] == '\0' || mod->version == NULL || mod->version[0] == '\0') {
        return EFE_NATIVE_STATUS_INVALID_ARG;
    }
    if ((mod->flags & ~EFE_NATIVE_MODULE_FLAG_STATEFUL) != 0u) return EFE_NATIVE_STATUS_INVALID_ARG;
    if (mod->layout_count > EFE_NATIVE_MAX_LAYOUTS || mod->function_count > EFE_NATIVE_MAX_FUNCTIONS) {
        return EFE_NATIVE_STATUS_INVALID_ARG;
    }

    uint32_t lay_order[EFE_NATIVE_MAX_LAYOUTS];
    uint32_t fn_order[EFE_NATIVE_MAX_FUNCTIONS];
    uint32_t total_fields = 0;
    uint32_t total_params = 0;

    for (i = 0; i < mod->layout_count; i++) {
        const EfeNativeLayoutMeta *l = &mod->layouts[i];
        uint32_t k;
        if (l->name == NULL || l->name[0] == '\0' || l->size > EFE_NATIVE_MAX_LAYOUT_BYTES || l->field_count > EFE_NATIVE_MAX_FIELDS ||
            l->align == 0 || (l->align & (l->align - 1u)) != 0 || (l->size % l->align) != 0) {
            return EFE_NATIVE_STATUS_INVALID_ARG;
        }
        for (k = 0; k < i; k++) {
            if (efe_native_strcmp_u8_(mod->layouts[k].name, l->name) == 0) return EFE_NATIVE_STATUS_INVALID_ARG;
        }
        for (j = 0; j < l->field_count; j++) {
            const EfeNativeFieldMeta *f = &l->fields[j];
            uint32_t psz = efe_native_prim_size_(f->prim_tag);
            if (f->name == NULL || f->name[0] == '\0' || psz == 0 || f->count == 0 || (f->offset % psz) != 0 || psz > l->align) {
                return EFE_NATIVE_STATUS_INVALID_ARG;
            }
            if (f->count > l->size / psz || f->offset > l->size - psz * f->count) {
                return EFE_NATIVE_STATUS_INVALID_ARG;
            }
            uint32_t f_end = f->offset + psz * f->count;
            for (k = 0; k < j; k++) {
                const EfeNativeFieldMeta *o = &l->fields[k];
                uint32_t o_end = o->offset + efe_native_prim_size_(o->prim_tag) * o->count;
                if (efe_native_strcmp_u8_(o->name, f->name) == 0) return EFE_NATIVE_STATUS_INVALID_ARG;
                if (f->offset < o_end && o->offset < f_end) return EFE_NATIVE_STATUS_INVALID_ARG;
            }
        }
        total_fields += l->field_count;
        lay_order[i] = i;
    }
    for (i = 1; i < mod->layout_count; i++) {
        uint32_t cur = lay_order[i];
        j = i;
        while (j > 0 && efe_native_strcmp_u8_(mod->layouts[lay_order[j - 1u]].name, mod->layouts[cur].name) > 0) {
            lay_order[j] = lay_order[j - 1u];
            j--;
        }
        lay_order[j] = cur;
    }

    for (i = 0; i < mod->function_count; i++) {
        const EfeNativeFnMeta *fn = &mod->functions[i];
        bool doc_has_non_ws = false;
        const char *dp;
        uint32_t k;
        if (fn->name == NULL || fn->name[0] == '\0' || fn->doc == NULL || fn->flags != 0u) return EFE_NATIVE_STATUS_INVALID_ARG;
        for (dp = fn->doc; *dp != '\0'; dp++) {
            if (*dp != ' ' && *dp != '\t' && *dp != '\r' && *dp != '\n') { doc_has_non_ws = true; break; }
        }
        if (!doc_has_non_ws) return EFE_NATIVE_STATUS_INVALID_ARG;
        for (k = 0; k < i; k++) {
            if (efe_native_strcmp_u8_(mod->functions[k].name, fn->name) == 0) return EFE_NATIVE_STATUS_INVALID_ARG;
        }
        if (fn->param_count > EFE_NATIVE_MAX_PARAMS || fn->result_count > 1u) return EFE_NATIVE_STATUS_INVALID_ARG;
        for (j = 0; j < fn->param_count; j++) {
            if (fn->params[j].name == NULL || fn->params[j].name[0] == '\0') return EFE_NATIVE_STATUS_INVALID_ARG;
            for (k = 0; k < j; k++) {
                if (efe_native_strcmp_u8_(fn->params[k].name, fn->params[j].name) == 0) return EFE_NATIVE_STATUS_INVALID_ARG;
            }
            if (fn->params[j].ty_tag == EFE_NATIVE_TYPE_STRUCT) {
                bool found = false;
                if (fn->params[j].struct_name == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
                for (k = 0; k < mod->layout_count; k++) {
                    if (efe_native_strcmp_u8_(mod->layouts[k].name, fn->params[j].struct_name) == 0) { found = true; break; }
                }
                if (!found) return EFE_NATIVE_STATUS_INVALID_ARG;
            } else if (fn->params[j].ty_tag > EFE_NATIVE_TYPE_STRUCT) {
                return EFE_NATIVE_STATUS_INVALID_ARG;
            }
        }
        if (fn->result_count == 1u) {
            if (fn->results[0].name == NULL || fn->results[0].name[0] == '\0' || fn->results[0].ty_tag > EFE_NATIVE_TYPE_ENTITY) {
                return EFE_NATIVE_STATUS_INVALID_ARG;
            }
            for (k = 0; k < fn->param_count; k++) {
                if (efe_native_strcmp_u8_(fn->params[k].name, fn->results[0].name) == 0) return EFE_NATIVE_STATUS_INVALID_ARG;
            }
        }
        total_params += fn->param_count + fn->result_count;
        fn_order[i] = i;
    }
    for (i = 1; i < mod->function_count; i++) {
        uint32_t cur = fn_order[i];
        j = i;
        while (j > 0 && mod->functions[fn_order[j - 1u]].id > mod->functions[cur].id) {
            fn_order[j] = fn_order[j - 1u];
            j--;
        }
        fn_order[j] = cur;
    }
    for (i = 0; i < mod->function_count; i++) {
        if (mod->functions[fn_order[i]].id != i) return EFE_NATIVE_STATUS_INVALID_ARG;
    }

    uint32_t functions_offset = efe_native_align_up_(EFE_NATIVE_MODULE_HEADER_SIZE, 8u);
    uint32_t layouts_offset = efe_native_align_up_(functions_offset + mod->function_count * EFE_NATIVE_FN_ENTRY_SIZE, 8u);
    uint32_t params_base = efe_native_align_up_(layouts_offset + mod->layout_count * EFE_NATIVE_LAYOUT_ENTRY_SIZE, 4u);
    uint32_t fields_base = efe_native_align_up_(params_base + total_params * EFE_NATIVE_PARAM_ENTRY_SIZE, 4u);
    uint32_t strings_base = fields_base + total_fields * EFE_NATIVE_FIELD_ENTRY_SIZE;
    if (strings_base > EFE_NATIVE_MAX_DESCRIPTOR_BYTES) return EFE_NATIVE_STATUS_OUTPUT_TOO_LARGE;

    /* Pass 1: measure string pool size (must match Rust's string emission order verbatim). */
    EfeNativeStrPool_ pool;
    pool.buf = NULL; pool.base = strings_base; pool.pos = 0; pool.cap = 0; pool.dry = true; pool.overflow = false;
    uint32_t off, len;
    efe_native_pool_add_(&pool, mod->id, &off, &len);
    efe_native_pool_add_(&pool, mod->version, &off, &len);
    for (i = 0; i < mod->layout_count; i++) {
        const EfeNativeLayoutMeta *l = &mod->layouts[lay_order[i]];
        uint32_t fo[EFE_NATIVE_MAX_FIELDS];
        efe_native_pool_add_(&pool, l->name, &off, &len);
        for (j = 0; j < l->field_count; j++) fo[j] = j;
        for (j = 1; j < l->field_count; j++) {
            uint32_t cur = fo[j], k = j;
            while (k > 0) {
                const EfeNativeFieldMeta *a = &l->fields[fo[k - 1u]], *b = &l->fields[cur];
                if (a->offset < b->offset || (a->offset == b->offset && efe_native_strcmp_u8_(a->name, b->name) <= 0)) break;
                fo[k] = fo[k - 1u]; k--;
            }
            fo[k] = cur;
        }
        for (j = 0; j < l->field_count; j++) efe_native_pool_add_(&pool, l->fields[fo[j]].name, &off, &len);
    }
    for (i = 0; i < mod->function_count; i++) {
        const EfeNativeFnMeta *fn = &mod->functions[fn_order[i]];
        efe_native_pool_add_(&pool, fn->name, &off, &len);
        efe_native_pool_add_(&pool, fn->doc, &off, &len);
        for (j = 0; j < fn->param_count; j++) {
            efe_native_pool_add_(&pool, fn->params[j].name, &off, &len);
            if (fn->params[j].ty_tag == EFE_NATIVE_TYPE_STRUCT) efe_native_pool_add_(&pool, fn->params[j].struct_name, &off, &len);
        }
        for (j = 0; j < fn->result_count; j++) efe_native_pool_add_(&pool, fn->results[j].name, &off, &len);
    }
    if (pool.overflow || strings_base + pool.pos > EFE_NATIVE_MAX_DESCRIPTOR_BYTES) return EFE_NATIVE_STATUS_OUTPUT_TOO_LARGE;

    uint32_t total_size = strings_base + pool.pos;
    *written = total_size;
    if (out == NULL || capacity < total_size) return EFE_NATIVE_STATUS_BUFFER_TOO_SMALL;

    /* Pass 2: write header, tables, and string pool. */
    memset(out, 0, total_size);
    pool.buf = out; pool.pos = 0; pool.cap = total_size; pool.dry = false; pool.overflow = false;
    uint32_t id_off, id_len, ver_off, ver_len;
    efe_native_pool_add_(&pool, mod->id, &id_off, &id_len);
    efe_native_pool_add_(&pool, mod->version, &ver_off, &ver_len);

    efe_native_put_u32_le_(out + 0, EFE_NATIVE_DESCRIPTOR_MAGIC);
    efe_native_put_u32_le_(out + 4, EFE_NATIVE_ABI_VERSION);
    efe_native_put_u32_le_(out + 8, total_size);
    efe_native_put_u32_le_(out + 12, mod->function_count);
    efe_native_put_u32_le_(out + 16, mod->layout_count);
    efe_native_put_u32_le_(out + 20, mod->flags);
    efe_native_put_u32_le_(out + 24, id_off);
    efe_native_put_u32_le_(out + 28, id_len);
    efe_native_put_u32_le_(out + 32, ver_off);
    efe_native_put_u32_le_(out + 36, ver_len);
    efe_native_put_u32_le_(out + 40, mod->function_count == 0 ? 0u : functions_offset);
    efe_native_put_u32_le_(out + 44, mod->layout_count == 0 ? 0u : layouts_offset);

    uint32_t field_cursor = fields_base;
    for (i = 0; i < mod->layout_count; i++) {
        const EfeNativeLayoutMeta *l = &mod->layouts[lay_order[i]];
        uint32_t fo[EFE_NATIVE_MAX_FIELDS];
        uint32_t lname_off, lname_len;
        uint32_t fstart = l->field_count == 0 ? 0u : field_cursor;
        efe_native_pool_add_(&pool, l->name, &lname_off, &lname_len);
        for (j = 0; j < l->field_count; j++) fo[j] = j;
        for (j = 1; j < l->field_count; j++) {
            uint32_t cur = fo[j], k = j;
            while (k > 0) {
                const EfeNativeFieldMeta *a = &l->fields[fo[k - 1u]], *b = &l->fields[cur];
                if (a->offset < b->offset || (a->offset == b->offset && efe_native_strcmp_u8_(a->name, b->name) <= 0)) break;
                fo[k] = fo[k - 1u]; k--;
            }
            fo[k] = cur;
        }
        for (j = 0; j < l->field_count; j++) {
            const EfeNativeFieldMeta *f = &l->fields[fo[j]];
            uint32_t fno, fnl;
            efe_native_pool_add_(&pool, f->name, &fno, &fnl);
            efe_native_put_u32_le_(out + field_cursor + 0, fno);
            efe_native_put_u32_le_(out + field_cursor + 4, fnl);
            efe_native_put_u32_le_(out + field_cursor + 8, f->offset);
            efe_native_put_u32_le_(out + field_cursor + 12, f->prim_tag);
            efe_native_put_u32_le_(out + field_cursor + 16, f->count);
            efe_native_put_u32_le_(out + field_cursor + 20, 0u);
            field_cursor += EFE_NATIVE_FIELD_ENTRY_SIZE;
        }
        uint32_t lat = layouts_offset + i * EFE_NATIVE_LAYOUT_ENTRY_SIZE;
        efe_native_put_u32_le_(out + lat + 0, lname_off);
        efe_native_put_u32_le_(out + lat + 4, lname_len);
        efe_native_put_u32_le_(out + lat + 8, l->size);
        efe_native_put_u32_le_(out + lat + 12, l->align);
        efe_native_put_u32_le_(out + lat + 16, fstart);
        efe_native_put_u32_le_(out + lat + 20, l->field_count);
        efe_native_put_u64_le_(out + lat + 24, efe_native_layout_hash(l));
    }

    uint32_t param_cursor = params_base;
    for (i = 0; i < mod->function_count; i++) {
        const EfeNativeFnMeta *fn = &mod->functions[fn_order[i]];
        uint32_t fno, fnl, doff, dlen;
        uint32_t pstart = fn->param_count == 0 ? 0u : param_cursor;
        efe_native_pool_add_(&pool, fn->name, &fno, &fnl);
        efe_native_pool_add_(&pool, fn->doc, &doff, &dlen);
        for (j = 0; j < fn->param_count; j++) {
            uint32_t pno, pnl, sno = 0, snl = 0;
            efe_native_pool_add_(&pool, fn->params[j].name, &pno, &pnl);
            if (fn->params[j].ty_tag == EFE_NATIVE_TYPE_STRUCT) efe_native_pool_add_(&pool, fn->params[j].struct_name, &sno, &snl);
            efe_native_put_u32_le_(out + param_cursor + 0, pno);
            efe_native_put_u32_le_(out + param_cursor + 4, pnl);
            efe_native_put_u32_le_(out + param_cursor + 8, fn->params[j].ty_tag);
            efe_native_put_u32_le_(out + param_cursor + 12, sno);
            efe_native_put_u32_le_(out + param_cursor + 16, snl);
            efe_native_put_u32_le_(out + param_cursor + 20, 0u);
            param_cursor += EFE_NATIVE_PARAM_ENTRY_SIZE;
        }
        uint32_t rstart = fn->result_count == 0 ? 0u : param_cursor;
        for (j = 0; j < fn->result_count; j++) {
            uint32_t rno, rnl;
            efe_native_pool_add_(&pool, fn->results[j].name, &rno, &rnl);
            efe_native_put_u32_le_(out + param_cursor + 0, rno);
            efe_native_put_u32_le_(out + param_cursor + 4, rnl);
            efe_native_put_u32_le_(out + param_cursor + 8, fn->results[j].ty_tag);
            efe_native_put_u32_le_(out + param_cursor + 12, 0u);
            efe_native_put_u32_le_(out + param_cursor + 16, 0u);
            efe_native_put_u32_le_(out + param_cursor + 20, 0u);
            param_cursor += EFE_NATIVE_PARAM_ENTRY_SIZE;
        }
        uint32_t fat = functions_offset + i * EFE_NATIVE_FN_ENTRY_SIZE;
        efe_native_put_u32_le_(out + fat + 0, fn->id);
        efe_native_put_u32_le_(out + fat + 4, fno);
        efe_native_put_u32_le_(out + fat + 8, fnl);
        efe_native_put_u32_le_(out + fat + 12, doff);
        efe_native_put_u32_le_(out + fat + 16, dlen);
        efe_native_put_u32_le_(out + fat + 20, pstart);
        efe_native_put_u32_le_(out + fat + 24, fn->param_count);
        efe_native_put_u32_le_(out + fat + 28, rstart);
        efe_native_put_u32_le_(out + fat + 32, fn->result_count);
        efe_native_put_u32_le_(out + fat + 36, fn->flags);
        efe_native_put_u64_le_(out + fat + 40, efe_native_signature_hash(fn, mod->layouts, mod->layout_count));
    }
    return pool.overflow ? EFE_NATIVE_STATUS_INTERNAL : EFE_NATIVE_STATUS_OK;
}

static bool efe_native_take_(EfeNativeReader *r, uint32_t n, const uint8_t **out) {
    if (n > r->len - r->pos) return false;
    *out = r->data + r->pos;
    r->pos += n;
    return true;
}

uint32_t efe_native_reader_init(EfeNativeReader *r, const uint8_t *data, uint32_t len, uint32_t expected_args) {
    if (r == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
    if (len > EFE_NATIVE_MAX_CALL_INPUT_BYTES || len < EFE_NATIVE_CALL_INPUT_HDR_SIZE || data == NULL) {
        return EFE_NATIVE_STATUS_BAD_INPUT;
    }
    r->data = data; r->len = len; r->pos = 0;
    const uint8_t *hdr;
    if (!efe_native_take_(r, EFE_NATIVE_CALL_INPUT_HDR_SIZE, &hdr)) return EFE_NATIVE_STATUS_BAD_INPUT;
    uint32_t count = efe_native_get_u32_le_(hdr);
    uint32_t reserved = efe_native_get_u32_le_(hdr + 4);
    if (reserved != 0u || count != expected_args) return EFE_NATIVE_STATUS_BAD_INPUT;
    r->arg_count = count;
    return EFE_NATIVE_STATUS_OK;
}

static bool efe_native_read_tag_(EfeNativeReader *r, uint32_t expected) {
    const uint8_t *t;
    return efe_native_take_(r, 1u, &t) && (uint32_t)t[0] == expected;
}

uint32_t efe_native_read_i32(EfeNativeReader *r, int32_t *out) {
    const uint8_t *b;
    if (!efe_native_read_tag_(r, EFE_NATIVE_TYPE_I32) || !efe_native_take_(r, 4u, &b)) return EFE_NATIVE_STATUS_BAD_INPUT;
    uint32_t u = efe_native_get_u32_le_(b);
    memcpy(out, &u, 4);
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_read_i64(EfeNativeReader *r, int64_t *out) {
    const uint8_t *b;
    if (!efe_native_read_tag_(r, EFE_NATIVE_TYPE_I64) || !efe_native_take_(r, 8u, &b)) return EFE_NATIVE_STATUS_BAD_INPUT;
    uint64_t u = efe_native_get_u64_le_(b);
    memcpy(out, &u, 8);
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_read_f32(EfeNativeReader *r, float *out) {
    const uint8_t *b;
    if (!efe_native_read_tag_(r, EFE_NATIVE_TYPE_F32) || !efe_native_take_(r, 4u, &b)) return EFE_NATIVE_STATUS_BAD_INPUT;
    uint32_t u = efe_native_get_u32_le_(b);
    memcpy(out, &u, 4);
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_read_f64(EfeNativeReader *r, double *out) {
    const uint8_t *b;
    if (!efe_native_read_tag_(r, EFE_NATIVE_TYPE_F64) || !efe_native_take_(r, 8u, &b)) return EFE_NATIVE_STATUS_BAD_INPUT;
    uint64_t u = efe_native_get_u64_le_(b);
    memcpy(out, &u, 8);
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_read_bool(EfeNativeReader *r, bool *out) {
    const uint8_t *b;
    if (!efe_native_read_tag_(r, EFE_NATIVE_TYPE_BOOL) || !efe_native_take_(r, 1u, &b)) return EFE_NATIVE_STATUS_BAD_INPUT;
    if (b[0] > 1u) return EFE_NATIVE_STATUS_BAD_INPUT;
    *out = b[0] != 0u;
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_read_entity(EfeNativeReader *r, EfeNativeEntity *out) {
    const uint8_t *b;
    if (!efe_native_read_tag_(r, EFE_NATIVE_TYPE_ENTITY) || !efe_native_take_(r, 8u, &b)) return EFE_NATIVE_STATUS_BAD_INPUT;
    out->bits = efe_native_get_u64_le_(b);
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_read_str(EfeNativeReader *r, const char **out_ptr, uint32_t *out_len) {
    const uint8_t *lb, *sb;
    if (!efe_native_read_tag_(r, EFE_NATIVE_TYPE_STR) || !efe_native_take_(r, 4u, &lb)) return EFE_NATIVE_STATUS_BAD_INPUT;
    uint32_t n = efe_native_get_u32_le_(lb);
    if (!efe_native_take_(r, n, &sb) || !efe_native_is_valid_utf8_(sb, n)) return EFE_NATIVE_STATUS_BAD_INPUT;
    *out_ptr = (const char *)sb;
    *out_len = n;
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_read_bytes(EfeNativeReader *r, const uint8_t **out_ptr, uint32_t *out_len) {
    const uint8_t *lb, *bb;
    if (!efe_native_read_tag_(r, EFE_NATIVE_TYPE_BYTES) || !efe_native_take_(r, 4u, &lb)) return EFE_NATIVE_STATUS_BAD_INPUT;
    uint32_t n = efe_native_get_u32_le_(lb);
    if (!efe_native_take_(r, n, &bb)) return EFE_NATIVE_STATUS_BAD_INPUT;
    *out_ptr = bb;
    *out_len = n;
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_read_struct(EfeNativeReader *r, uint64_t expected_hash, uint32_t expected_size, const uint8_t **out_ptr) {
    const uint8_t *hb, *lb, *sb;
    if (!efe_native_read_tag_(r, EFE_NATIVE_TYPE_STRUCT) || !efe_native_take_(r, 8u, &hb) || !efe_native_take_(r, 4u, &lb)) {
        return EFE_NATIVE_STATUS_BAD_INPUT;
    }
    uint64_t h = efe_native_get_u64_le_(hb);
    uint32_t n = efe_native_get_u32_le_(lb);
    if (h != expected_hash || n != expected_size || !efe_native_take_(r, n, &sb)) return EFE_NATIVE_STATUS_BAD_INPUT;
    *out_ptr = sb;
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_reader_finish(const EfeNativeReader *r) {
    return (r != NULL && r->pos == r->len) ? EFE_NATIVE_STATUS_OK : EFE_NATIVE_STATUS_BAD_INPUT;
}

static void efe_native_w_bytes_(EfeNativeWriter *w, const uint8_t *src, uint32_t n) {
    if (n > EFE_NATIVE_MAX_CALL_OUTPUT_BYTES || w->pos > EFE_NATIVE_MAX_CALL_OUTPUT_BYTES - n) {
        w->overflow = true;
        return;
    }
    if (w->data != NULL && w->pos + n <= w->capacity) {
        memcpy(w->data + w->pos, src, n);
    }
    w->pos += n;
}

static void efe_native_w_u8_(EfeNativeWriter *w, uint8_t v) { efe_native_w_bytes_(w, &v, 1u); }

static void efe_native_w_u32_(EfeNativeWriter *w, uint32_t v) {
    uint8_t b[4]; efe_native_put_u32_le_(b, v); efe_native_w_bytes_(w, b, 4u);
}

static void efe_native_w_u64_(EfeNativeWriter *w, uint64_t v) {
    uint8_t b[8]; efe_native_put_u64_le_(b, v); efe_native_w_bytes_(w, b, 8u);
}

void efe_native_writer_init(EfeNativeWriter *w, uint8_t *data, uint32_t capacity, uint32_t result_count, uint32_t writeback_count) {
    w->data = data; w->capacity = capacity; w->pos = 0; w->overflow = false;
    efe_native_w_u32_(w, result_count);
    efe_native_w_u32_(w, writeback_count);
}

void efe_native_write_i32(EfeNativeWriter *w, int32_t v) { uint32_t u; memcpy(&u, &v, 4); efe_native_w_u8_(w, EFE_NATIVE_TYPE_I32); efe_native_w_u32_(w, u); }
void efe_native_write_i64(EfeNativeWriter *w, int64_t v) { uint64_t u; memcpy(&u, &v, 8); efe_native_w_u8_(w, EFE_NATIVE_TYPE_I64); efe_native_w_u64_(w, u); }
void efe_native_write_f32(EfeNativeWriter *w, float v) { uint32_t u; memcpy(&u, &v, 4); efe_native_w_u8_(w, EFE_NATIVE_TYPE_F32); efe_native_w_u32_(w, u); }
void efe_native_write_f64(EfeNativeWriter *w, double v) { uint64_t u; memcpy(&u, &v, 8); efe_native_w_u8_(w, EFE_NATIVE_TYPE_F64); efe_native_w_u64_(w, u); }
void efe_native_write_bool(EfeNativeWriter *w, bool v) { efe_native_w_u8_(w, EFE_NATIVE_TYPE_BOOL); efe_native_w_u8_(w, v ? 1u : 0u); }
void efe_native_write_entity(EfeNativeWriter *w, EfeNativeEntity v) { efe_native_w_u8_(w, EFE_NATIVE_TYPE_ENTITY); efe_native_w_u64_(w, v.bits); }

void efe_native_writeback_bytes(EfeNativeWriter *w, uint32_t param_index, const uint8_t *ptr, uint32_t len) {
    efe_native_w_u32_(w, param_index);
    efe_native_w_u8_(w, EFE_NATIVE_TYPE_BYTES);
    efe_native_w_u32_(w, len);
    if (len > 0) efe_native_w_bytes_(w, ptr, len);
}

void efe_native_writeback_struct(EfeNativeWriter *w, uint32_t param_index, uint64_t layout_hash, const uint8_t *ptr, uint32_t size) {
    efe_native_w_u32_(w, param_index);
    efe_native_w_u8_(w, EFE_NATIVE_TYPE_STRUCT);
    efe_native_w_u64_(w, layout_hash);
    efe_native_w_u32_(w, size);
    if (size > 0) efe_native_w_bytes_(w, ptr, size);
}

uint32_t efe_native_writer_finish(const EfeNativeWriter *w, uint32_t *output_len) {
    if (output_len == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
    if (w->overflow) { *output_len = 0; return EFE_NATIVE_STATUS_OUTPUT_TOO_LARGE; }
    *output_len = w->pos;
    if (w->data == NULL || w->capacity < w->pos) return EFE_NATIVE_STATUS_BUFFER_TOO_SMALL;
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_handle_create(EfeNativeHandleTable *t, uint32_t abi_version, void *ptr, uint64_t *out_state) {
    uint32_t i;
    if (t == NULL || out_state == NULL) return EFE_NATIVE_STATUS_INVALID_ARG;
    *out_state = 0;
    if (abi_version != EFE_NATIVE_ABI_VERSION) return EFE_NATIVE_STATUS_VERSION_MISMATCH;
    for (i = 0; i < EFE_NATIVE_HANDLE_CAP; i++) {
        if (t->slots[i].state == 0u) {
            if (t->slots[i].gen == 0u) t->slots[i].gen = 1u;
            t->slots[i].state = 1u;
            t->slots[i].ptr = ptr;
            *out_state = ((uint64_t)t->slots[i].gen << 32) | (uint64_t)(i + 1u);
            return EFE_NATIVE_STATUS_OK;
        }
    }
    return EFE_NATIVE_STATUS_CREATE_FAILED;
}

uint32_t efe_native_handle_get(const EfeNativeHandleTable *t, uint64_t handle, void **out_ptr) {
    if (t == NULL || out_ptr == NULL || handle == 0u) return EFE_NATIVE_STATUS_INVALID_STATE;
    uint32_t gen = (uint32_t)(handle >> 32);
    uint32_t low = (uint32_t)(handle & 0xffffffffu);
    if (gen == 0u || low == 0u || low > EFE_NATIVE_HANDLE_CAP) return EFE_NATIVE_STATUS_INVALID_STATE;
    const EfeNativeHandleSlot *s = &t->slots[low - 1u];
    if (s->gen != gen || s->state != 1u) return EFE_NATIVE_STATUS_INVALID_STATE;
    *out_ptr = s->ptr;
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_handle_poison(EfeNativeHandleTable *t, uint64_t handle) {
    if (t == NULL || handle == 0u) return EFE_NATIVE_STATUS_INVALID_STATE;
    uint32_t gen = (uint32_t)(handle >> 32);
    uint32_t low = (uint32_t)(handle & 0xffffffffu);
    if (gen == 0u || low == 0u || low > EFE_NATIVE_HANDLE_CAP) return EFE_NATIVE_STATUS_INVALID_STATE;
    EfeNativeHandleSlot *s = &t->slots[low - 1u];
    if (s->gen != gen || s->state == 0u) return EFE_NATIVE_STATUS_INVALID_STATE;
    s->state = 2u;
    return EFE_NATIVE_STATUS_OK;
}

uint32_t efe_native_handle_destroy(EfeNativeHandleTable *t, uint64_t handle, void **out_ptr) {
    if (t == NULL || handle == 0u) return EFE_NATIVE_STATUS_INVALID_STATE;
    uint32_t gen = (uint32_t)(handle >> 32);
    uint32_t low = (uint32_t)(handle & 0xffffffffu);
    if (gen == 0u || low == 0u || low > EFE_NATIVE_HANDLE_CAP) return EFE_NATIVE_STATUS_INVALID_STATE;
    EfeNativeHandleSlot *s = &t->slots[low - 1u];
    if (s->gen != gen || s->state == 0u) return EFE_NATIVE_STATUS_INVALID_STATE;
    if (out_ptr != NULL) *out_ptr = s->ptr;
    s->ptr = NULL;
    s->state = 0u;
    s->gen = s->gen + 1u;
    if (s->gen == 0u) s->gen = 1u;
    return EFE_NATIVE_STATUS_OK;
}

#endif /* EFE_NATIVE_IMPLEMENTATION */

#ifdef __cplusplus
}
#endif

#endif /* EFE_NATIVE_H */
