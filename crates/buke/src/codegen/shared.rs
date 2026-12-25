//! Module-level shared codegen state (type table, imports, string pool, REPL context).

use super::*;
use crate::metadata::{LayoutId, SymbolId, ValueLayout};

// =========================================================================================
// Module level shared state
// =========================================================================================

/// Deduplicated, append-only function types.
#[derive(Clone, Debug, Default)]
pub(crate) struct TypeTable {
    pub types: Vec<FuncType>,
    ids: HashMap<FuncType, u32>,
}

impl TypeTable {
    pub fn add(&mut self, t: FuncType) -> u32 {
        if let Some(&i) = self.ids.get(&t) {
            return i;
        }
        let i = crate::num::u32_of(self.types.len());
        self.ids.insert(t.clone(), i);
        self.types.push(t);
        i
    }

    /// `(i64 x n) -> (i64)`: the type of every Buke function.
    pub fn uniform(&mut self, n: usize) -> u32 {
        self.add(FuncType::new(vec![ValType::I64; n], [ValType::I64]))
    }
}

/// Every import candidate in canonical order (the `buke.*` functions, then the API index
/// functions sorted by namespace and name) and which ones are used.
#[derive(Clone, Debug)]
pub(crate) struct ImportSet {
    pub entries: Vec<(String, String, FuncType)>,
    buke: HashMap<&'static str, u32>,
    api: HashMap<(String, String), u32>,
    used: BTreeSet<u32>,
    fixed: bool,
}

impl ImportSet {
    /// `fixed`: every candidate is imported (REPL); otherwise only the used ones (file).
    pub fn new(api: &ApiIndex, fixed: bool) -> ImportSet {
        let mut entries = Vec::new();
        let mut buke = HashMap::new();
        for d in abi::HOST_FUNCS {
            buke.insert(d.name, crate::num::u32_of(entries.len()));
            entries.push(("buke".to_string(), d.name.to_string(), FuncType::new(d.params.iter().copied(), d.results.iter().copied())));
        }
        let mut fns: Vec<&HostFn> = api.functions.iter().filter(|f| f.namespace != "buke").collect();
        fns.sort_by(|a, b| (&a.namespace, &a.name).cmp(&(&b.namespace, &b.name)));
        let mut map = HashMap::new();
        for f in fns {
            if map.contains_key(&(f.namespace.clone(), f.name.clone())) {
                continue;
            }
            map.insert((f.namespace.clone(), f.name.clone()), crate::num::u32_of(entries.len()));
            entries.push((f.namespace.clone(), f.name.clone(), f.func_type()));
        }
        ImportSet { entries, buke, api: map, used: BTreeSet::new(), fixed }
    }

    pub fn buke_key(&mut self, name: &str, span: Span) -> CResult<u32> {
        match self.buke.get(name) {
            Some(&k) => {
                self.used.insert(k);
                Ok(k)
            }
            None => internal(span, format!("unknown host function buke.{name}")),
        }
    }

    pub fn api_key(&mut self, ns: &str, name: &str, span: Span) -> CResult<u32> {
        match self.api.get(&(ns.to_string(), name.to_string())) {
            Some(&k) => {
                self.used.insert(k);
                Ok(k)
            }
            None => err(span, format!("unknown engine function `{ns}.{name}`")),
        }
    }

    /// `(keys in final import order)`; the final index of key `k` is its position.
    pub fn order(&self) -> Vec<u32> {
        if self.fixed { (0..crate::num::u32_of(self.entries.len())).collect() } else { self.used.iter().copied().collect() }
    }
}

/// String literal storage of a file module.
#[derive(Clone, Debug, Default)]
pub(crate) struct StrPool {
    pub bytes: Vec<u8>,
    map: HashMap<String, (u64, u32)>,
}

impl StrPool {
    /// Address and byte length of `s` in the data segment.
    pub fn intern(&mut self, s: &str) -> (u64, u32) {
        if let Some(&e) = self.map.get(s) {
            return e;
        }
        let e = (DATA_BASE.saturating_add(crate::num::u64_of(self.bytes.len())), crate::num::u32_of(s.len()));
        self.bytes.extend_from_slice(s.as_bytes());
        self.map.insert(s.to_string(), e);
        e
    }
}

/// REPL specific compile context.
pub(crate) struct ReplCx<'a> {
    pub host: &'a mut dyn ReplHost,
    /// Handle of the session dict.
    pub session: u64,
    /// Handles interned by `host.intern_str` during this compile.
    pub interned: HashMap<String, u64>,
    /// Table index of the first function of this input.
    pub table_base: u32,
    /// Default values of the session functions of earlier inputs, by name.
    pub defaults: &'a HashMap<String, Vec<Option<ConstValue>>>,
}

pub(crate) struct Shared<'a> {
    pub api: &'a ApiIndex,
    pub imports: ImportSet,
    pub types: TypeTable,
    pub pool: StrPool,
    pub repl: Option<ReplCx<'a>>,
    pub file_id: u32,
    /// Section 14 of the module: the events used so far (id = index; append-only).
    pub events: Vec<EventRef>,
    /// Struct names of the module's own events without payload.
    pub unit_events: BTreeSet<String>,
    /// Interned symbol names for `buke.get_attr` / `buke.with_attr` (append-only).
    pub symbols: Vec<String>,
    symbol_ids: HashMap<String, SymbolId>,
    /// Interned value layouts for `buke.value_box` / `buke.value_unpack` (append-only).
    pub layouts: Vec<ValueLayout>,
    layout_ids: HashMap<String, LayoutId>,
}

impl<'a> Shared<'a> {
    /// Creates module-level shared state with empty symbol and layout tables.
    pub fn new(
        api: &'a ApiIndex,
        imports: ImportSet,
        repl: Option<ReplCx<'a>>,
        file_id: u32,
        events: Vec<EventRef>,
        unit_events: BTreeSet<String>,
    ) -> Shared<'a> {
        Shared {
            api,
            imports,
            types: TypeTable::default(),
            pool: StrPool::default(),
            repl,
            file_id,
            events,
            unit_events,
            symbols: Vec::new(),
            symbol_ids: HashMap::new(),
            layouts: Vec::new(),
            layout_ids: HashMap::new(),
        }
    }

    /// Seeds append-only symbol and value-layout tables from an existing module or REPL session.
    pub fn with_meta(mut self, symbols: Vec<String>, layouts: Vec<ValueLayout>) -> Self {
        for (i, s) in symbols.iter().enumerate() {
            self.symbol_ids.insert(s.clone(), SymbolId(crate::num::u32_of(i)));
        }
        for (i, l) in layouts.iter().enumerate() {
            self.layout_ids.insert(l.name.clone(), LayoutId(crate::num::u32_of(i)));
        }
        self.symbols = symbols;
        self.layouts = layouts;
        self
    }

    /// Replaces the type table (used by the append-only REPL session).
    pub fn with_types(mut self, types: TypeTable) -> Self {
        self.types = types;
        self
    }

    /// Interns a field/attribute symbol deterministically (append-only).
    pub fn intern_symbol(&mut self, name: &str) -> SymbolId {
        if let Some(&id) = self.symbol_ids.get(name) {
            return id;
        }
        let id = SymbolId(crate::num::u32_of(self.symbols.len()));
        self.symbol_ids.insert(name.to_string(), id);
        self.symbols.push(name.to_string());
        id
    }

    /// Ensures synthetic `Vec2`, `Vec3` and `Vec4` layouts exist so `buke.get_attr` can box vector
    /// fields of structs. Emitted only once any value layout is needed.
    fn ensure_vec_layouts(&mut self) {
        for v in ValueLayout::synthetic_vecs() {
            if !self.layout_ids.contains_key(&v.name) {
                let id = LayoutId(crate::num::u32_of(self.layouts.len()));
                self.layout_ids.insert(v.name.clone(), id);
                self.layouts.push(v);
            }
        }
    }

    /// Interns the validated [`ValueLayout`] for `name` (synthetic vector or API struct).
    /// Rejects layouts exceeding `abi::MAX_VALUE_LANES` before expansion.
    pub fn intern_layout(&mut self, name: &str, span: Span) -> CResult<LayoutId> {
        self.ensure_vec_layouts();
        if let Some(&id) = self.layout_ids.get(name) {
            return Ok(id);
        }
        let layout = match structs::value_layout_of(self.api, name) {
            Ok(Some(l)) => l,
            Ok(None) => return err(span, format!("unknown struct `{name}`")),
            Err(m) => return err(span, m),
        };
        let id = LayoutId(crate::num::u32_of(self.layouts.len()));
        self.layout_ids.insert(layout.name.clone(), id);
        self.layouts.push(layout);
        Ok(id)
    }
}
