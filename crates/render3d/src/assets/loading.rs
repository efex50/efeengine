//! Requests between `request_glb` and their published revision: queued, reading the stream,
//! decoding (on a worker, or here in steps). Removing a handle drops its request; a job already
//! on a worker is only marked, and keeps its slot until it ends, so that requesting and removing
//! cannot pile up jobs. Nothing here waits.

use std::fmt;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use efeengine_core::prelude::global_info;
use efeengine_platform::fs::{AssetStore, ByteStream, Key};
use efeengine_platform::time::Instant;
use efeengine_platform::{ErrorKind, Request, thread};

use super::{Assets3D, import_error};
use crate::contract::{AssetError, ImportError, ImportErrorKind, ImportLimits, ImportedModel, Location};
use crate::import::{ImportJob, import_glb};

/// Per update and stream.
const READ_BYTES: usize = 4 << 20;
const READ_CHUNKS: u32 = 256;
/// Time for decoding on the calling thread per update; one step runs however long it takes.
const DECODE_BUDGET: Duration = Duration::from_millis(2);

type Outcome = Result<ImportedModel, ImportError>;

enum Stage {
    /// Waiting for one of the `concurrent_imports` slots; nothing is open yet.
    Queued(Arc<dyn AssetStore>),
    Reading(Box<dyn ByteStream>, Vec<u8>),
    Read(Vec<u8>),
    Worker(Request<Outcome>),
    Here(Box<ImportJob<Vec<u8>>>),
}

pub(super) struct Pending {
    /// `None`: cancelled, the worker job's result is to be thrown away.
    id: Option<u32>,
    key: Key,
    limits: ImportLimits,
    /// `None` only while being moved on.
    stage: Option<Stage>,
}

impl Pending {
    pub(super) fn new(id: u32, store: Arc<dyn AssetStore>, key: Key, limits: ImportLimits) -> Self {
        Self { id: Some(id), key, limits, stage: Some(Stage::Queued(store)) }
    }

    fn storage_error(&self, error: &efeengine_platform::Error) -> AssetError {
        AssetError::Storage { key: self.key.as_str().to_owned(), message: error.to_string() }
    }

    /// Move on as far as one update may. `Some` ends the request.
    fn advance(&mut self, workers: bool, decode_here: &mut bool) -> Option<Result<ImportedModel, AssetError>> {
        let outcome = match self.stage.take()? {
            Stage::Queued(store) => match store.stream(&self.key) {
                Ok(stream) => {
                    self.stage = Some(Stage::Reading(stream, Vec::new()));
                    return self.advance(workers, decode_here);
                }
                Err(e) => return Some(Err(self.storage_error(&e))),
            },
            Stage::Reading(mut stream, mut bytes) => {
                let mut read = 0;
                for _ in 0..READ_CHUNKS {
                    match stream.try_next() {
                        Ok(Some(chunk)) => {
                            let total = bytes.len().saturating_add(chunk.len());
                            if total > self.limits.glb_bytes {
                                stream.cancel();
                                let kind =
                                    ImportErrorKind::Limit { what: "GLB bytes", value: total as u64, limit: self.limits.glb_bytes as u64 };
                                return Some(Err(import_error(Some(&self.key), ImportError::new(Location::File, kind))));
                            }
                            if bytes.try_reserve(chunk.len()).is_err() {
                                stream.cancel();
                                let error = ImportError::new(Location::File, ImportErrorKind::OutOfMemory);
                                return Some(Err(import_error(Some(&self.key), error)));
                            }
                            bytes.extend_from_slice(&chunk);
                            read += chunk.len();
                            if read >= READ_BYTES {
                                break;
                            }
                        }
                        Ok(None) => {
                            self.stage = Some(Stage::Read(bytes));
                            // decoding starts next update: this one has done its reading
                            return None;
                        }
                        Err(e) if e.kind == ErrorKind::WouldBlock => break,
                        Err(e) => return Some(Err(self.storage_error(&e))),
                    }
                }
                self.stage = Some(Stage::Reading(stream, bytes));
                return None;
            }
            Stage::Read(bytes) => {
                let size = bytes.len();
                let stage = start(bytes, self.limits, workers);
                let how = if matches!(stage, Stage::Worker(_)) { "on a worker" } else { "in steps on the frame's thread" };
                global_info(&format!("3D: decoding {} ({size} bytes) {how}", self.key.as_str()));
                self.stage = Some(stage);
                return match self.stage {
                    Some(Stage::Here(_)) => self.advance(workers, decode_here),
                    _ => None,
                };
            }
            Stage::Worker(mut request) => match request.try_take() {
                None => {
                    self.stage = Some(Stage::Worker(request));
                    return None;
                }
                Some(Ok(outcome)) => outcome,
                // the job panicked or the pool went away
                Some(Err(e)) => return Some(Err(self.storage_error(&e))),
            },
            Stage::Here(mut job) => {
                // one import at a time uses this thread
                if !std::mem::take(decode_here) {
                    self.stage = Some(Stage::Here(job));
                    return None;
                }
                let started = Instant::now();
                loop {
                    match job.step() {
                        Ok(None) if started.elapsed() < DECODE_BUDGET => {}
                        Ok(None) => {
                            self.stage = Some(Stage::Here(job));
                            return None;
                        }
                        Ok(Some(model)) => break Ok(model),
                        Err(e) => break Err(e),
                    }
                }
            }
        };
        Some(outcome.map_err(|e| import_error(Some(&self.key), e)))
    }
}

fn start(bytes: Vec<u8>, limits: ImportLimits, workers: bool) -> Stage {
    if workers && thread::can_spawn() {
        let shared = Arc::new(bytes);
        let job = shared.clone();
        // fails, without running the job, when the browser has no pool yet
        match thread::spawn(move || import_glb(&job, &limits)) {
            Ok(request) => return Stage::Worker(request),
            Err(_) => return Stage::Here(Box::new(ImportJob::new(Arc::unwrap_or_clone(shared), limits))),
        }
    }
    Stage::Here(Box::new(ImportJob::new(bytes, limits)))
}

impl fmt::Debug for Pending {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let stage = match self.stage {
            Some(Stage::Queued(_)) => "queued",
            Some(Stage::Reading(..)) => "reading",
            Some(Stage::Read(_)) => "read",
            Some(Stage::Worker(_)) => "decoding on a worker",
            Some(Stage::Here(_)) => "decoding",
            None => "moving",
        };
        write!(f, "{:?} {}: {stage}", self.id, self.key.as_str())
    }
}

impl Assets3D {
    pub(super) fn pending_mut(&mut self) -> &mut Vec<Pending> {
        self.pending.get_mut().unwrap_or_else(PoisonError::into_inner)
    }

    /// Requests not finished yet, cancelled worker jobs that still run included.
    pub fn pending_requests(&mut self) -> usize {
        self.pending_mut().len()
    }

    pub(super) fn cancel(&mut self, id: u32) {
        self.pending_mut().retain_mut(|p| {
            if p.id != Some(id) {
                return true;
            }
            p.id = None;
            if let Some(Stage::Reading(stream, _)) = &mut p.stage {
                stream.cancel();
            }
            matches!(p.stage, Some(Stage::Worker(_)))
        });
    }

    /// Advance the requests by a bounded amount of work. [`loading_system`](super::loading_system)
    /// calls this once per frame.
    pub fn update(&mut self) {
        let workers = self.workers;
        // taken out so that results can be published while walking it
        let mut pending = std::mem::take(self.pending_mut());
        let mut active = pending.iter().filter(|p| !matches!(p.stage, Some(Stage::Queued(_)))).count();
        let mut decode_here = true;
        pending.retain_mut(|p| {
            let queued = matches!(p.stage, Some(Stage::Queued(_)));
            if queued {
                if active >= p.limits.concurrent_imports.max(1) as usize {
                    return true;
                }
                active += 1;
            }
            let Some(outcome) = p.advance(workers, &mut decode_here) else { return true };
            // frees its slot on the next update
            if let Some(id) = p.id {
                match outcome {
                    Ok(model) => {
                        if let Err(e) = self.publish(id, model) {
                            self.fail(id, e);
                        }
                    }
                    Err(e) => self.fail(id, e),
                }
            }
            false
        });
        *self.pending_mut() = pending;
    }
}
