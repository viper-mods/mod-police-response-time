# Changelog

## v0.1.4
- Stable release of v0.1.4-beta.1 (tester-confirmed: wanted stars and police investigations stay intact alongside Open Carry / Police Response Time). No code changes from v0.1.4-beta.1.

## v0.1.4-beta.1
- **Fixed: wanted stars, search area, and active `CWantedIncident` investigations being wiped during the dispatch countdown (reported by Sean Diaz Tech).**
  - Stopped calling `me.set_wanted_level(0)` (`WANTED_SET_LEVEL(ped, 0, 1, 1, 1)`) while holding dispatch — that call destroyed all 3 `CWantedIncident` investigation slots, wiped the minimap search area and stars right after dispatch, broke wanted-level restoration whenever another mod (such as Open Carry) had set `ignored_by_police`, and risked triggering wanted-clear side effects on active robbery loot.
  - Wanted stars, search area, and the live `CWantedIncident` now stay 100% intact during the countdown while our 4 RAGE9 dispatch hooks block new police spawns and distant ambient patrols (`25 m–250 m`) have their pursuit tasks gently cleared every 500 ms so they don't rush the player early.
  - When the countdown expires (or an officer enters within `25 m`), `ignored_by_police` is unconditionally cleared to `false` before opening the native dispatch gates and triggering immediate dispatch on the live `CWantedIncident`.

## v0.1.3
- Fixed the dispatch countdown not keeping time (reported by **Eygon** and **Cricket**). Each new
  number on the countdown HUD queued behind the one still on screen, which stayed up for 2 s, so the
  countdown on screen ran at about half speed and police arrived while it still showed time left.
  Each number now replaces the previous one, so the HUD counts down one second per second.
- The countdown now runs on game time (the game's own timer) instead of real time, so it pauses
  while the game is paused and ends when the countdown shows 0, however irregularly the mod's
  updates come in.

## v0.1.2
- Fixed police still arriving long before the countdown ended (reported by **Eygon**). The dispatch
  hooks only stop new units from spawning; police already in the world (patrol cars, foot cops,
  units left from an earlier chase) respond to the wanted level itself and drove straight to the
  player during the countdown, and the first one within 25 m ended the hold early ("Officer on
  scene"). While the countdown runs the mod now holds the wanted level back: it makes the police
  ignore new crimes and clears the stars (which ends the police's tasks on the player), then puts
  the level back when the countdown ends, an officer is on scene, or the mod is turned off or
  unloaded. Dying during the countdown drops the held level.

## v0.1.1
- Fixed police dispatch holds being completely bypassed by vanilla GTA VI `1.0.2.1` (v0.1.0's `g_LawFlags` bits 5 & 6 only gated Fire & Ambulance incidents, never police `CDispatchService`s, and the 250 ms polling loop raced synchronous `Incident_TriggerDispatch`).
- Added 4 verified, cross-DLL-chained (`detour_or_chain`) RAGE9 native dispatch hooks (`CWantedIncident::CanSpawnNow`, `CDispatchService::SpawnNewResourcesForIncident`, `DT8_SpawnCruiserForExistingOrder`, and `Incident_TriggerDispatch`) with zero-race `Armed -> Holding -> Open` gating across all 11 police dispatch services while leaving Fire and Ambulance untouched.
- Fixed multi-region incident lookup across all 3 `CWantedComp` regional slots (not just slot 0) and added native `IsLawEnforcementPed` detection for nearby patrol officers.
- Added concise hook-status and hold/release diagnostics to the mod log and in-game `Live Status` row, plus clean hook restoration on `on_unload`.

## v0.1.0
- Initial release: per-crime-category police dispatch response times for Petty Crime, Common Stores, Jewelry Stores / Pawn Shops, Grand Theft Auto, Gang Spots, and Higher-End Heists.
- Real GTA VI dispatch gate control and immediate incident dispatch triggers (supports Instant 0s, custom delays up to 600s, and Vanilla passthrough).
- Built-in Realistic, Slow, Fast, Instant, and Vanilla presets, automatic escalation tightening, optional nearby-officer early dispatch, custom interior tagging, live countdown HUD, in-game menu, and VIper Launcher settings UI.
