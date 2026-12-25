//! Module-level shared codegen state (type table, imports, string pool, REPL context).

use super::*;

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
}
