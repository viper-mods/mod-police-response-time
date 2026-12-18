//! Police Response Time (`viper_police_response.dll`)
//!
//! Customize GTA VI police dispatch response times independently for 6 crime categories:
//! Petty Crime, Common Stores, Jewelry Stores / Pawn Shops, Grand Theft Auto, Gang Spots,
//! and Higher-End Heists.
//!
//! Drives GTA VI's real RAGE9 police dispatch pipeline via 4 verified native hooks
//! (`CWantedIncident::CanSpawnNow`, `CDispatchService::SpawnNewResourcesForIncident`,
//! `DT8_SpawnCruiserForExistingOrder`, and `Incident_TriggerDispatch`), never blocking Fire or
//! Ambulance dispatch.
//!
//! The hooks only stop *new* units from spawning. Police already in the world (patrol cars, foot
//! cops, units left over from an earlier chase) respond to the wanted level directly and drove
//! straight to the player during the countdown (measured headless: 204 m -> 24 m in 40 s, with
//! the spawn gate holding). So while the countdown runs the mod also holds the wanted level
//! back: it notes the level, makes the police ignore new crimes and clears the stars (which ends
//! the police's tasks on the player), then puts the level back when the countdown ends (or an
//! officer is on scene, the mod is turned off or unloaded).

#![cfg_attr(not(test), no_std)]
#![cfg_attr(test, allow(dead_code))]

extern crate alloc;

pub mod dispatch;
pub mod native_hooks;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::commands::Args;
use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{Flow, Game, Mod, Result, ScriptHandle};

use crate::dispatch::{
    format_hold_hud, format_phase_summary, is_known_gang_model, is_known_leo_model, Config,
    ControllerPhase, GameClock, CrimeCategory, CrimeSignals, DispatchActions, DispatchController,
    DispatchNotice, InteriorTag, Preset, ReleaseReason, ResponseSetting,
    CMD_GET_PLAYER_WANTED_INCIDENT_ID, CMD_GET_RELATIONSHIP_BETWEEN_PEDS,
    CMD_HOLD_INCIDENT_DISPATCH_UNTIL_STAGE_3, CMD_TRIGGER_INCIDENT_IMMEDIATE_RESPONSE,
    RELATIONSHIP_HATE,
};
use crate::native_hooks::{HookStatusSummary, NativeGateMode};

#[cfg(not(test))]
viper::register!(register);

/// Fast tick cadence for crime classification & dispatch timing (ms).
/// Kept at 50 ms (~3 frames) so Frame-0 `Armed` intercepts classify immediately;
/// pool scans are skipped whenever no wanted crime is active (zero idle overhead).
const TICK_MS: u64 = 50;
/// Window after entering a new vehicle during which a wanted rise counts as Grand Theft Auto.
const VEHICLE_THEFT_WINDOW_MS: u64 = 20_000;
/// Window after a nearby explosion during which a crime counts as a Higher-End Heist.
const EXPLOSION_WINDOW_MS: u64 = 20_000;
/// How long one countdown hint stays up (ms). Each update replaces the one before it, so this only
/// matters when ticks stall: a stale number goes away instead of lingering.
const HUD_SHOW_MS: u32 = 1_500;
/// Puts the countdown hint up again after this much real time (ms) even if the number didn't
/// change (the game was paused, or something else took the hint box).
const HUD_REFRESH_MS: u64 = 1_000;
/// Distance within which an active officer breaks a dispatch hold early.
const COP_ON_SCENE_RADIUS: f32 = 25.0;
/// Distance to scan for hostile gang peds or armored heist vehicles.
const CRIME_SCAN_RADIUS: f32 = 55.0;

// Store keys (`g.store()`).
const STORE_TAGGED_INTERIORS: &str = "tagged_interiors";
const STORE_MANUAL_OVERRIDE: &str = "manual_override";

// Menu page IDs.
const PAGE_MAIN: u32 = 1;
const PAGE_OPTIONS: u32 = 2;

// ---------------------------------------------------------------------------
// Runtime State
// ---------------------------------------------------------------------------

struct ModState {
    cfg: Config,
    controller: DispatchController,
    /// Game time (`GET_GAME_TIMER`): every countdown and window is measured on it.
    clock: GameClock,
    /// When the current hold started: (game clock ms, raw `GET_GAME_TIMER`, real time ms).
    hold_started: Option<(u64, u32, u64)>,
    /// Real time (ms) the countdown hint was last put up.
    last_hud_wall_ms: u64,
    /// Last vehicle entity address the player was inside.
    last_vehicle_addr: Option<usize>,
    /// Timestamp when the player entered a new vehicle.
    last_vehicle_entered_ms: u64,
    /// Timestamp of the last explosion detected near the player.
    last_explosion_ms: u64,
    /// Last active wanted incident ID observed.
    last_incident_id: Option<i32>,
    /// Active `(incident_ptr, incident_id)` pairs across all 3 `CWantedComp` regional slots.
    active_incidents: [(usize, i32); 3],
    /// Installed native hook summary (for menu status & diagnostics).
    hook_status: HookStatusSummary,
    /// Last interior name hash observed (when indoors).
    last_interior_hash: Option<u64>,
    /// Last whole-second HUD countdown shown (to avoid redundant redraws).
    last_hud_secs: Option<u32>,
    /// Whether this mod currently owns the HUD help box.
    hud_active: bool,
    /// Catalog-derived armored/heist vehicle model hashes.
    armored_vehicle_models: Vec<u64>,
    /// Catalog-derived police vehicle model hashes (used in diag & status).
    police_vehicle_models: Vec<u64>,
    /// Last observed wanted level (including a level held back for the countdown).
    last_wanted_level: u32,
    /// The wanted level held back while the countdown runs.
    held_wanted: Option<HeldWanted>,
}

/// A wanted level the mod took off the player for the countdown, to put back when it ends.
#[derive(Clone, Copy, Debug)]
struct HeldWanted {
    level: u32,
    /// Whether the police already ignored the player's crimes before the hold (restored as found).
    ignored_before: bool,
}

impl Default for ModState {
    fn default() -> Self {
        Self {
            cfg: Config::default(),
            controller: DispatchController::new(),
            clock: GameClock::default(),
            hold_started: None,
            last_hud_wall_ms: 0,
            last_vehicle_addr: None,
            last_vehicle_entered_ms: 0,
            last_explosion_ms: 0,
            last_incident_id: None,
            active_incidents: [(0, -1); 3],
            hook_status: HookStatusSummary::default(),
            last_interior_hash: None,
            last_hud_secs: None,
            hud_active: false,
            armored_vehicle_models: Vec::new(),
            police_vehicle_models: Vec::new(),
            last_wanted_level: 0,
            held_wanted: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Verified GTA VI Native Command Wrappers
// ---------------------------------------------------------------------------

fn get_player_wanted_incident_id(g: &Game<'_>, player_handle: ScriptHandle) -> Option<i32> {
    let mut a = Args::new();
    a.handle(player_handle).u32(0).bool(false);
    // SAFETY: 0xC608_3B9E_AAA4_6238 verified in 1.0.2.1 (wrapper 0x143e88160): (Handle, u32, bool) -> i32.
    let res = unsafe { g.call_by_hash(CMD_GET_PLAYER_WANTED_INCIDENT_ID, &a, 1) }?;
    let id = res.i32();
    if id >= 0 { Some(id) } else { None }
}

fn set_incident_stage3_hold(g: &Game<'_>, incident_id: i32, hold: bool) -> bool {
    if incident_id < 0 {
        return false;
    }
    let mut a = Args::new();
    a.i32(incident_id).bool(hold);
    // SAFETY: 0xC2F0_F59F_0FE3_4DE2 verified in 1.0.2.1 (wrapper 0x143e91a00): (i32, bool) -> ().
    unsafe { g.call_by_hash(CMD_HOLD_INCIDENT_DISPATCH_UNTIL_STAGE_3, &a, 0) }.is_some()
}

fn trigger_incident_immediate_response(g: &Game<'_>, incident_id: i32) -> bool {
    if incident_id < 0 {
        return false;
    }
    let mut a = Args::new();
    a.i32(incident_id);
    // SAFETY: 0xD832_48EA_117A_958C verified in 1.0.2.1 (wrapper 0x143e91cd0): (i32) -> ().
    unsafe { g.call_by_hash(CMD_TRIGGER_INCIDENT_IMMEDIATE_RESPONSE, &a, 0) }.is_some()
}

fn get_relationship_between_peds(
    g: &Game<'_>,
    ped_a: ScriptHandle,
    ped_b: ScriptHandle,
) -> Option<i32> {
    let mut a = Args::new();
    a.handle(ped_a).handle(ped_b);
    // SAFETY: 0xF150_8EDE_145A_52C5 verified in 1.0.2.1: (Handle, Handle) -> i32.
    let res = unsafe { g.call_by_hash(CMD_GET_RELATIONSHIP_BETWEEN_PEDS, &a, 1) }?;
    Some(res.i32())
}

fn get_interior_name_hash(interior_id: u32) -> Option<u64> {
    if interior_id == 0 {
        return None;
    }
    let mut out = [0u64; 3];
    let p = out.as_mut_ptr();
    let mut a = Args::new();
    // SAFETY: `out` holds a 16-byte Vec3 slot + 8-byte name hash slot, matching `viper::Interior::location`.
    a.u32(interior_id).ptr(p).ptr(unsafe { p.add(2) });
    // SAFETY: verified layout command `(i32, *mut Vec3, *mut u64)`.
    unsafe { viper_rt::command::call(&viper_rt::layout::game::GET_INTERIOR_LOCATION_AND_NAME, &a, 0) };
    if out[2] != 0 { Some(out[2]) } else { None }
}

// ---------------------------------------------------------------------------
// Config & Store Persistence
// ---------------------------------------------------------------------------

fn load_config(g: &Game<'_>, cfg: &mut Config) {
    let s = g.settings();
    if let Some(v) = s.get_bool("enabled") {
        cfg.enabled = v;
    }
    if let Some(v) = s.get_bool("hud_countdown") {
        cfg.hud_countdown = v;
    }
    if let Some(v) = s.get_bool("break_on_cop_sight") {
        cfg.break_on_cop_sight = v;
    }
    if let Some(v) = s.get_bool("force_immediate_on_expire") {
        cfg.force_immediate_on_expire = v;
    }
    for cat in CrimeCategory::ALL {
        if let Some(raw) = s.get(cat.key()) {
            if let Some(parsed) = ResponseSetting::parse(&raw) {
                cfg.set_delay(cat, parsed);
            }
        }
    }

    let store = g.store();
    if let Some(raw_tags) = store.get(STORE_TAGGED_INTERIORS) {
        cfg.tagged_interiors = Config::parse_tagged_interiors(&raw_tags);
    }
    if let Some(raw_ov) = store.get(STORE_MANUAL_OVERRIDE) {
        cfg.manual_override = CrimeCategory::parse_key(&raw_ov);
    }
}

fn save_config(g: &Game<'_>, cfg: &Config) {
    let s = g.settings();
    let _ = s.set("enabled", cfg.enabled);
    let _ = s.set("hud_countdown", cfg.hud_countdown);
    let _ = s.set("break_on_cop_sight", cfg.break_on_cop_sight);
    let _ = s.set("force_immediate_on_expire", cfg.force_immediate_on_expire);
    for cat in CrimeCategory::ALL {
        let _ = s.set(cat.key(), cfg.delay_for(cat).to_config_value());
    }
    let _ = s.save();

    let store = g.store();
    let tags = cfg.serialize_tagged_interiors();
    if tags.is_empty() {
        store.remove(STORE_TAGGED_INTERIORS);
    } else {
        let _ = store.set(STORE_TAGGED_INTERIORS, &tags);
    }
    match cfg.manual_override {
        Some(cat) => {
            let _ = store.set(STORE_MANUAL_OVERRIDE, cat.key());
        }
        None => {
            store.remove(STORE_MANUAL_OVERRIDE);
        }
    }
}

fn index_vehicle_catalog(g: &Game<'_>, st: &mut ModState) {
    st.armored_vehicle_models.clear();
    st.police_vehicle_models.clear();
    for vm in g.vehicle_models() {
        let low = vm.name.to_ascii_lowercase();
        let h = vm.model.hash();
        if low.contains("stockade")
            || low.contains("riot")
            || low.contains("insurgent")
            || low.contains("armored")
            || low.contains("armoured")
            || low.contains("securicar")
            || low.contains("brickade")
            || low.contains("kuruma")
        {
            st.armored_vehicle_models.push(h);
        }
        if low.contains("police")
            || low.contains("sheriff")
            || low.contains("interceptor")
            || low.contains("cruiser")
            || low.contains("patrol")
            || low.contains("swat")
            || low.contains("fib")
            || low.contains("fbi")
            || low.contains("polmav")
            || low.contains("pranger")
        {
            st.police_vehicle_models.push(h);
        }
    }
}

// ---------------------------------------------------------------------------
// World Signal Gathering & Dispatch Execution
// ---------------------------------------------------------------------------

fn sample_crime_signals(g: &Game<'_>, st: &mut ModState, now_ms: u64) -> Option<(CrimeSignals, Option<i32>)> {
    let me = g.player().ok()?;
    let player_ent = me.entity();
    let player_addr = player_ent.address();
    native_hooks::set_player_ped_ptr(player_addr);
    let player_pos = me.position().ok()?;
    let live_wanted = me.wanted_level().unwrap_or(0);
    if let Some(held) = st.held_wanted.as_mut() {
        if me.death_state().map_or(false, |d| d.is_dead()) {
            // Died (or got killed) during the countdown: the crime ends here, as it would have
            // with the stars showing. Nothing is put back.
            let ignored_before = held.ignored_before;
            st.held_wanted = None;
            let _ = me.set_ignored_by_police(ignored_before);
            viper::log!("police-response: player died during the countdown; held wanted level dropped");
        } else if live_wanted > 0 {
            // Something raised the level anyway (a script, another mod): fold it in and keep the
            // stars down until the countdown ends.
            held.level = held.level.max(live_wanted);
            let _ = me.set_wanted_level(0);
        }
    }
    let wanted_level = st
        .held_wanted
        .map_or(live_wanted, |h| h.level.max(live_wanted));
    st.last_wanted_level = wanted_level;

    // Scan all 3 regional wanted incident slots (`0, 1, 2`) via verified `GetWantedIncidentForSlot`.
    let active_incidents = native_hooks::get_player_wanted_incidents(player_addr);
    st.active_incidents = active_incidents;
    let has_active_incident = active_incidents.iter().any(|(ptr, _)| *ptr != 0);
    if wanted_level == 0 && !has_active_incident {
        native_hooks::clear_hook_intercepted();
    }
    let dispatch_intercepted = native_hooks::hook_intercepted() && has_active_incident;

    // Track interior presence & name hash.
    let interior_id = player_ent.interior().ok().flatten().filter(|&id| id != 0);
    let in_interior = interior_id.is_some();
    let interior_name_hash = interior_id.and_then(get_interior_name_hash);
    st.last_interior_hash = interior_name_hash;

    // Track entering a new vehicle (for Grand Theft Auto detection).
    let cur_veh_addr = me.vehicle().ok().flatten().map(|v| v.entity().address());
    if cur_veh_addr != st.last_vehicle_addr {
        if cur_veh_addr.is_some() {
            st.last_vehicle_entered_ms = now_ms;
        }
        st.last_vehicle_addr = cur_veh_addr;
    }
    let stole_vehicle_recently = cur_veh_addr.is_some()
        && st.last_vehicle_entered_ms > 0
        && now_ms.saturating_sub(st.last_vehicle_entered_ms) <= VEHICLE_THEFT_WINDOW_MS;

    // Track recent explosions near the player (for Higher-End Heist detection).
    if g.explosion_near(None, player_pos, 60.0).unwrap_or(false) {
        st.last_explosion_ms = now_ms;
    }
    let recent_explosion = st.last_explosion_ms > 0
        && now_ms.saturating_sub(st.last_explosion_ms) <= EXPLOSION_WINDOW_MS;

    // Avoid scanning pools when player has no active wanted crime (zero idle overhead).
    let mut nearby_hostile_gang_count: u32 = 0;
    let mut nearby_leo_engaging = false;
    let mut near_armored_vehicle = false;
    let mut incident_id = active_incidents
        .iter()
        .find_map(|&(ptr, id)| if ptr != 0 && id >= 0 { Some(id) } else { None });

    if wanted_level > 0 || dispatch_intercepted {
        let player_handle = player_ent.handle().ok();
        if incident_id.is_none() {
            if let Some(ph) = player_handle {
                incident_id = get_player_wanted_incident_id(g, ph);
            }
        }

        if let Ok(peds) = g.nearby_peds(CRIME_SCAN_RADIUS) {
            for ped in peds {
                let ent = ped.entity();
                let ped_addr = ent.address();
                if ped_addr == player_addr || !ped.is_alive() {
                    continue;
                }
                let model_hash = ped.model().map(|m| m.hash()).unwrap_or(0);
                let dist = ent.distance_to(&player_ent).unwrap_or(999.0);
                if native_hooks::is_law_enforcement_ped(ped_addr) || is_known_leo_model(model_hash) {
                    if dist <= COP_ON_SCENE_RADIUS {
                        nearby_leo_engaging = true;
                    }
                    continue;
                }
                if is_known_gang_model(model_hash) {
                    nearby_hostile_gang_count = nearby_hostile_gang_count.saturating_add(1);
                    continue;
                }
                if let (Some(ph), Ok(oh)) = (player_handle, ent.handle()) {
                    if get_relationship_between_peds(g, oh, ph) == Some(RELATIONSHIP_HATE) {
                        nearby_hostile_gang_count = nearby_hostile_gang_count.saturating_add(1);
                    }
                }
            }
        }

        if !st.armored_vehicle_models.is_empty() {
            if let Ok(vehs) = g.nearby_vehicles(CRIME_SCAN_RADIUS) {
                for v in vehs {
                    if let Ok(m) = v.entity().model() {
                        if st.armored_vehicle_models.contains(&m.hash()) {
                            near_armored_vehicle = true;
                            break;
                        }
                    }
                }
            }
        }
    }

    st.last_incident_id = incident_id;

    let signals = CrimeSignals {
        wanted_level,
        in_interior,
        interior_name_hash,
        stole_vehicle_recently,
        nearby_hostile_gang_count,
        recent_explosion,
        near_armored_vehicle,
        nearby_leo_engaging,
        dispatch_intercepted,
    };

    Some((signals, incident_id))
}

fn sync_native_gate(st: &ModState) {
    let desired = st.controller.desired_gate_mode(&st.cfg);
    if native_hooks::gate_mode() != desired {
        native_hooks::set_gate_mode(desired);
    }
}

/// Takes the player's wanted level off for the countdown: notes it, makes the police ignore new
/// crimes, and clears the stars (which also ends the police's tasks on the player, so patrols
/// already in the world stop driving to them).
fn hold_wanted_level(g: &Game<'_>, st: &mut ModState) {
    if st.held_wanted.is_some() {
        return;
    }
    let level = st.last_wanted_level;
    if level == 0 {
        return;
    }
    let Ok(me) = g.player() else { return };
    let ignored_before = me.ignored_by_police().unwrap_or(false);
    let ignore_ok = me.set_ignored_by_police(true).is_ok();
    let clear_ok = me.set_wanted_level(0).is_ok();
    st.held_wanted = Some(HeldWanted { level, ignored_before });
    viper::log!(
        "police-response: holding wanted level {level} for the countdown (ignore_crimes={ignore_ok}, cleared={clear_ok})"
    );
}

/// Puts a held wanted level back (the countdown ended, an officer is on scene, or the mod was
/// turned off or unloaded) and refreshes the player's incident list for the release steps.
fn restore_wanted_level(g: &Game<'_>, st: &mut ModState) {
    let Some(held) = st.held_wanted else { return };
    // No player right now (loading): keep it and retry on the next tick.
    let Ok(me) = g.player() else { return };
    st.held_wanted = None;
    // Un-ignore first: raising the level has no effect while the police ignore the player.
    let _ = me.set_ignored_by_police(held.ignored_before);
    let set_ok = me.set_wanted_level(held.level).is_ok();
    viper::log!("police-response: wanted level {} restored (set={set_ok})", held.level);
    st.active_incidents = native_hooks::get_player_wanted_incidents(me.entity().address());
}

fn apply_dispatch_actions(g: &Game<'_>, st: &mut ModState, act: &DispatchActions, now_ms: u64) {
    // 1. Update native hook gate FIRST so release/hold takes effect immediately before any replay.
    sync_native_gate(st);

    if act.set_dispatch_blocked == Some(false) || !st.controller.gates_blocked() {
        // Released (or never holding): the gate is open now, so the restored level dispatches.
        restore_wanted_level(g, st);
    }

    if let Some(block) = act.set_dispatch_blocked {
        if block {
            // Clear bit 21 (`m_bDispatchTriggered`) on every active player wanted incident
            // in case dispatch already fired before entering Holding.
            let mut cleared = 0u32;
            for &(inc_ptr, inc_id) in &st.active_incidents {
                if inc_ptr != 0 {
                    if native_hooks::force_incident_trigger_dispatch(inc_ptr, false) {
                        cleared += 1;
                    }
                    if inc_id >= 0 {
                        let _ = set_incident_stage3_hold(g, inc_id, true);
                    }
                }
            }
            viper::log!(
                "police-response: native dispatch gate=HOLDING (cleared_bit21={cleared}, hooks={}/{})",
                st.hook_status.installed_count,
                st.hook_status.total_hooks
            );
            hold_wanted_level(g, st);
            st.active_incidents = [(0, -1); 3];
        } else {
            let cnt = native_hooks::counters();
            viper::log!(
                "police-response: native dispatch gate=OPEN (blocked total={}: can_spawn={}, spawn_res={}, dt8={}, trigger={})",
                cnt.total_blocked(),
                cnt.can_spawn_blocked,
                cnt.spawn_res_blocked,
                cnt.dt8_blocked,
                cnt.trigger_blocked
            );
        }
    }

    if let Some((id, hold)) = act.hold_incident {
        let ok = set_incident_stage3_hold(g, id, hold);
        viper::log!("police-response: incident #{id} stage3_hold={hold} ok={ok}");
    }

    if act.replay_suppressed_trigger {
        // Ensure gate is Open before replaying `Incident_TriggerDispatch(inc, true)`.
        native_hooks::set_gate_mode(NativeGateMode::Open);
        for &(inc_ptr, inc_id) in &st.active_incidents {
            if inc_ptr != 0 {
                if inc_id >= 0 {
                    let _ = set_incident_stage3_hold(g, inc_id, false);
                }
                let _ = native_hooks::force_incident_trigger_dispatch(inc_ptr, true);
            }
        }
        // Re-sync in case we transitioned back to Idle (re-arming for the next crime).
        sync_native_gate(st);
    }

    if let Some(id) = act.trigger_immediate {
        // Trigger immediate stage-3 response across all active player incidents (or the named ID).
        let mut fired_any = false;
        for &(inc_ptr, inc_id) in &st.active_incidents {
            if inc_ptr != 0 && inc_id >= 0 {
                let _ = set_incident_stage3_hold(g, inc_id, false);
                let _ = native_hooks::force_incident_trigger_dispatch(inc_ptr, true);
                let ok = trigger_incident_immediate_response(g, inc_id);
                viper::log!("police-response: trigger_immediate incident=#{inc_id} ok={ok}");
                fired_any = true;
            }
        }
        if !fired_any {
            let ok = trigger_incident_immediate_response(g, id);
            viper::log!("police-response: trigger_immediate incident=#{id} ok={ok}");
        }
    }

    if let Some(ref notice) = act.notice {
        match notice {
            DispatchNotice::HoldingStarted { category, delay_secs } => {
                viper::log!(
                    "police-response: holding dispatch for {} ({delay_secs}s, stars={}, incident={:?})",
                    category.label(),
                    st.last_wanted_level,
                    st.last_incident_id
                );
                st.hold_started = Some((now_ms, st.clock.raw(), g.now_ms()));
                st.last_hud_secs = None;
            }
            DispatchNotice::Escalated { from, to, remaining_secs } => {
                viper::log!(
                    "police-response: escalated {} -> {} ({remaining_secs}s left)",
                    from.label(),
                    to.label()
                );
                st.last_hud_secs = None;
            }
            DispatchNotice::Dispatched { category, reason } => {
                let cnt = native_hooks::counters();
                viper::log!(
                    "police-response: dispatched [{}] ({reason:?}, held_blocks={})",
                    category.label(),
                    cnt.total_blocked()
                );
                if let Some((game0, raw0, wall0)) = st.hold_started.take() {
                    viper::log!(
                        "police-response: hold lasted {} ms game time (GET_GAME_TIMER {raw0} -> {}), {} ms real time",
                        now_ms.saturating_sub(game0),
                        st.clock.raw(),
                        g.now_ms().saturating_sub(wall0)
                    );
                }
                if st.hud_active {
                    let _ = g.clear_help_text();
                    st.hud_active = false;
                    st.last_hud_secs = None;
                }
                if st.cfg.hud_countdown {
                    let msg = match reason {
                        ReleaseReason::OfficerOnScene => {
                            format!("Police Response [{}]: Officer on scene — units dispatched!", category.label())
                        }
                        ReleaseReason::InstantConfigured => {
                            format!("Police Response [{}]: Instant dispatch!", category.label())
                        }
                        ReleaseReason::TimerExpired | ReleaseReason::EscalationExpired => {
                            format!("Police Response [{}]: Police units dispatched!", category.label())
                        }
                    };
                    let _ = g.notify(&msg);
                }
            }
            DispatchNotice::ClearHud => {
                st.hold_started = None;
                native_hooks::reset_counters();
                if st.hud_active {
                    let _ = g.clear_help_text();
                    st.hud_active = false;
                    st.last_hud_secs = None;
                }
            }
        }
    }

    // Live countdown HUD while holding: the seconds left (deadline - now on the game clock),
    // put up whenever the number changes. The hint box queues a new text behind the one still up,
    // so the old one is taken down first; without that every number waited for the previous
    // one's full display time and the countdown on screen fell further behind the real one.
    if st.cfg.hud_countdown {
        if let ControllerPhase::Holding { category, .. } = st.controller.phase() {
            if let Some(rem) = st.controller.remaining_secs(now_ms) {
                let wall = g.now_ms();
                if st.last_hud_secs != Some(rem) || wall.saturating_sub(st.last_hud_wall_ms) >= HUD_REFRESH_MS {
                    let text = format_hold_hud(category, rem);
                    let _ = g.clear_help_text();
                    if g.help_text(&text, HUD_SHOW_MS).is_ok() {
                        st.hud_active = true;
                        st.last_hud_secs = Some(rem);
                        st.last_hud_wall_ms = wall;
                    }
                }
            }
        }
    } else if st.hud_active {
        let _ = g.clear_help_text();
        st.hud_active = false;
        st.last_hud_secs = None;
    }
}

fn tick_dispatch(g: &Game<'_>, state: &Rc<RefCell<ModState>>) {
    let mut st = state.borrow_mut();
    let now_ms = st.clock.update(viper::commands::game_timer(g));
    let Some((signals, incident_id)) = sample_crime_signals(g, &mut st, now_ms) else {
        return;
    };
    let cfg_snapshot = st.cfg.clone();
    let actions = st.controller.step(now_ms, &signals, incident_id, &cfg_snapshot);
    apply_dispatch_actions(g, &mut st, &actions, now_ms);
}

// ---------------------------------------------------------------------------
// In-Game VIper Menu (`m.mod_menu`)
// ---------------------------------------------------------------------------

struct ResponseMenu {
    state: Rc<RefCell<ModState>>,
}

impl ResponseMenu {
    fn new(state: Rc<RefCell<ModState>>) -> Self {
        Self { state }
    }

    fn main_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let now_ms = st.clock.now_ms();
        let cfg = &st.cfg;
        let mut rows = Vec::with_capacity(10);

        rows.push(
            Row::toggle("Mod Enabled", cfg.enabled)
                .description("Master switch. Turning off immediately releases all dispatch holds."),
        );
        rows.push(
            Row::action("Preset")
                .detail(cfg.preset_label())
                .description("Select to cycle Realistic, Slow / Rural, Fast, Instant (0s), and Vanilla."),
        );

        for cat in CrimeCategory::ALL {
            rows.push(
                Row::action(cat.label())
                    .detail(cfg.delay_for(cat).display_label())
                    .description(cat.description()),
            );
        }

        rows.push(
            Row::submenu("Options & Interior Tagging")
                .detail(format!("{} tagged", cfg.tagged_interiors.len()))
                .description("HUD countdown, nearby-cop break, manual category override, and custom interior tagging."),
        );

        let status = format_phase_summary(st.controller.phase(), now_ms);
        let blocked = native_hooks::counters().total_blocked();
        let inc_txt = match st.last_incident_id {
            Some(id) => format!(
                "Hooks: {}/{} | Stars: {} | Incident #{id} | Blocked: {blocked}",
                st.hook_status.installed_count, st.hook_status.total_hooks, st.last_wanted_level
            ),
            None => format!(
                "Hooks: {}/{} | Stars: {} | No incident | Blocked: {blocked}",
                st.hook_status.installed_count, st.hook_status.total_hooks, st.last_wanted_level
            ),
        };
        rows.push(
            Row::action("Live Status")
                .detail(status)
                .description(inc_txt),
        );

        rows
    }

    fn options_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let cfg = &st.cfg;
        let ov_label = cfg.manual_override.map_or("Auto Detect", CrimeCategory::label);
        let cur_int = match st.last_interior_hash {
            Some(h) => {
                let tag = cfg.interior_tag(h).map_or("Untagged", InteriorTag::label);
                format!("{h:#010x} ({tag})")
            }
            None => String::from("Outdoors"),
        };

        alloc::vec![
            Row::toggle("Show Countdown HUD", cfg.hud_countdown)
                .description("Displays the active crime category and countdown until police arrive."),
            Row::toggle("Break Hold If Cop Nearby", cfg.break_on_cop_sight)
                .description("Releases the dispatch hold early if a patrol officer is already within 25 m."),
            Row::toggle("Force Immediate On Expire", cfg.force_immediate_on_expire)
                .description("Triggers GTA VI's immediate incident response command right when the timer hits 0s."),
            Row::action("Manual Category Override")
                .detail(ov_label)
                .description("Force one specific crime category for testing/roleplay, or leave on Auto Detect."),
            Row::action("Tag Current Interior: Common Store")
                .detail(cur_int.clone())
                .description("Saves the interior you are standing in as a Common Store."),
            Row::action("Tag Current Interior: Jewelry / Pawn")
                .detail(cur_int.clone())
                .description("Saves the interior you are standing in as a Jewelry Store / Pawn Shop."),
            Row::action("Tag Current Interior: Higher-End Heist")
                .detail(cur_int.clone())
                .description("Saves the interior you are standing in as a Higher-End Heist."),
            Row::action("Clear Current Interior Tag")
                .detail(cur_int)
                .description("Removes any custom category tag from the interior you are standing in."),
            Row::action("Reset All To Realistic")
                .description("Restores the default Realistic response times and clears manual override."),
        ]
    }
}

impl MenuHandler for ResponseMenu {
    fn open(&mut self, _g: &Game<'_>) -> Result<Page> {
        Ok(Page::new(PAGE_MAIN, "Police Response Time", self.main_rows()))
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        match event {
            Event::Toggled { page: PAGE_MAIN, row: 0, on } => {
                let release_act = {
                    let mut st = self.state.borrow_mut();
                    st.cfg.enabled = on;
                    save_config(g, &st.cfg);
                    let rel = if !on { Some(st.controller.release_all()) } else { None };
                    sync_native_gate(&st);
                    rel
                };
                if let Some(act) = release_act {
                    let mut st = self.state.borrow_mut();
                    let now_ms = st.clock.now_ms();
                    apply_dispatch_actions(g, &mut st, &act, now_ms);
                }
                if let Some(p) = menu.page_mut() {
                    p.set_rows(self.main_rows());
                }
            }
            Event::Selected { page: PAGE_MAIN, row } => match row {
                1 => {
                    let next = {
                        let mut st = self.state.borrow_mut();
                        let cur = st.cfg.matching_preset().unwrap_or(Preset::Vanilla);
                        let next = cur.next();
                        st.cfg.apply_preset(next);
                        save_config(g, &st.cfg);
                        sync_native_gate(&st);
                        next
                    };
                    let _ = g.notify(&format!("Police Response preset: {}", next.label()));
                    if let Some(p) = menu.page_mut() {
                        p.set_rows(self.main_rows());
                    }
                }
                2..=7 => {
                    let cat = CrimeCategory::ALL[row - 2];
                    let next_val = {
                        let mut st = self.state.borrow_mut();
                        let next = st.cfg.delay_for(cat).next_step();
                        st.cfg.set_delay(cat, next);
                        save_config(g, &st.cfg);
                        sync_native_gate(&st);
                        next
                    };
                    let _ = g.notify(&format!("{}: {}", cat.label(), next_val.display_label()));
                    if let Some(p) = menu.page_mut() {
                        p.set_rows(self.main_rows());
                    }
                }
                8 => {
                    menu.push(Page::new(PAGE_OPTIONS, "Options & Interiors", self.options_rows()));
                }
                _ => {}
            },
            Event::Toggled { page: PAGE_OPTIONS, row, on } => {
                {
                    let mut st = self.state.borrow_mut();
                    match row {
                        0 => st.cfg.hud_countdown = on,
                        1 => st.cfg.break_on_cop_sight = on,
                        2 => st.cfg.force_immediate_on_expire = on,
                        _ => {}
                    }
                    save_config(g, &st.cfg);
                }
                if let Some(p) = menu.page_mut() {
                    p.set_rows(self.options_rows());
                }
            }
            Event::Selected { page: PAGE_OPTIONS, row } => {
                match row {
                    3 => {
                        let next_ov = {
                            let mut st = self.state.borrow_mut();
                            let next = match st.cfg.manual_override {
                                None => Some(CrimeCategory::PettyCrime),
                                Some(c) => {
                                    let idx = c.index() + 1;
                                    if idx < CrimeCategory::ALL.len() {
                                        Some(CrimeCategory::ALL[idx])
                                    } else {
                                        None
                                    }
                                }
                            };
                            st.cfg.manual_override = next;
                            save_config(g, &st.cfg);
                            sync_native_gate(&st);
                            next
                        };
                        let label = next_ov.map_or("Auto Detect", CrimeCategory::label);
                        let _ = g.notify(&format!("Category override: {label}"));
                    }
                    4..=6 => {
                        let tag = match row {
                            4 => InteriorTag::CommonStore,
                            5 => InteriorTag::JewelryPawn,
                            _ => InteriorTag::HigherEndHeist,
                        };
                        let res = {
                            let mut st = self.state.borrow_mut();
                            if let Some(h) = st.last_interior_hash {
                                st.cfg.set_interior_tag(h, tag);
                                save_config(g, &st.cfg);
                                Some(h)
                            } else {
                                None
                            }
                        };
                        match res {
                            Some(h) => {
                                let _ = g.notify(&format!("Tagged interior {h:#010x} as {}", tag.label()));
                            }
                            None => {
                                let _ = g.notify("Step inside a building first to tag its interior.");
                            }
                        }
                    }
                    7 => {
                        let res = {
                            let mut st = self.state.borrow_mut();
                            if let Some(h) = st.last_interior_hash {
                                let cleared = st.cfg.clear_interior_tag(h);
                                if cleared {
                                    save_config(g, &st.cfg);
                                }
                                Some((h, cleared))
                            } else {
                                None
                            }
                        };
                        match res {
                            Some((h, true)) => {
                                let _ = g.notify(&format!("Cleared tag on interior {h:#010x}."));
                            }
                            Some((_, false)) => {
                                let _ = g.notify("Current interior has no custom tag.");
                            }
                            None => {
                                let _ = g.notify("Not currently inside a tagged interior.");
                            }
                        }
                    }
                    8 => {
                        {
                            let mut st = self.state.borrow_mut();
                            st.cfg.apply_preset(Preset::Realistic);
                            st.cfg.manual_override = None;
                            st.cfg.hud_countdown = true;
                            st.cfg.break_on_cop_sight = true;
                            st.cfg.force_immediate_on_expire = true;
                            save_config(g, &st.cfg);
                            sync_native_gate(&st);
                        }
                        let _ = g.notify("Police Response Time reset to Realistic defaults.");
                    }
                    _ => {}
                }
                if let Some(p) = menu.page_mut() {
                    p.set_rows(self.options_rows());
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn tick(&mut self, _g: &Game<'_>, menu: &mut Menu) {
        if let Some(p) = menu.page_mut() {
            if p.id == PAGE_MAIN {
                p.set_rows(self.main_rows());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Mod Registration
// ---------------------------------------------------------------------------

fn register(m: &mut Mod) {
    m.author("VIper Community, Prince Sora");
    m.description(
        "Adjust GTA VI police dispatch response times independently for Petty Crime, Common Stores, \
         Jewelry/Pawn Shops, Grand Theft Auto, Gang Spots, and Higher-End Heists.",
    );

    let state = Rc::new(RefCell::new(ModState::default()));

    m.mod_menu(ResponseMenu::new(Rc::clone(&state)));

    let start_state = Rc::clone(&state);
    m.on_start(move |g| {
        {
            let mut st = start_state.borrow_mut();
            load_config(g, &mut st.cfg);
            index_vehicle_catalog(g, &mut st);
            if let Ok(me) = g.player() {
                native_hooks::set_player_ped_ptr(me.entity().address());
            }
            st.hook_status = native_hooks::install();
            sync_native_gate(&st);
            viper::log!(
                "police-response-time v{} loaded (enabled={}, preset={}, gate={:?}, hooks={}/{}, armored_models={}, police_models={})",
                env!("CARGO_PKG_VERSION"),
                st.cfg.enabled,
                st.cfg.preset_label(),
                native_hooks::gate_mode(),
                st.hook_status.installed_count,
                st.hook_status.total_hooks,
                st.armored_vehicle_models.len(),
                st.police_vehicle_models.len()
            );
        }

        let tick_state = Rc::clone(&start_state);
        g.every(TICK_MS, move |g| {
            tick_dispatch(g, &tick_state);
            Ok(Flow::Continue)
        });

        Ok(())
    });

    let unload_state = Rc::clone(&state);
    m.on_unload(move |g| {
        let mut st = unload_state.borrow_mut();
        // Release any active hold and replay suppressed triggers before unhooking.
        let act = st.controller.release_all();
        let now_ms = st.clock.now_ms();
        apply_dispatch_actions(g, &mut st, &act, now_ms);
        native_hooks::set_gate_mode(NativeGateMode::Open);
        native_hooks::uninstall();
        viper::log!("police-response-time unloaded cleanly; all dispatch hooks restored.");
        Ok(())
    });
}
