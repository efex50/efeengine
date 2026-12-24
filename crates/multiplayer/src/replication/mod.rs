//! What is replicated: the registry of component codecs, network ids, the server's capture
//! and the client's mirror.

use std::any::Any;

use efe_net_protocol::{FieldKind, FieldSpec, Limits, Schema, Writer, fnv1a64};
use efeengine_core::efevm::{Prim, StructDesc};
use efeengine_core::engine::resources::Resources;

pub(crate) mod capture;
pub(crate) mod mirror;
pub(crate) mod view;

/// The network id of a replicated entity, assigned by the server and never reused. The hecs
/// entity id never goes on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetId(pub u64);

/// Marks an entity the server replicates. Entities a client receives carry it too.
#[derive(Debug, Clone, Copy, Default)]
pub struct Replicated;

/// How clients treat a replicated component.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Replicate {
    /// On the client's own avatar, the value is predicted by the simulation function and
    /// corrected by replay.
    pub predicted: bool,
    /// On other entities, the value is shown a little in the past, blended between snapshots.
    pub interpolated: bool,
    /// Corrections of the predicted value are presented as a decaying offset
    /// ([`Smoothing`](crate::Smoothing)); the simulation state itself jumps.
    pub smoothed: bool,
}

impl Replicate {
    pub const LATEST: Self = Self { predicted: false, interpolated: false, smoothed: false };
    pub const PREDICTED: Self = Self { predicted: true, ..Self::LATEST };
    pub const INTERPOLATED: Self = Self { interpolated: true, ..Self::LATEST };

    pub fn predicted(self) -> Self {
        Self { predicted: true, ..self }
    }

    pub fn interpolated(self) -> Self {
        Self { interpolated: true, ..self }
    }

    /// Predicted, with smoothed corrections.
    pub fn smoothed(self) -> Self {
        Self { predicted: true, smoothed: true, ..self }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Entry {
    /// The type registry id, stable across processes (a hash of the name).
    pub id: u32,
    pub schema: Schema,
    pub mode: Replicate,
}

type Save = Box<dyn Fn(&Resources) -> Option<Box<dyn Any + Send + Sync>> + Send + Sync>;
type Restore = Box<dyn Fn(&mut Resources, &(dyn Any + Send + Sync)) + Send + Sync>;

/// The replicated component types and predicted resources of one engine.
#[derive(Default)]
pub struct Replication {
    pub(crate) entries: Vec<Entry>,
    pub(crate) resources: Vec<(Save, Restore)>,
}

impl Replication {
    pub(crate) fn entry(&self, id: u32) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub(crate) fn add(&mut self, id: u32, desc: &StructDesc, mode: Replicate) -> Result<(), String> {
        let schema = schema_of(desc)?;
        let limits = Limits::default();
        if schema.wire_len() > limits.max_component_len {
            return Err(format!("{}: {} bytes on the wire, the limit is {}", desc.name, schema.wire_len(), limits.max_component_len));
        }
        if self.entries.len() >= limits.max_components && self.entry(id).is_none() {
            return Err(format!("more than {} replicated component types", limits.max_components));
        }
        match self.entries.iter_mut().find(|e| e.id == id) {
            Some(e) => e.mode = mode,
            None => {
                self.entries.push(Entry { id, schema, mode });
                // the same order on both sides, whatever the registration order
                self.entries.sort_by_key(|e| e.id);
            }
        }
        Ok(())
    }

    /// Both peers must agree on this to talk: names, fields and modes of every replicated type.
    pub fn schema_hash(&self) -> u64 {
        let mut w = Writer::new();
        for e in &self.entries {
            w.u32(e.id);
            w.bool(e.mode.predicted);
            e.schema.describe(&mut w);
        }
        fnv1a64(&w.buf)
    }
}

/// The wire schema of a registered type, from the registry's field descriptions.
fn schema_of(desc: &StructDesc) -> Result<Schema, String> {
    let fields = desc
        .fields
        .iter()
        .map(|f| {
            let kind = match f.ty {
                Prim::U8 => FieldKind::U8,
                Prim::I8 => FieldKind::I8,
                Prim::U16 => FieldKind::U16,
                Prim::I16 => FieldKind::I16,
                Prim::U32 => FieldKind::U32,
                Prim::I32 => FieldKind::I32,
                Prim::U64 => FieldKind::U64,
                Prim::I64 => FieldKind::I64,
                Prim::F32 => FieldKind::F32,
                Prim::F64 => FieldKind::F64,
                Prim::Bool => FieldKind::Bool,
                Prim::Entity => FieldKind::Entity,
            };
            FieldSpec { name: f.name.clone(), kind, count: f.count, offset: f.offset }
        })
        .collect();
    Schema::new(desc.name.clone(), desc.size as usize, fields).map_err(|e| format!("{}: {e}", desc.name))
}
