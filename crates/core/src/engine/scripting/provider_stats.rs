//! Host-only opt-in provider diagnostics.

use std::time::Duration;

use efeengine_platform::time::Instant;
use efevm::{HostOk, Trap};

use super::{ModuleId, NativeBackend, NativeMode, NativeSelectionReason, ScriptHost, Scripting};

/// One loaded module's provider diagnostics. A missing native backend means ordinary EFVM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderDiagnostics {
    /// Providing module.
    pub module: ModuleId,
    /// Display name of the module.
    pub name: String,
    /// Approved execution mode.
    pub mode: NativeMode,
    /// Backend chosen for a native package.
    pub backend: Option<NativeBackend>,
    /// Reason for the chosen native backend.
    pub reason: Option<NativeSelectionReason>,
    /// All measured attempts.
    pub calls: u64,
    /// Calls that failed.
    pub refused_calls: u64,
    /// Input bytes in successful calls.
    pub bytes_in: u64,
    /// Output bytes in successful calls.
    pub bytes_out: u64,
    /// Wall time of measured attempts.
    pub total_time: Duration,
    /// Longest measured attempt.
    pub max_call_time: Duration,
    /// Safe error category. Free-form messages can contain private data.
    pub last_error: Option<&'static str>,
    /// Whether the provider is currently callable.
    pub available: bool,
}

#[derive(Default)]
pub(super) struct CallStats {
    calls: u64,
    refused: u64,
    input: u64,
    output: u64,
    total: Duration,
    longest: Duration,
    last_error: Option<&'static str>,
}

pub(super) fn start(host: &ScriptHost, id: ModuleId) -> Option<Instant> {
    host.slot_checked(id).ok()?.provider_measurement.as_ref().map(|_| Instant::now())
}

pub(super) fn finish(host: &mut ScriptHost, id: ModuleId, start: Instant, result: &Result<HostOk, Trap>, bytes: (u64, u64)) {
    let elapsed = start.elapsed();
    let Some(stats) = host.slot_mut(id).and_then(|slot| slot.provider_measurement.as_mut()) else { return };
    stats.calls = stats.calls.saturating_add(1);
    stats.total = stats.total.saturating_add(elapsed);
    stats.longest = stats.longest.max(elapsed);
    match result {
        Ok(_) => {
            stats.input = stats.input.saturating_add(bytes.0);
            stats.output = stats.output.saturating_add(bytes.1);
        }
        Err(error) => {
            stats.refused = stats.refused.saturating_add(1);
            stats.last_error = Some(match error {
                Trap::Host(_) => "Provider call refused or failed",
                _ => "Provider call trapped",
            });
        }
    }
}

impl Scripting {
    /// Enables or disables measurements. Turning them off clears the collected samples.
    pub fn set_provider_stats_enabled(&mut self, enabled: bool) {
        if self.measure_providers == enabled {
            return;
        }
        self.measure_providers = enabled;
        for slot in &mut self.modules {
            slot.provider_measurement = enabled.then(CallStats::default);
        }
    }

    /// Returns provider rows in module id order. Disabled measurements have zero counters.
    pub fn provider_stats(&self) -> Vec<ProviderDiagnostics> {
        self.modules
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                if !slot.loaded || (slot.provides.is_empty() && slot.native_selection.is_none()) {
                    return None;
                }
                let selection = slot.native_selection.as_ref();
                let backend = selection.map(|s| s.backend);
                let mode = slot.package.as_ref().and_then(|pkg| pkg.approved_consent.as_ref()).map_or_else(
                    || if backend == Some(NativeBackend::InProcess) { NativeMode::InProcess } else { NativeMode::Off },
                    |approval| approval.native_mode,
                );
                let empty = CallStats::default();
                let stats = slot.provider_measurement.as_ref().unwrap_or(&empty);
                Some(ProviderDiagnostics {
                    module: ModuleId(index as u32),
                    name: super::consent_request::consent_plain_text(&slot.name),
                    mode,
                    backend,
                    reason: selection.map(|s| s.reason),
                    calls: stats.calls,
                    refused_calls: stats.refused,
                    bytes_in: stats.input,
                    bytes_out: stats.output,
                    total_time: stats.total,
                    max_call_time: stats.longest,
                    last_error: stats.last_error,
                    available: match backend {
                        Some(NativeBackend::UnavailableStub) => false,
                        Some(NativeBackend::InProcess) => slot.external.as_ref().is_some_and(|ext| ext.provider.is_some()),
                        Some(NativeBackend::EfvmFallback) | None => true,
                    },
                })
            })
            .collect()
    }
}
