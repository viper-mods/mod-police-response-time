# Changelog

## v0.1.1
- Fixed police dispatch holds being completely bypassed by vanilla GTA VI `1.0.2.1` (v0.1.0's `g_LawFlags` bits 5 & 6 only gated Fire & Ambulance incidents, never police `CDispatchService`s, and the 250 ms polling loop raced synchronous `Incident_TriggerDispatch`).
- Added 4 verified, cross-DLL-chained (`detour_or_chain`) RAGE9 native dispatch hooks (`CWantedIncident::CanSpawnNow`, `CDispatchService::SpawnNewResourcesForIncident`, `DT8_SpawnCruiserForExistingOrder`, and `Incident_TriggerDispatch`) with zero-race `Armed -> Holding -> Open` gating across all 11 police dispatch services while leaving Fire and Ambulance untouched.
- Fixed multi-region incident lookup across all 3 `CWantedComp` regional slots (not just slot 0) and added native `IsLawEnforcementPed` detection for nearby patrol officers.
- Added concise hook-status and hold/release diagnostics to the mod log and in-game `Live Status` row, plus clean hook restoration on `on_unload`.

## v0.1.0
- Initial release: per-crime-category police dispatch response times for Petty Crime, Common Stores, Jewelry Stores / Pawn Shops, Grand Theft Auto, Gang Spots, and Higher-End Heists.
- Real GTA VI dispatch gate control and immediate incident dispatch triggers (supports Instant 0s, custom delays up to 600s, and Vanilla passthrough).
- Built-in Realistic, Slow, Fast, Instant, and Vanilla presets, automatic escalation tightening, optional nearby-officer early dispatch, custom interior tagging, live countdown HUD, in-game menu, and VIper Launcher settings UI.
