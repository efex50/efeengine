//! Built-in and method call lowering.

use super::*;
use crate::abi;
use crate::ast::Arg as AstArg;
use crate::check::{Builtin, Method};

impl FnGen<'_, '_, '_, '_> {
    // ---- built-ins -----------------------------------------------------------------------------

    #[expect(clippy::indexing_slicing, reason = "the arity was checked before the arguments are indexed")]
    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    pub(super) fn gen_builtin(&mut self, e: &Expr, b: Builtin, args: &[AstArg]) -> CResult<V> {
        let ck = self.ck;
        let sp = e.span;
        let ty_of = |i: usize| ck.ty(args[i].value.id).clone();
        match b {
            Builtin::Print => {
                let mut acc: Option<u16> = None;
                if args.len() == 1 {
                    let t = ty_of(0);
                    let v = self.lower(&args[0].value)?;
                    let s = match v {
                        V::W(..) | V::M(..) | V::S(..) => self.stringify(v, &t)?,
                        V::Void | V::I(_) | V::F(_) | V::B(_) | V::A(_) => self.box_v(v, &t)?,
                    };
                    self.loc(sp);
                    self.host("print", &[HArg::R(s)])?;
                    return Ok(V::Void);
                }
                for (i, a) in args.iter().enumerate() {
                    let t = ty_of(i);
                    let v = self.lower(&a.value)?;
                    let s = self.stringify(v, &t)?;
                    acc = Some(match acc {
                        None => s,
                        Some(prev) => {
                            let sep = self.str_const(" ")?;
                            let p = self.host_any("str_concat", &[HArg::R(prev), HArg::R(sep)])?;
                            self.host_any("str_concat", &[HArg::R(p), HArg::R(s)])?
                        }
                    });
                }
                self.loc(sp);
                match acc {
                    Some(r) => {
                        self.host("print", &[HArg::R(r)])?;
                    }
                    None => return err(sp, "`print` needs at least one argument"),
                }
                Ok(V::Void)
            }
            Builtin::Repr => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                if matches!(v, V::W(..) | V::M(..) | V::S(..)) {
                    return Ok(V::A(self.stringify(v, &t)?));
                }
                let a = self.box_v(v, &t)?;
                self.loc(sp);
                Ok(V::A(self.host_any("repr", &[HArg::R(a)])?))
            }
            Builtin::Str => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                self.loc(sp);
                Ok(V::A(self.stringify(v, &t)?))
            }
            Builtin::Bytes => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                self.loc(sp);
                match (&t, v) {
                    (Type::Int, V::I(n)) => Ok(V::A(self.host_any("bytes_new", &[HArg::R(n)])?)),
                    (Type::Str, V::A(s)) => Ok(V::A(self.host_any("bytes_from_str", &[HArg::R(s)])?)),
                    (Type::Any, V::A(a)) => {
                        let d = self.any()?;
                        self.b.const_i64(d, abi::NULL.cast_signed());
                        let m = self.mark();
                        let is_str = self.b.new_label();
                        let done = self.b.new_label();
                        let ty = self.host_raw("type_of", &[HArg::R(a)])?;
                        let ti = self.c32(abi::T_INT)?;
                        let cmp = self.bin(Op::I32Ne, ty, ti)?;
                        self.b.br_if(cmp, is_str);
                        let n = self.unbox_int(a)?;
                        let b1 = self.host_any("bytes_new", &[HArg::R(n)])?;
                        self.b.mov(d, b1);
                        self.b.jmp(done);
                        self.b.bind(is_str);
                        let b2 = self.host_any("bytes_from_str", &[HArg::R(a)])?;
                        self.b.mov(d, b2);
                        self.b.bind(done);
                        self.release(m);
                        Ok(V::A(d))
                    }
                    _ => err(sp, format!("`bytes` expects an int or str, found `{t}`")),
                }
            }
            Builtin::Int => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                self.loc(sp);
                match (&t, v) {
                    (Type::Int, v) => Ok(v),
                    (Type::Float, V::F(r)) => Ok(V::I(self.un(Op::I64TruncF64S, r)?)),
                    (Type::Bool, V::B(r)) => Ok(V::I(self.un(Op::I64ExtendI32U, r)?)),
                    (Type::Str | Type::Any, V::A(a)) => {
                        let b = self.host_any("int_of", &[HArg::R(a)])?;
                        Ok(V::I(self.unbox_int(b)?))
                    }
                    _ => err(sp, format!("`int` of a `{t}` is not supported yet in B1")),
                }
            }
            Builtin::Float => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                self.loc(sp);
                match (&t, v) {
                    (Type::Float, v) => Ok(v),
                    (Type::Int, V::I(r)) => Ok(V::F(self.un(Op::F64ConvertI64S, r)?)),
                    (Type::Bool, V::B(r)) => Ok(V::F(self.un(Op::F64ConvertI32U, r)?)),
                    (Type::Str | Type::Any, V::A(a)) => {
                        let b = self.host_any("float_of", &[HArg::R(a)])?;
                        Ok(V::F(self.unbox_float(b)?))
                    }
                    _ => err(sp, format!("`float` of a `{t}` is not supported yet in B1")),
                }
            }
            Builtin::GcCollect => {
                self.loc(sp);
                self.host("gc_collect", &[])?;
                Ok(V::Void)
            }
            Builtin::SpawnTask => self.gen_spawn_task(e, args),
            Builtin::Len => {
                let t = ty_of(0);
                let a = self.lower(&args[0].value)?.reg(sp)?;
                self.loc(sp);
                let name = match t {
                    Type::Str => "str_len",
                    Type::List(_) => "list_len",
                    Type::Dict(..) => "dict_len",
                    _ => "len",
                };
                Ok(V::I(self.host_raw(name, &[HArg::R(a)])?))
            }
            Builtin::TypeOf => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                let code = match &t {
                    Type::Null => Some(abi::T_NULL),
                    Type::Bool => Some(abi::T_BOOL),
                    Type::Int => Some(abi::T_INT),
                    Type::Float => Some(abi::T_FLOAT),
                    Type::Str => Some(abi::T_STR),
                    Type::Bytes => Some(abi::T_BYTES),
                    Type::List(_) => Some(abi::T_LIST),
                    Type::Dict(..) => Some(abi::T_DICT),
                    Type::Entity => Some(abi::T_ENTITY),
                    Type::Vec2 | Type::VecN(_) | Type::Struct(_) => Some(abi::T_VALUE),
                    Type::OptStruct(_) => {
                        let V::S(_, flag) = v else { return internal(sp, "optional struct value expected") };
                        if flag == NOFLAG {
                            return Ok(V::I(self.c64(i64::from(abi::T_VALUE))?));
                        }
                        let d = self.raw()?;
                        let m = self.mark();
                        let tv = self.c64(i64::from(abi::T_VALUE))?;
                        let tn = self.c64(i64::from(abi::T_NULL))?;
                        self.b.select(d, flag, tv, tn);
                        self.release(m);
                        return Ok(V::I(d));
                    }
                    Type::Any | Type::Void | Type::Class(_) | Type::Callable => None,
                };
                match code {
                    Some(c) => Ok(V::I(self.c64(i64::from(c))?)),
                    None => {
                        let a = v.reg(sp)?;
                        self.loc(sp);
                        let r = self.host_raw("type_of", &[HArg::R(a)])?;
                        Ok(V::I(self.un(Op::I64ExtendI32U, r)?))
                    }
                }
            }
            Builtin::Max | Builtin::Min => {
                let (t0, t1) = (ty_of(0), ty_of(1));
                let is_max = b == Builtin::Max;
                let v0 = self.lower(&args[0].value)?;
                let v1 = self.lower(&args[1].value)?;
                self.loc(sp);
                if t0 == Type::Int && t1 == Type::Int {
                    let (x, y) = (v0.reg(sp)?, v1.reg(sp)?);
                    let c = self.bin(if is_max { Op::I64GtS } else { Op::I64LtS }, x, y)?;
                    let d = self.raw()?;
                    self.b.select(d, c, x, y);
                    Ok(V::I(d))
                } else if t0.is_numeric() && t1.is_numeric() {
                    let x = self.coerce(v0, &t0, &Type::Float)?.reg(sp)?;
                    let y = self.coerce(v1, &t1, &Type::Float)?.reg(sp)?;
                    Ok(V::F(self.bin(if is_max { Op::F64Max } else { Op::F64Min }, x, y)?))
                } else {
                    let x = self.box_v(v0, &t0)?;
                    let y = self.box_v(v1, &t1)?;
                    let code = if is_max { abi::BINOP_GT } else { abi::BINOP_LT };
                    let r = self.binop_any(code, y, x)?;
                    let tr = self.c64(abi::TRUE.cast_signed())?;
                    let c = self.bin(Op::I64Eq, r, tr)?;
                    let d = self.any()?;
                    self.b.select(d, c, y, x);
                    Ok(V::A(d))
                }
            }
            Builtin::Abs => {
                let t = ty_of(0);
                let v = self.lower(&args[0].value)?;
                self.loc(sp);
                match (&t, v) {
                    (Type::Int, V::I(a)) => {
                        let d = self.raw()?;
                        let m = self.mark();
                        let pos = self.b.new_label();
                        let end = self.b.new_label();
                        let z = self.c64(0)?;
                        let neg = self.bin(Op::I64LtS, a, z)?;
                        self.b.br_ifz(neg, pos);
                        let n = self.int_neg(a)?;
                        self.b.mov(d, n);
                        self.b.jmp(end);
                        self.b.bind(pos);
                        self.b.mov(d, a);
                        self.b.bind(end);
                        self.release(m);
                        Ok(V::I(d))
                    }
                    (Type::Float, V::F(a)) => Ok(V::F(self.un(Op::F64Abs, a)?)),
                    (_, V::A(a)) => {
                        let d = self.any()?;
                        let m = self.mark();
                        let end = self.b.new_label();
                        let zero = self.boxed_const(&ConstValue::Int(0))?;
                        let lt = self.binop_any(abi::BINOP_LT, a, zero)?;
                        let tr = self.c64(abi::TRUE.cast_signed())?;
                        let c = self.bin(Op::I64Eq, lt, tr)?;
                        self.b.mov(d, a);
                        self.b.br_ifz(c, end);
                        let w = self.host("unop", &[HArg::I32(abi::UNOP_NEG), HArg::R(a)])?;
                        self.b.mov(d, w.saturating_add(1));
                        self.b.bind(end);
                        self.release(m);
                        Ok(V::A(d))
                    }
                    _ => err(sp, format!("`abs` of a `{t}` is not supported")),
                }
            }
            Builtin::Vec2 => {
                let x = self.gen_as(&args[0].value, &Type::Float)?.reg(sp)?;
                let y = self.gen_as(&args[1].value, &Type::Float)?.reg(sp)?;
                Ok(V::W(x, y))
            }
            Builtin::Vec3 | Builtin::Vec4 => {
                let n = if b == Builtin::Vec3 { 3 } else { 4 };
                let base = self.raw_n(n)?;
                for (i, a) in args.iter().enumerate().take(n) {
                    let r = self.gen_as(&a.value, &Type::Float)?.reg(sp)?;
                    self.b.mov(base.saturating_add(crate::num::u16_of(i)), r);
                }
                Ok(V::M(base, crate::num::u8_of(n)))
            }
        }
    }

    // ---- methods -----------------------------------------------------------------------------

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other methods share one rule")]
    pub(super) fn gen_method(&mut self, e: &Expr, callee: &Expr, m: Method, args: &[AstArg]) -> CResult<V> {
        let ck = self.ck;
        let sp = e.span;
        let ExprKind::Attr(obj, _) = &callee.kind else {
            return internal(sp, "method call without a receiver");
        };
        let rt = ck.ty(callee.id).clone();
        let recv = self.lower(obj)?;
        if matches!(m, Method::Vec2Length | Method::Vec2Normalized | Method::Vec2Dot) {
            let V::W(x, y) = recv else {
                return internal(sp, "a Vec2 method on a non-Vec2");
            };
            return match m {
                Method::Vec2Length => {
                    let xx = self.bin(Op::F64Mul, x, x)?;
                    let yy = self.bin(Op::F64Mul, y, y)?;
                    let s = self.bin(Op::F64Add, xx, yy)?;
                    Ok(V::F(self.un(Op::F64Sqrt, s)?))
                }
                Method::Vec2Dot => {
                    let Some(a) = args.first() else { return internal(sp, "missing method argument") };
                    let V::W(ox, oy) = self.lower(&a.value)? else {
                        return internal(sp, "Vec2.dot of a non-Vec2");
                    };
                    let xx = self.bin(Op::F64Mul, x, ox)?;
                    let yy = self.bin(Op::F64Mul, y, oy)?;
                    Ok(V::F(self.bin(Op::F64Add, xx, yy)?))
                }
                _ => {
                    // zero-safe: the zero vector stays zero (0 / 1 = 0)
                    let xx = self.bin(Op::F64Mul, x, x)?;
                    let yy = self.bin(Op::F64Mul, y, y)?;
                    let s = self.bin(Op::F64Add, xx, yy)?;
                    let len = self.un(Op::F64Sqrt, s)?;
                    let zero = self.cf64(0.0)?;
                    let pos = self.bin(Op::F64Gt, len, zero)?;
                    let one = self.cf64(1.0)?;
                    let den = self.raw()?;
                    self.b.select(den, pos, len, one);
                    let nx = self.bin(Op::F64Div, x, den)?;
                    let ny = self.bin(Op::F64Div, y, den)?;
                    Ok(V::W(nx, ny))
                }
            };
        }
        let r = recv.reg(sp)?;
        let elem = match &rt {
            Type::List(t) => (**t).clone(),
            _ => Type::Any,
        };
        let (kt, vt) = match &rt {
            Type::Dict(k, v) => ((**k).clone(), (**v).clone()),
            _ => (Type::Any, Type::Any),
        };
        let arg = |i: usize| -> CResult<&Expr> {
            match args.get(i) {
                Some(a) => Ok(&a.value),
                None => internal(sp, "missing method argument"),
            }
        };
        match m {
            Method::ListPush => {
                let v = self.gen_boxed(arg(0)?, &elem)?;
                self.loc(sp);
                self.host("list_push", &[HArg::R(r), HArg::R(v)])?;
                Ok(V::Void)
            }
            Method::ListPop => {
                let x = if args.is_empty() {
                    self.loc(sp);
                    self.host_any("list_pop", &[HArg::R(r)])?
                } else {
                    let i = self.gen_as(arg(0)?, &Type::Int)?.reg(sp)?;
                    self.loc(sp);
                    self.host_any("list_remove", &[HArg::R(r), HArg::R(i)])?
                };
                self.coerce(V::A(x), &Type::Any, &elem)
            }
            Method::ListRemove => {
                let v = self.gen_boxed(arg(0)?, &elem)?;
                self.loc(sp);
                self.host("list_remove_value", &[HArg::R(r), HArg::R(v)])?;
                Ok(V::Void)
            }
            Method::ListCopy => Ok(V::A(self.host_any("list_copy", &[HArg::R(r)])?)),
            Method::ListSort => {
                let params = [crate::check::ParamInfo { name: "key".into(), ty: Type::Any, default: Some(ConstValue::Null), span: sp }];
                let mapped = self.mapped_args(e, args, &params)?;
                let Some(&key_reg) = mapped.first() else {
                    return internal(sp, "missing mapped key argument for sort");
                };
                Ok(V::A(self.emit_list_sort(r, key_reg, sp)?))
            }
            Method::DictKeys => Ok(V::A(self.host_any("dict_keys", &[HArg::R(r)])?)),
            Method::IsEmpty => {
                let name = match &rt {
                    Type::List(_) => "list_len",
                    Type::Dict(..) => "dict_len",
                    Type::Str => "str_len",
                    _ => "len",
                };
                let n = self.host_raw(name, &[HArg::R(r)])?;
                let z = self.c64(0)?;
                Ok(V::B(self.bin(Op::I64Eq, n, z)?))
            }
            Method::ListLen => Ok(V::I(self.host_raw("list_len", &[HArg::R(r)])?)),
            Method::StrLen => Ok(V::I(self.host_raw("str_len", &[HArg::R(r)])?)),
            Method::DictLen => Ok(V::I(self.host_raw("dict_len", &[HArg::R(r)])?)),
            Method::Len => Ok(V::I(self.host_raw("len", &[HArg::R(r)])?)),
            Method::DictGet => {
                let k = self.gen_boxed(arg(0)?, &kt)?;
                let d = if args.len() > 1 { self.gen_boxed(arg(1)?, &vt)? } else { self.boxed_const(&ConstValue::Null)? };
                self.loc(sp);
                let x = self.host_any("dict_get", &[HArg::R(r), HArg::R(k), HArg::R(d)])?;
                let res = ck.ty(e.id).clone();
                self.coerce(V::A(x), &Type::Any, &res)
            }
            Method::DictHas => {
                let k = self.gen_boxed(arg(0)?, &kt)?;
                self.loc(sp);
                Ok(V::B(self.host_raw("dict_has", &[HArg::R(r), HArg::R(k)])?))
            }
            Method::DictRemove => {
                let k = self.gen_boxed(arg(0)?, &kt)?;
                self.loc(sp);
                Ok(V::B(self.host_raw("dict_remove", &[HArg::R(r), HArg::R(k)])?))
            }
            Method::Vec2Length | Method::Vec2Normalized | Method::Vec2Dot => internal(sp, "unreachable"),
        }
    }

    // ---- engine.math VM-instruction fast paths ----------------------------------------------

    /// Lowers pure `engine.math` functions that have direct `efevm` instructions, avoiding host
    /// calls while preserving exact `f32` semantics and NaN/reversed-bounds behavior.
    pub(super) fn try_gen_engine_math(&mut self, e: &Expr, ns: &str, name: &str, args: &[AstArg]) -> Option<CResult<V>> {
        if ns != "engine.math" {
            return None;
        }
        let f = self.sh.api.function(ns, name)?;
        if !matches!(f.results.as_slice(), [r] if r.ty == efevm::ApiType::F32)
            || f.params.iter().any(|p| p.ty != efevm::ApiType::F32)
            || f.params.len() != args.len()
        {
            return None;
        }
        match (name, args.len()) {
            ("pi" | "tau", 0)
            | ("sqrt" | "abs" | "floor" | "ceil" | "trunc" | "fract" | "sign", 1)
            | ("min" | "max", 2)
            | ("clamp" | "lerp", 3) => {}
            _ => return None,
        }
        Some(self.gen_engine_math_inline(e.span, name, args))
    }

    fn demote_const_f32(&mut self, v: f32) -> CResult<u16> {
        let f = self.cf64(f64::from(v))?;
        self.un(Op::F32DemoteF64, f)
    }

    #[expect(clippy::indexing_slicing, reason = "arity was verified in try_gen_engine_math")]
    fn gen_engine_math_inline(&mut self, sp: Span, name: &str, args: &[AstArg]) -> CResult<V> {
        if matches!(name, "pi" | "tau") {
            let v = if name == "pi" { std::f32::consts::PI } else { std::f32::consts::TAU };
            return Ok(V::F(self.cf64(f64::from(v))?));
        }
        let d = self.raw()?;
        let m = self.mark();
        let mut xs = Vec::with_capacity(args.len());
        for a in args {
            let r = self.gen_as(&a.value, &Type::Float)?.reg(sp)?;
            xs.push(self.un(Op::F32DemoteF64, r)?);
        }
        self.loc(sp);
        let out = match name {
            "sqrt" => self.un(Op::F32Sqrt, xs[0])?,
            "abs" => self.un(Op::F32Abs, xs[0])?,
            "floor" => self.un(Op::F32Floor, xs[0])?,
            "ceil" => self.un(Op::F32Ceil, xs[0])?,
            "trunc" => self.un(Op::F32Trunc, xs[0])?,
            "fract" => {
                let t = self.un(Op::F32Trunc, xs[0])?;
                self.bin(Op::F32Sub, xs[0], t)?
            }
            "sign" => {
                let nan_v = self.demote_const_f32(f32::NAN)?;
                let zero = self.demote_const_f32(0.0)?;
                let one = self.demote_const_f32(1.0)?;
                let neg_one = self.demote_const_f32(-1.0)?;
                let is_nan = self.bin(Op::F32Ne, xs[0], xs[0])?;
                let pos = self.bin(Op::F32Gt, xs[0], zero)?;
                let neg = self.bin(Op::F32Lt, xs[0], zero)?;
                let s1 = self.raw()?;
                self.b.select(s1, is_nan, nan_v, zero);
                let s2 = self.raw()?;
                self.b.select(s2, neg, neg_one, s1);
                let s3 = self.raw()?;
                self.b.select(s3, pos, one, s2);
                s3
            }
            "min" => self.bin(Op::F32Min, xs[0], xs[1])?,
            "max" => self.bin(Op::F32Max, xs[0], xs[1])?,
            "clamp" => {
                let (x, lo, hi) = (xs[0], xs[1], xs[2]);
                // Returns `x` when `lo > hi` or either bound is NaN; `NaN` when `x` is NaN.
                let ok = self.bin(Op::F32Le, lo, hi)?;
                let t1 = self.bin(Op::F32Max, x, lo)?;
                let t2 = self.bin(Op::F32Min, t1, hi)?;
                let r = self.raw()?;
                self.b.select(r, ok, t2, x);
                r
            }
            "lerp" => {
                let (a, b, t) = (xs[0], xs[1], xs[2]);
                let diff = self.bin(Op::F32Sub, b, a)?;
                let scaled = self.bin(Op::F32Mul, diff, t)?;
                self.bin(Op::F32Add, a, scaled)?
            }
            _ => return internal(sp, "unexpected inline engine.math function"),
        };
        self.b.op2(Op::F64PromoteF32, d, out);
        self.release(m);
        Ok(V::F(d))
    }
}
