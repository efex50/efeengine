//! Lowered signatures, root masks, metadata requirements, permissions and trap codes for `buke.*`.

use efevm::ValType;

pub(super) const A: ValType = ValType::I64;
pub(super) const I: ValType = ValType::I32;

/// Lowered signature and GC result-root mask of one `buke.*` host function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostFuncDesc {
    pub name: &'static str,
    pub params: &'static [ValType],
    pub results: &'static [ValType],
    /// Bit `j` is set when result `j` holds a boxed `Any` (a GC root right after the call).
    pub result_root_mask: u32,
}

impl HostFuncDesc {
    /// Whether result `j` holds a boxed `Any`.
    #[inline]
    pub fn result_is_any(self, j: usize) -> bool {
        u32::try_from(j).ok().and_then(|shift| 1u32.checked_shl(shift)).is_some_and(|bit| (self.result_root_mask & bit) != 0)
    }
}

macro_rules! define_host_funcs {
    ($($name:literal, $params:expr, $results:expr, $mask:expr;)*) => {
        /// Every `buke.*` host function with its lowered efevm signature and result-root mask.
        /// `Any`, `i64`, entities, pointers and `str` (ptr, len) lower to `I64`; `i32` and `bool` to `I32`.
        /// Append-only so earlier indices remain stable.
        pub const HOST_FUNCS: &[HostFuncDesc] = &[
            $(HostFuncDesc { name: $name, params: $params, results: $results, result_root_mask: $mask },)*
        ];

        /// Tuple signature view `(name, params, results)` generated from [`HOST_FUNCS`].
        pub const HOST_FUNC_SIGS: &[(&str, &[ValType], &[ValType])] = &[
            $(($name, $params, $results),)*
        ];
    };
}

/// Names of `buke.*` host functions that require decoded `BKRM` v2 runtime metadata.
///
/// Modules importing any function listed here without valid v2 metadata are refused before
/// installation; extend alongside [`HOST_FUNCS`].
pub const META_REQUIRED_FUNCS: &[&str] = &[
    "value_box",
    "value_unpack",
    "value_marshal",
    "get_attr",
    "with_attr",
    "new_obj",
    "get_slot",
    "set_slot",
    "set_attr",
    "is_instance",
    "is_type",
    "resolve_method",
    "bind_method",
    "closure_new",
    "resolve_call",
    "resolve_attr_call",
    "task_spawn",
];

/// Whether `buke.<name>` requires `BKRM` v2 runtime metadata (checks [`META_REQUIRED_FUNCS`]).
#[inline]
pub fn host_requires_meta(name: &str) -> bool {
    host_requires_meta_in(name, META_REQUIRED_FUNCS)
}

/// Checks whether `buke.<name>` is in `required` (used by [`host_requires_meta`] and tests with
/// synthetic entries).
#[inline]
pub fn host_requires_meta_in(name: &str, required: &[&str]) -> bool {
    required.contains(&name)
}

define_host_funcs! {
    "box_i64", &[A], &[A], 0b001;
    "unbox_i64", &[A], &[A], 0;
    "box_entity", &[A], &[A], 0b001;
    "unbox_entity", &[A], &[A], 0;
    "to_f64", &[A], &[ValType::F64], 0;
    "type_of", &[A], &[I], 0;
    "truthy", &[A], &[I], 0;
    // str: (ptr, len)
    "str_lit", &[A, A], &[A], 0b001;
    "str_concat", &[A, A], &[A], 0b001;
    "str_len", &[A], &[A], 0;
    "str_slice", &[A, A, A], &[A], 0b001;
    "str_export", &[A, A, A], &[A], 0;
    "to_str", &[A], &[A], 0b001;
    "repr", &[A], &[A], 0b001;
    "print", &[A], &[], 0;
    "eq", &[A, A], &[I], 0;
    "binop", &[I, A, A], &[I, A], 0b010;
    "unop", &[I, A], &[I, A], 0b010;
    "len", &[A], &[A], 0;
    "get_item", &[A, A], &[A], 0b001;
    "set_item", &[A, A, A], &[], 0;
    "iter_len", &[A], &[A], 0;
    "iter_at", &[A, A], &[A], 0b001;
    "list_new", &[A], &[A], 0b001;
    "list_len", &[A], &[A], 0;
    "list_get", &[A, A], &[A], 0b001;
    "list_set", &[A, A, A], &[], 0;
    "list_push", &[A, A], &[], 0;
    "list_pop", &[A], &[A], 0b001;
    "list_remove", &[A, A], &[A], 0b001;
    "dict_new", &[A], &[A], 0b001;
    "dict_len", &[A], &[A], 0;
    "dict_get", &[A, A, A], &[A], 0b001;
    "dict_set", &[A, A, A], &[], 0;
    "dict_has", &[A, A], &[I], 0;
    "dict_remove", &[A, A], &[I], 0;
    "dict_iter_at", &[A, A], &[I, A, A], 0b110;
    "gc_collect", &[], &[], 0;
    // B2 (D0): appended so the earlier indices stay put
    "trap", &[I], &[], 0;
    "int_of", &[A], &[A], 0b001;
    "float_of", &[A], &[A], 0b001;
    "list_copy", &[A], &[A], 0b001;
    "list_remove_value", &[A, A], &[], 0;
    "dict_keys", &[A], &[A], 0b001;
    // f-string formatting (appended so earlier indices stay put)
    "str_format", &[A, A], &[A], 0b001;
    // B3.1 boxed values (appended so earlier indices stay put)
    "value_box", &[I, A, I], &[A], 0b001;
    "value_unpack", &[A, I, A], &[], 0;
    "value_layout", &[A], &[I], 0;
    "value_marshal", &[A, A, A], &[I], 0;
    "get_attr", &[A, I], &[A], 0b001;
    "with_attr", &[A, I, A], &[A], 0b001;
    // B3.2/B3.3 objects, closures and dynamic calls (appended so earlier indices stay put)
    "new_obj", &[I], &[A], 0b001;
    "get_slot", &[A, I], &[A], 0b001;
    "set_slot", &[A, I, A], &[], 0;
    "set_attr", &[A, I, A], &[], 0;
    "is_instance", &[A, I], &[I], 0;
    "is_type", &[A, I, I], &[I], 0;
    "resolve_method", &[A, I], &[I], 0;
    "bind_method", &[A, I], &[A], 0b001;
    "cell_new", &[A], &[A], 0b001;
    "cell_get", &[A], &[A], 0b001;
    "cell_set", &[A, A], &[], 0;
    "closure_new", &[I, I], &[A], 0b001;
    "closure_set", &[A, I, A], &[], 0;
    "closure_get", &[A, I], &[A], 0b001;
    "resolve_call", &[A, I], &[I, A], 0b010;
    "resolve_attr_call", &[A, I, I], &[I, A], 0b010;
    // B3.4 bytes and cross-module copy ABI (appended so earlier indices stay put)
    "bytes_new", &[A], &[A], 0b001;
    "bytes_from_str", &[A], &[A], 0b001;
    "bytes_import", &[A, A], &[A], 0b001;
    "bytes_export", &[A, A, A], &[A], 0;
    "bytes_update", &[A, A, A], &[], 0;
    // B5.1 cooperative tasks (appended so earlier indices stay put)
    "task_spawn", &[A, A], &[], 0;
    "sleep", &[ValType::F64], &[], 0;
    "next_frame", &[], &[], 0;
    "perm_push", &[I], &[], 0;
    "perm_pop", &[], &[], 0;
}

/// Bitmask values for `buke.perm_push` (shared with `buke_rt::ExecPerm`).
pub const EXEC_PERM_NONE: u8 = 0;
pub const EXEC_PERM_AWAIT: u8 = 1 << 0;
pub const EXEC_PERM_SPAWN: u8 = 1 << 1;
pub const EXEC_PERM_BOTH: u8 = EXEC_PERM_AWAIT | EXEC_PERM_SPAWN;

/// `buke.trap` codes: failures of generated code that have no host function with a fitting
/// message of their own.
pub const TRAP_NOT_CALLABLE: i32 = 1;
pub const TRAP_WRONG_ARITY: i32 = 2;
pub const TRAP_STR_TOO_LONG: i32 = 3;
pub const TRAP_NOT_BOOL: i32 = 4;
pub const TRAP_UNDEFINED_NAME: i32 = 5;
/// A field of an optional struct (`world.get` result) was used while it was absent.
pub const TRAP_ABSENT_STRUCT: i32 = 6;
/// A `@provide` function returned an `int` outside the range of its declared `i32`/`u32`.
pub const TRAP_PROVIDE_RANGE: i32 = 7;
/// A field write through a dynamic temporary value required writeback.
pub const TRAP_TEMP_WRITEBACK: i32 = 8;
/// `events.send` received a dynamic value that is not a unique, scratch-fitting event payload.
pub const TRAP_NOT_EVENT: i32 = 9;
/// A bytes, struct or result buffer did not fit the 8 KiB bridge buffer (or remaining provider scratch).
pub const TRAP_BRIDGE_OVERFLOW: i32 = 10;
/// A provider returned a negative, oversized or mismatched length for a `str` or `bytes` buffer.
pub const TRAP_PROVIDE_RESULT_SIZE: i32 = 11;
/// A provider returned invalid UTF-8 bytes for a `str` result.
pub const TRAP_PROVIDE_UTF8: i32 = 12;
/// A dynamic value did not match a declared class type.
pub const TRAP_TYPE_MISMATCH: i32 = 13;
/// A standalone `main` function returned a value other than `null` or an `int` fitting signed `i32`.
pub const TRAP_MAIN_RESULT: i32 = 14;

/// The trap message of `buke.trap(code)`.
pub fn trap_message(code: i32) -> String {
    match code {
        TRAP_NOT_CALLABLE => "buke: call of a value that is not a function".into(),
        TRAP_WRONG_ARITY => "buke: wrong number of arguments in the call".into(),
        TRAP_STR_TOO_LONG => "buke: string is too long to pass to the engine (the limit is the 8 KiB bridge buffer)".into(),
        TRAP_NOT_BOOL => "buke: expected a bool".into(),
        TRAP_UNDEFINED_NAME => "buke: undefined name (not defined in this session)".into(),
        TRAP_ABSENT_STRUCT => "buke: the struct is absent (world.get found no such component; compare the result with `null` first)".into(),
        TRAP_PROVIDE_RANGE => "buke: the result of a @provide function does not fit its declared i32/u32 type".into(),
        TRAP_TEMP_WRITEBACK => "buke: cannot assign to a field of a temporary value (store it in a variable first)".into(),
        TRAP_NOT_EVENT => "buke: value is not the payload of a registered event".into(),
        TRAP_BRIDGE_OVERFLOW => "buke: value does not fit the 8 KiB bridge buffer or remaining provider scratch".into(),
        TRAP_PROVIDE_RESULT_SIZE => "buke: provider returned a negative, oversized or inconsistent str/bytes length".into(),
        TRAP_PROVIDE_UTF8 => "buke: provider returned invalid UTF-8 for a str result".into(),
        TRAP_TYPE_MISMATCH => "buke: value does not match the expected class type".into(),
        TRAP_MAIN_RESULT => "buke: main must return null or an int fitting signed i32".into(),
        other => format!("buke: trap (code {other})"),
    }
}

/// The descriptor of `buke.<name>`, if it exists.
pub fn host_desc(name: &str) -> Option<&'static HostFuncDesc> {
    HOST_FUNCS.iter().find(|d| d.name == name)
}

/// The lowered signature of `buke.<name>`, if it exists.
pub fn host_sig(name: &str) -> Option<(&'static [ValType], &'static [ValType])> {
    host_desc(name).map(|d| (d.params, d.results))
}
