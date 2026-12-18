//! Verified GTA VI (1.0.2.1) native police dispatch hooks and law helpers.
//!
//! ## Why Native Hooks Are Required (Root Cause of v0.1.0 Non-Functionality)
//! Disassembly of GTA VI `1.0.2.1` (`game_scarlett_master.exe`) proved that:
//! 1. `g_LawFlags` (`0x14A1E8940`) bit 6 (`0x40`, tested with mask `0x54`) only gates
//!    `CInjuryIncident` (Ambulance/EMT at `0x142F48E70` / `0x142F498F0`), and bit 5 (`0x20`,
//!    tested with mask `0x2a`) only gates `CFireIncident` (Fire Department at `0x140F4A1B0` /
//!    `0x141C39210`). Neither bit is ever checked by `CWantedIncident` (`0x140F4A270`) or any
//!    of the 11 police `CDispatchService`s (`g_DispatchManager` at `0x14A9515A8`).
//! 2. `CMD_HOLD_INCIDENT_DISPATCH_UNTIL_STAGE_3` (`0x142F522C0`) only clears bit 21
//!    (`m_bDispatchTriggered`) if `stage <= 2`, and `Incident_SetPoints` (`0x14595D3A0`)
//!    triggers dispatch synchronously on the crime frame before a polling tick runs.
//! 3. All 11 police `CDispatchService`s (bitmask `0x3FD6` in `CWantedIncident::UsesDispatchType`
//!    at `0x142F438E0`: DT=1 PoliceAuto, 2 PoliceHeli, 4 SwatAuto, 6 PoliceRiders,
//!    7 RoadBlock, 8 WaitCruising, 9 PoliceFoot, 10 SwatHeli, 11 PoliceBoat, 12 Army,
//!    13 Backup/Special) spawn units via:
//!    - `CWantedIncident::CanSpawnNow` (`RVA 0x006C_D7F0`)
//!    - `CDispatchService::SpawnNewResourcesForIncident` (`RVA 0x006C_D920`)
//!    - `DT8_SpawnCruiserForExistingOrder` (`RVA 0x02F3_2CB0`, DT=8 secondary loop)
//!    - `Incident_TriggerDispatch` (`RVA 0x0595_D420`, bit 21 ambient/pursuit dispatch gate)
//!
//! All four hooks use cross-DLL `FF 25` / `E9` chaining (`detour_or_chain`), verify exact
//! stock bytes before touching memory, only gate local-player `CWantedIncident`s
//! (`[inc + 0x2b58] == 1`, never Fire DT=3 or Ambulance DT=5), and cleanly restore on `on_unload`.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, AtomicUsize, Ordering};

// ---------------------------------------------------------------------------
// Verified GTA VI 1.0.2.1 RVAs, Offsets & Signatures
// ---------------------------------------------------------------------------

/// `bool CWantedIncident::CanSpawnNow(CWantedIncident* inc)` (`0x1406CD7F0`).
pub const RVA_CAN_SPAWN_NOW: u32 = 0x006C_D7F0;
pub const EXPECTED_CAN_SPAWN_NOW: [u8; 16] = [
    0x56, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x83, 0xB9,
    0xA8, 0x2A, 0x00, 0x00, 0x00, 0x48, 0x89, 0xCE,
];

/// `void CDispatchService::SpawnNewResourcesForIncident(CDispatchService* svc, CIncident* inc, Orders* orders)` (`0x1406CD920`).
pub const RVA_SPAWN_NEW_RESOURCES: u32 = 0x006C_D920;
pub const EXPECTED_SPAWN_NEW_RESOURCES: [u8; 16] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54,
    0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x58,
];

/// `bool DT8_SpawnCruiserForExistingOrder(CDispatchService* svc, CVehicle* veh, i32 seat, i32 slot, CDispatchOrder* order)` (`0x142F32CB0`).
pub const RVA_DT8_SPAWN_CRUISER: u32 = 0x02F3_2CB0;
pub const EXPECTED_DT8_SPAWN_CRUISER: [u8; 19] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54,
    0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0x38,
    0x01, 0x00, 0x00,
];

/// `void Incident_TriggerDispatch(CWantedIncident* inc, bool trigger)` (`0x14595D420`).
/// Entire function is a self-contained 53-byte leaf (all internal short jumps stay within `[0..53)`).
pub const RVA_INCIDENT_TRIGGER_DISPATCH: u32 = 0x0595_D420;
pub const TRIGGER_DISPATCH_BODY_LEN: usize = 53;
pub const EXPECTED_TRIGGER_DISPATCH_ENTRY: [u8; 16] = [
    0x48, 0x8B, 0x81, 0x40, 0xB2, 0x00, 0x00, 0x84,
    0xD2, 0x74, 0x26, 0x48, 0x0F, 0xBA, 0xE0, 0x20,
];

/// `CPed* ResolvePedPoolHandle(u32 pool_handle)` (`0x1451AD2B0`).
pub const RVA_RESOLVE_PED_HANDLE: u32 = 0x051A_D2B0;
pub const EXPECTED_RESOLVE_PED_HANDLE: [u8; 12] = [
    0x89, 0xCA, 0x81, 0xE2, 0xFF, 0xFF, 0x01, 0x00, 0x81, 0xFA, 0xFF, 0xFF,
];

/// `CIncident* ResolveIncidentByHandle(u32 pool_handle)` (`0x140F371E0`).
pub const RVA_RESOLVE_INCIDENT_HANDLE: u32 = 0x00F3_71E0;
pub const EXPECTED_RESOLVE_INCIDENT_HANDLE: [u8; 12] = [
    0x81, 0xF9, 0xFF, 0xFF, 0x01, 0x00, 0x74, 0x3D, 0x48, 0x8B, 0x15, 0xC9,
];

/// `CWantedIncident* GetWantedIncidentForSlot(u32 ped_entity_id, u32 slot_0_to_2, bool include_inactive)` (`0x140E4F330`).
pub const RVA_GET_WANTED_INCIDENT_SLOT: u32 = 0x00E4_F330;
pub const EXPECTED_GET_WANTED_INCIDENT_SLOT: [u8; 12] = [
    0x56, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x44, 0x89, 0xC3, 0x89, 0xD6, 0xE8,
];

/// `CPedFactionComp* GetPedFactionComp(u32 ped_entity_id)` (`0x144E59150`).
/// `(*(comp + 0x3c) & 1) != 0` is GTA VI's canonical `IsLawEnforcementPed` flag.
pub const RVA_GET_PED_FACTION_COMP: u32 = 0x04E5_9150;
pub const EXPECTED_GET_PED_FACTION_COMP: [u8; 12] = [
    0x89, 0xC8, 0x25, 0x00, 0x00, 0x3E, 0x00, 0x3D, 0x00, 0x00, 0x06, 0x00,
];

// Verified struct offsets in GTA VI 1.0.2.1.
pub const SERVICE_DISPATCH_TYPE_OFF: usize = 0x08;
pub const ORDER_INCIDENT_HANDLE_OFF: usize = 0x88;
pub const INCIDENT_SUSPECT_HANDLE_OFF: usize = 0x2A78;
pub const INCIDENT_TYPE_OFF: usize = 0x2B58;
pub const INCIDENT_ID_OFF: usize = 0x2C2C;
pub const PED_ENTITY_ID_OFF: usize = 0x9C;
pub const PED_FACTION_FLAGS_OFF: usize = 0x3C;

/// `CIncident::m_IncidentType == 1` identifies `CWantedIncident` (vs Fire / Injury / etc.).
pub const INCIDENT_TYPE_WANTED: i32 = 1;

/// Exact bitmask from `CWantedIncident::UsesDispatchType` (`0x142F438E0`: `mov eax, 0x3fd6`).
/// Includes all 11 police dispatch types (`1, 2, 4, 6, 7, 8, 9, 10, 11, 12, 13`) and excludes
/// Fire (`3`) and Ambulance (`5`).
pub const POLICE_DISPATCH_TYPE_MASK: u32 = 0x3FD6;

/// Maximum valid `CDispatchService` type ID (`0..=13`).
pub const MAX_DISPATCH_TYPE: i32 = 13;

/// Number of regional wanted/APB incident slots in `CWantedComp + 0x56f0`.
pub const WANTED_INCIDENT_SLOTS: u32 = 3;

/// Returns `true` iff `dispatch_type` is one of GTA VI's 11 police dispatch services
/// (never Fire=3 or Ambulance=5).
pub const fn is_police_dispatch_type(dispatch_type: i32) -> bool {
    if dispatch_type < 0 || dispatch_type > MAX_DISPATCH_TYPE {
        return false;
    }
    ((POLICE_DISPATCH_TYPE_MASK >> (dispatch_type as u32)) & 1) != 0
}

// ---------------------------------------------------------------------------
// Shared Atomic Gate State & Diagnostics
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NativeGateMode {
    /// Hooks pass through unconditionally (mod disabled, unloaded, Vanilla, Instant, or Dispatched).
    Open = 0,
    /// Player currently has no active wanted incident, but at least one category has a >0s delay.
    /// Holds any brand-new local-player `CWantedIncident` synchronously on Frame 0 (zero race
    /// window!) until the tick classifies the crime and transitions to `Holding` or `Open`.
    Armed = 1,
    /// Countdown hold is actively running for the local player's `CWantedIncident`.
    Holding = 2,
}

impl NativeGateMode {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => NativeGateMode::Armed,
            2 => NativeGateMode::Holding,
            _ => NativeGateMode::Open,
        }
    }

    pub const fn blocks_dispatch(self) -> bool {
        !matches!(self, NativeGateMode::Open)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HookCounters {
    pub can_spawn_blocked: u32,
    pub spawn_res_blocked: u32,
    pub dt8_blocked: u32,
    pub trigger_blocked: u32,
}

impl HookCounters {
    pub const fn total_blocked(self) -> u32 {
        self.can_spawn_blocked
            .saturating_add(self.spawn_res_blocked)
            .saturating_add(self.dt8_blocked)
            .saturating_add(self.trigger_blocked)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HookStatusSummary {
    pub installed_count: u8,
    pub total_hooks: u8,
    pub helpers_ok: bool,
    pub can_spawn_mode: &'static str,
    pub spawn_res_mode: &'static str,
    pub dt8_mode: &'static str,
    pub trigger_mode: &'static str,
}

impl HookStatusSummary {
    pub const fn all_ready(self) -> bool {
        self.helpers_ok && self.installed_count == self.total_hooks && self.total_hooks == 4
    }
}

static GATE_MODE: AtomicU8 = AtomicU8::new(NativeGateMode::Open as u8);
static PLAYER_PED_PTR: AtomicUsize = AtomicUsize::new(0);
static HOOK_INTERCEPTED: AtomicBool = AtomicBool::new(false);
static CNT_CAN_SPAWN_BLOCKED: AtomicU32 = AtomicU32::new(0);
static CNT_SPAWN_RES_BLOCKED: AtomicU32 = AtomicU32::new(0);
static CNT_DT8_BLOCKED: AtomicU32 = AtomicU32::new(0);
static CNT_TRIGGER_BLOCKED: AtomicU32 = AtomicU32::new(0);

pub fn set_gate_mode(mode: NativeGateMode) {
    GATE_MODE.store(mode as u8, Ordering::Release);
}

pub fn gate_mode() -> NativeGateMode {
    NativeGateMode::from_u8(GATE_MODE.load(Ordering::Acquire))
}

pub fn set_player_ped_ptr(ptr: usize) {
    PLAYER_PED_PTR.store(ptr, Ordering::Release);
}

pub fn hook_intercepted() -> bool {
    HOOK_INTERCEPTED.load(Ordering::Acquire)
}

pub fn clear_hook_intercepted() {
    HOOK_INTERCEPTED.store(false, Ordering::Release);
}

pub fn counters() -> HookCounters {
    HookCounters {
        can_spawn_blocked: CNT_CAN_SPAWN_BLOCKED.load(Ordering::Relaxed),
        spawn_res_blocked: CNT_SPAWN_RES_BLOCKED.load(Ordering::Relaxed),
        dt8_blocked: CNT_DT8_BLOCKED.load(Ordering::Relaxed),
        trigger_blocked: CNT_TRIGGER_BLOCKED.load(Ordering::Relaxed),
    }
}

pub fn reset_counters() {
    CNT_CAN_SPAWN_BLOCKED.store(0, Ordering::Relaxed);
    CNT_SPAWN_RES_BLOCKED.store(0, Ordering::Relaxed);
    CNT_DT8_BLOCKED.store(0, Ordering::Relaxed);
    CNT_TRIGGER_BLOCKED.store(0, Ordering::Relaxed);
    HOOK_INTERCEPTED.store(false, Ordering::Release);
}

// ---------------------------------------------------------------------------
// Pure x86-64 Patch / Chain Classifiers (Host Unit-Tested)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Fresh,
    ChainedFf25(usize),
    ChainedE9 { dest: usize, rel32: i32 },
    Mismatch,
}

pub fn encode_ff25(dest: usize) -> [u8; 14] {
    let mut b = [0u8; 14];
    b[..6].copy_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
    b[6..14].copy_from_slice(&(dest as u64).to_le_bytes());
    b
}

pub fn encode_e9(from: usize, to: usize) -> Option<([u8; 5], i32)> {
    let next = from.checked_add(5)?;
    let diff = (to as i128).checked_sub(next as i128)?;
    let rel = i32::try_from(diff).ok()?;
    let mut b = [0xE9u8; 5];
    b[1..5].copy_from_slice(&rel.to_le_bytes());
    Some((b, rel))
}

pub fn classify_entry_bytes(cur: &[u8], expected: &[u8], target: usize) -> EntryKind {
    if cur.len() < expected.len() || expected.len() < 14 {
        return EntryKind::Mismatch;
    }
    if cur[..expected.len()] == expected[..] {
        return EntryKind::Fresh;
    }
    if cur[0] == 0xFF
        && cur[1] == 0x25
        && cur[2] == 0x00
        && cur[3] == 0x00
        && cur[4] == 0x00
        && cur[5] == 0x00
    {
        let mut arr = [0u8; 8];
        arr.copy_from_slice(&cur[6..14]);
        return EntryKind::ChainedFf25(u64::from_le_bytes(arr) as usize);
    }
    if cur[0] == 0xE9 {
        let mut arr = [0u8; 4];
        arr.copy_from_slice(&cur[1..5]);
        let rel = i32::from_le_bytes(arr);
        let dest = ((target as i128) + 5 + (rel as i128)) as usize;
        return EntryKind::ChainedE9 { dest, rel32: rel };
    }
    EntryKind::Mismatch
}

// ---------------------------------------------------------------------------
// Windows x64 Runtime Hooks & Game Helpers
// ---------------------------------------------------------------------------

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod imp {
    use super::*;
    use alloc::format;
    use alloc::string::String;
    use core::ffi::c_void;
    use core::sync::atomic::AtomicU64;
    use viper_rt::hooks::{game_base, game_size};
    use viper_rt::win32::{
        self, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_READWRITE,
    };

    const PAGE_LEN: usize = 4096;

    type FnCanSpawnNow = unsafe extern "C" fn(*mut u8) -> u8;
    type FnSpawnNewResources = unsafe extern "C" fn(*mut u8, *mut u8, *mut u8);
    type FnDt8SpawnCruiser = unsafe extern "C" fn(*mut u8, *mut u8, i32, i32, *mut u8) -> u8;
    type FnTriggerDispatch = unsafe extern "C" fn(*mut u8, u8);

    type FnResolvePedHandle = unsafe extern "C" fn(u32) -> *mut u8;
    type FnResolveIncidentHandle = unsafe extern "C" fn(u32) -> *mut u8;
    type FnGetWantedIncidentSlot = unsafe extern "C" fn(u32, u32, u8) -> *mut u8;
    type FnGetPedFactionComp = unsafe extern "C" fn(u32) -> *const u8;

    struct UndoSlot {
        target: AtomicUsize,
        mode: AtomicU8, // 0=none, 1=fresh-ff25, 2=chained-ff25, 3=chained-e9
        prev_u64: AtomicU64,
        our_rel32: AtomicU32,
        prev_rel32: AtomicU32,
    }

    impl UndoSlot {
        const fn new() -> Self {
            Self {
                target: AtomicUsize::new(0),
                mode: AtomicU8::new(0),
                prev_u64: AtomicU64::new(0),
                our_rel32: AtomicU32::new(0),
                prev_rel32: AtomicU32::new(0),
            }
        }
    }

    static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
    static HELPERS_VERIFIED: AtomicBool = AtomicBool::new(false);
    static INSTALLED_MASK: AtomicU8 = AtomicU8::new(0);

    static ORIG_CAN_SPAWN_NOW: AtomicUsize = AtomicUsize::new(0);
    static ORIG_SPAWN_NEW_RESOURCES: AtomicUsize = AtomicUsize::new(0);
    static ORIG_DT8_SPAWN_CRUISER: AtomicUsize = AtomicUsize::new(0);
    static ORIG_TRIGGER_DISPATCH: AtomicUsize = AtomicUsize::new(0);

    static UNDO_CAN_SPAWN: UndoSlot = UndoSlot::new();
    static UNDO_SPAWN_RES: UndoSlot = UndoSlot::new();
    static UNDO_DT8: UndoSlot = UndoSlot::new();
    static UNDO_TRIGGER: UndoSlot = UndoSlot::new();

    static HELPER_RESOLVE_PED: AtomicUsize = AtomicUsize::new(0);
    static HELPER_RESOLVE_INCIDENT: AtomicUsize = AtomicUsize::new(0);
    static HELPER_GET_WANTED_SLOT: AtomicUsize = AtomicUsize::new(0);
    static HELPER_GET_PED_FACTION: AtomicUsize = AtomicUsize::new(0);

    unsafe fn verify_site(base: usize, size: usize, rva: u32, expected: &[u8]) -> Option<usize> {
        let end = (rva as usize).checked_add(expected.len())?;
        if end > size {
            return None;
        }
        let addr = base + rva as usize;
        let cur = core::slice::from_raw_parts(addr as *const u8, expected.len());
        if cur == expected {
            Some(addr)
        } else {
            None
        }
    }

    unsafe fn resolve_ped_handle(handle: u32) -> *mut u8 {
        let f_addr = HELPER_RESOLVE_PED.load(Ordering::Acquire);
        if f_addr == 0 {
            return core::ptr::null_mut();
        }
        let f: FnResolvePedHandle = core::mem::transmute(f_addr);
        f(handle)
    }

    unsafe fn resolve_incident_handle(handle: u32) -> *mut u8 {
        let f_addr = HELPER_RESOLVE_INCIDENT.load(Ordering::Acquire);
        if f_addr == 0 {
            return core::ptr::null_mut();
        }
        let f: FnResolveIncidentHandle = core::mem::transmute(f_addr);
        f(handle)
    }

    unsafe fn is_local_player_wanted_incident(incident: *mut u8) -> bool {
        if incident.is_null() {
            return false;
        }
        // Offset +0x2b58: IncidentType == 1 (CWantedIncident). Never touch Fire/Ambulance/etc.
        let inc_type = core::ptr::read_unaligned(incident.add(INCIDENT_TYPE_OFF) as *const i32);
        if inc_type != INCIDENT_TYPE_WANTED {
            return false;
        }
        let player_ptr = PLAYER_PED_PTR.load(Ordering::Acquire);
        if player_ptr == 0 {
            return false;
        }
        let suspect_handle =
            core::ptr::read_unaligned(incident.add(INCIDENT_SUSPECT_HANDLE_OFF) as *const u32);
        let ped = resolve_ped_handle(suspect_handle);
        !ped.is_null() && ped as usize == player_ptr
    }

    unsafe fn should_block_incident(incident: *mut u8) -> bool {
        if !HOOK_ACTIVE.load(Ordering::Acquire) {
            return false;
        }
        if !gate_mode().blocks_dispatch() {
            return false;
        }
        is_local_player_wanted_incident(incident)
    }

    unsafe extern "C" fn hook_can_spawn_now(incident: *mut u8) -> u8 {
        if should_block_incident(incident) {
            HOOK_INTERCEPTED.store(true, Ordering::Release);
            CNT_CAN_SPAWN_BLOCKED.fetch_add(1, Ordering::Relaxed);
            return 0;
        }
        let orig = ORIG_CAN_SPAWN_NOW.load(Ordering::Acquire);
        if orig != 0 {
            let f: FnCanSpawnNow = core::mem::transmute(orig);
            f(incident)
        } else {
            1
        }
    }

    unsafe extern "C" fn hook_spawn_new_resources(
        service: *mut u8,
        incident: *mut u8,
        orders: *mut u8,
    ) {
        if !service.is_null() {
            let dt = core::ptr::read_unaligned(service.add(SERVICE_DISPATCH_TYPE_OFF) as *const i32);
            if is_police_dispatch_type(dt) && should_block_incident(incident) {
                HOOK_INTERCEPTED.store(true, Ordering::Release);
                CNT_SPAWN_RES_BLOCKED.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
        let orig = ORIG_SPAWN_NEW_RESOURCES.load(Ordering::Acquire);
        if orig != 0 {
            let f: FnSpawnNewResources = core::mem::transmute(orig);
            f(service, incident, orders);
        }
    }

    unsafe extern "C" fn hook_dt8_spawn_cruiser(
        service: *mut u8,
        veh: *mut u8,
        seat_idx: i32,
        ped_slot: i32,
        order: *mut u8,
    ) -> u8 {
        if HOOK_ACTIVE.load(Ordering::Acquire)
            && gate_mode().blocks_dispatch()
            && !order.is_null()
        {
            let inc_handle =
                core::ptr::read_unaligned(order.add(ORDER_INCIDENT_HANDLE_OFF) as *const u32);
            let incident = resolve_incident_handle(inc_handle);
            if is_local_player_wanted_incident(incident) {
                HOOK_INTERCEPTED.store(true, Ordering::Release);
                CNT_DT8_BLOCKED.fetch_add(1, Ordering::Relaxed);
                return 0;
            }
        }
        let orig = ORIG_DT8_SPAWN_CRUISER.load(Ordering::Acquire);
        if orig != 0 {
            let f: FnDt8SpawnCruiser = core::mem::transmute(orig);
            f(service, veh, seat_idx, ped_slot, order)
        } else {
            0
        }
    }

    unsafe extern "C" fn hook_incident_trigger_dispatch(incident: *mut u8, trigger: u8) {
        let orig = ORIG_TRIGGER_DISPATCH.load(Ordering::Acquire);
        if trigger != 0 && should_block_incident(incident) {
            HOOK_INTERCEPTED.store(true, Ordering::Release);
            CNT_TRIGGER_BLOCKED.fetch_add(1, Ordering::Relaxed);
            // Force bit 21 (`0x200000`, m_bDispatchTriggered) cleared while held so ambient/remote
            // police AI & radio checks (`test byte [inc+0xb242], 0x20`) wait for the countdown.
            if orig != 0 {
                let f: FnTriggerDispatch = core::mem::transmute(orig);
                f(incident, 0);
            }
            return;
        }
        if orig != 0 {
            let f: FnTriggerDispatch = core::mem::transmute(orig);
            f(incident, trigger);
        }
    }

    unsafe fn alloc_near_page(target: usize) -> Result<usize, String> {
        let api = win32::api().ok_or_else(|| String::from("host Win32 APIs unavailable"))?;
        const STEP: usize = 64 * 1024;
        const MAX_DIST: usize = 0x7000_0000;
        let base_up = (target + STEP) & !(STEP - 1);
        for step in 0..(MAX_DIST / STEP) {
            let hi = base_up.saturating_add(step * STEP);
            let p = (api.virtual_alloc)(
                hi as *const c_void,
                PAGE_LEN,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            );
            if !p.is_null() {
                return Ok(p as usize);
            }
            if let Some(lo) = target.checked_sub((step + 1) * STEP) {
                let lo_aligned = lo & !(STEP - 1);
                if lo_aligned >= 0x1_0000 {
                    let p = (api.virtual_alloc)(
                        lo_aligned as *const c_void,
                        PAGE_LEN,
                        MEM_RESERVE | MEM_COMMIT,
                        PAGE_READWRITE,
                    );
                    if !p.is_null() {
                        return Ok(p as usize);
                    }
                }
            }
        }
        Err(String::from("failed to allocate executable trampoline within 2 GiB"))
    }

    /// Detours or chains `rva`. When `self_contained_body_len` is `Some(n)`, a fresh install
    /// copies the entire `n`-byte leaf function into the trampoline without a back-jump (used for
    /// `Incident_TriggerDispatch`, whose 53-byte body has internal short branches).
    unsafe fn detour_or_chain(
        image_base: usize,
        image_size: usize,
        rva: u32,
        expected: &[u8],
        self_contained_body_len: Option<usize>,
        replacement: usize,
        orig_out: &AtomicUsize,
        undo: &UndoSlot,
    ) -> Result<&'static str, String> {
        let api = win32::api().ok_or_else(|| String::from("host Win32 APIs unavailable"))?;
        let needed_len = self_contained_body_len.unwrap_or(expected.len()).max(expected.len());
        let end = (rva as usize)
            .checked_add(needed_len)
            .ok_or_else(|| String::from("RVA overflow"))?;
        if end > image_size {
            return Err(format!("RVA {rva:#x} outside image"));
        }
        let target = image_base + rva as usize;
        let cur = core::slice::from_raw_parts(target as *const u8, expected.len());

        match classify_entry_bytes(cur, expected, target) {
            EntryKind::Fresh => {
                let tramp = alloc_near_page(target)?;
                if let Some(body_len) = self_contained_body_len {
                    core::ptr::copy_nonoverlapping(target as *const u8, tramp as *mut u8, body_len);
                } else {
                    let resume = target + expected.len();
                    let back = encode_ff25(resume);
                    core::ptr::copy_nonoverlapping(
                        expected.as_ptr(),
                        tramp as *mut u8,
                        expected.len(),
                    );
                    core::ptr::copy_nonoverlapping(
                        back.as_ptr(),
                        (tramp + expected.len()) as *mut u8,
                        back.len(),
                    );
                }
                let mut old_p = 0u32;
                if (api.virtual_protect)(
                    tramp as *const c_void,
                    PAGE_LEN,
                    PAGE_EXECUTE_READ,
                    &mut old_p,
                ) == 0
                {
                    return Err(String::from("VirtualProtect(RX) trampoline failed"));
                }
                (api.flush_instruction_cache)(
                    (api.get_current_process)(),
                    tramp as *const c_void,
                    128,
                );

                orig_out.store(tramp, Ordering::Release);

                let entry = encode_ff25(replacement);
                let mut old_t = 0u32;
                if (api.virtual_protect)(
                    target as *const c_void,
                    expected.len(),
                    PAGE_EXECUTE_READWRITE,
                    &mut old_t,
                ) == 0
                {
                    return Err(format!("VirtualProtect(RWX) at {rva:#x} failed"));
                }
                let dst = core::slice::from_raw_parts_mut(target as *mut u8, expected.len());
                dst[..14].copy_from_slice(&entry);
                dst[14..].fill(0x90);
                let mut unused = 0u32;
                (api.virtual_protect)(target as *const c_void, expected.len(), old_t, &mut unused);
                (api.flush_instruction_cache)(
                    (api.get_current_process)(),
                    target as *const c_void,
                    expected.len(),
                );

                undo.target.store(target, Ordering::Relaxed);
                undo.prev_u64.store(replacement as u64, Ordering::Relaxed);
                undo.mode.store(1, Ordering::Release);
                Ok("fresh-ff25")
            }
            EntryKind::ChainedFf25(prev_dest) => {
                orig_out.store(prev_dest, Ordering::Release);
                let mut old_t = 0u32;
                if (api.virtual_protect)(
                    (target + 6) as *const c_void,
                    8,
                    PAGE_EXECUTE_READWRITE,
                    &mut old_t,
                ) == 0
                {
                    return Err(format!("VirtualProtect(RWX chain-ff25) at {rva:#x} failed"));
                }
                core::ptr::copy_nonoverlapping(
                    (replacement as u64).to_le_bytes().as_ptr(),
                    (target + 6) as *mut u8,
                    8,
                );
                let mut unused = 0u32;
                (api.virtual_protect)((target + 6) as *const c_void, 8, old_t, &mut unused);
                (api.flush_instruction_cache)(
                    (api.get_current_process)(),
                    target as *const c_void,
                    14,
                );

                undo.target.store(target, Ordering::Relaxed);
                undo.prev_u64.store(prev_dest as u64, Ordering::Relaxed);
                undo.mode.store(2, Ordering::Release);
                Ok("chained-ff25")
            }
            EntryKind::ChainedE9 {
                dest: prev_dest,
                rel32: prev_rel,
            } => {
                let relay = alloc_near_page(target)?;
                let stub = encode_ff25(replacement);
                let (new_e9, new_rel) = encode_e9(target, relay)
                    .ok_or_else(|| String::from("relay out of rel32 range"))?;
                core::ptr::copy_nonoverlapping(stub.as_ptr(), relay as *mut u8, stub.len());
                let mut old_p = 0u32;
                if (api.virtual_protect)(
                    relay as *const c_void,
                    PAGE_LEN,
                    PAGE_EXECUTE_READ,
                    &mut old_p,
                ) == 0
                {
                    return Err(String::from("VirtualProtect(RX) relay failed"));
                }
                (api.flush_instruction_cache)(
                    (api.get_current_process)(),
                    relay as *const c_void,
                    32,
                );

                orig_out.store(prev_dest, Ordering::Release);
                let mut old_t = 0u32;
                if (api.virtual_protect)(
                    target as *const c_void,
                    5,
                    PAGE_EXECUTE_READWRITE,
                    &mut old_t,
                ) == 0
                {
                    return Err(format!("VirtualProtect(RWX chain-e9) at {rva:#x} failed"));
                }
                core::ptr::copy_nonoverlapping(new_e9[1..5].as_ptr(), (target + 1) as *mut u8, 4);
                let mut unused = 0u32;
                (api.virtual_protect)(target as *const c_void, 5, old_t, &mut unused);
                (api.flush_instruction_cache)(
                    (api.get_current_process)(),
                    target as *const c_void,
                    5,
                );

                undo.target.store(target, Ordering::Relaxed);
                undo.our_rel32.store(new_rel as u32, Ordering::Relaxed);
                undo.prev_rel32.store(prev_rel as u32, Ordering::Relaxed);
                undo.mode.store(3, Ordering::Release);
                Ok("chained-e9")
            }
            EntryKind::Mismatch => Err(format!(
                "prologue mismatch at {rva:#x} ({:02X?})",
                &cur[..8]
            )),
        }
    }

    unsafe fn restore_slot(
        undo: &UndoSlot,
        expected_prologue: &[u8],
        replacement: usize,
    ) -> &'static str {
        let mode = undo.mode.swap(0, Ordering::AcqRel);
        if mode == 0 {
            return "not-installed";
        }
        let target = undo.target.load(Ordering::Relaxed);
        if target == 0 {
            return "no-target";
        }
        let Some(api) = win32::api() else {
            return "no-api";
        };
        let mut old_t = 0u32;
        let mut unused = 0u32;
        match mode {
            1 => {
                let cur = core::slice::from_raw_parts(target as *const u8, 14);
                let expected_live = encode_ff25(replacement);
                if cur != expected_live {
                    return "kept-chained-passthrough";
                }
                if (api.virtual_protect)(
                    target as *const c_void,
                    expected_prologue.len(),
                    PAGE_EXECUTE_READWRITE,
                    &mut old_t,
                ) == 0
                {
                    return "vp-failed";
                }
                core::ptr::copy_nonoverlapping(
                    expected_prologue.as_ptr(),
                    target as *mut u8,
                    expected_prologue.len(),
                );
                (api.virtual_protect)(
                    target as *const c_void,
                    expected_prologue.len(),
                    old_t,
                    &mut unused,
                );
                (api.flush_instruction_cache)(
                    (api.get_current_process)(),
                    target as *const c_void,
                    expected_prologue.len(),
                );
                "restored-stock"
            }
            2 => {
                let cur_ptr = core::ptr::read_unaligned((target + 6) as *const u64) as usize;
                if cur_ptr != replacement {
                    return "kept-chained-passthrough";
                }
                let prev = undo.prev_u64.load(Ordering::Relaxed);
                if (api.virtual_protect)(
                    (target + 6) as *const c_void,
                    8,
                    PAGE_EXECUTE_READWRITE,
                    &mut old_t,
                ) == 0
                {
                    return "vp-failed";
                }
                core::ptr::copy_nonoverlapping(
                    prev.to_le_bytes().as_ptr(),
                    (target + 6) as *mut u8,
                    8,
                );
                (api.virtual_protect)((target + 6) as *const c_void, 8, old_t, &mut unused);
                (api.flush_instruction_cache)(
                    (api.get_current_process)(),
                    target as *const c_void,
                    14,
                );
                "restored-prev-ff25"
            }
            3 => {
                let cur_rel = core::ptr::read_unaligned((target + 1) as *const u32);
                if cur_rel != undo.our_rel32.load(Ordering::Relaxed) {
                    return "kept-chained-passthrough";
                }
                let prev_rel = undo.prev_rel32.load(Ordering::Relaxed);
                if (api.virtual_protect)(
                    target as *const c_void,
                    5,
                    PAGE_EXECUTE_READWRITE,
                    &mut old_t,
                ) == 0
                {
                    return "vp-failed";
                }
                core::ptr::copy_nonoverlapping(
                    prev_rel.to_le_bytes().as_ptr(),
                    (target + 1) as *mut u8,
                    4,
                );
                (api.virtual_protect)(target as *const c_void, 5, old_t, &mut unused);
                (api.flush_instruction_cache)(
                    (api.get_current_process)(),
                    target as *const c_void,
                    5,
                );
                "restored-prev-e9"
            }
            _ => "unknown",
        }
    }

    pub fn install() -> HookStatusSummary {
        let mut summary = HookStatusSummary {
            installed_count: 0,
            total_hooks: 4,
            helpers_ok: false,
            can_spawn_mode: "skipped",
            spawn_res_mode: "skipped",
            dt8_mode: "skipped",
            trigger_mode: "skipped",
        };

        let base = game_base();
        let size = game_size();
        if base == 0 || size == 0 {
            viper::log!("police-response: native hooks skipped (game_base=0)");
            return summary;
        }

        // Verify all 4 helper RVAs before installing any hook.
        unsafe {
            let h_ped = verify_site(base, size, RVA_RESOLVE_PED_HANDLE, &EXPECTED_RESOLVE_PED_HANDLE);
            let h_inc = verify_site(
                base,
                size,
                RVA_RESOLVE_INCIDENT_HANDLE,
                &EXPECTED_RESOLVE_INCIDENT_HANDLE,
            );
            let h_slot = verify_site(
                base,
                size,
                RVA_GET_WANTED_INCIDENT_SLOT,
                &EXPECTED_GET_WANTED_INCIDENT_SLOT,
            );
            let h_fac = verify_site(
                base,
                size,
                RVA_GET_PED_FACTION_COMP,
                &EXPECTED_GET_PED_FACTION_COMP,
            );

            if let Some(a) = h_ped {
                HELPER_RESOLVE_PED.store(a, Ordering::Release);
            }
            if let Some(a) = h_inc {
                HELPER_RESOLVE_INCIDENT.store(a, Ordering::Release);
            }
            if let Some(a) = h_slot {
                HELPER_GET_WANTED_SLOT.store(a, Ordering::Release);
            }
            if let Some(a) = h_fac {
                HELPER_GET_PED_FACTION.store(a, Ordering::Release);
            }

            if h_ped.is_none() || h_inc.is_none() {
                viper::log!(
                    "police-response: ERROR helper signature mismatch (ped={}, inc={}, slot={}, faction={}); refusing to install hooks",
                    h_ped.is_some(),
                    h_inc.is_some(),
                    h_slot.is_some(),
                    h_fac.is_some()
                );
                return summary;
            }
            summary.helpers_ok = true;
            HELPERS_VERIFIED.store(true, Ordering::Release);

            let mut mask = INSTALLED_MASK.load(Ordering::Acquire);

            if mask & 1 == 0 {
                match detour_or_chain(
                    base,
                    size,
                    RVA_CAN_SPAWN_NOW,
                    &EXPECTED_CAN_SPAWN_NOW,
                    None,
                    hook_can_spawn_now as *const () as usize,
                    &ORIG_CAN_SPAWN_NOW,
                    &UNDO_CAN_SPAWN,
                ) {
                    Ok(m) => {
                        mask |= 1;
                        summary.can_spawn_mode = m;
                    }
                    Err(e) => {
                        summary.can_spawn_mode = "failed";
                        viper::log!("police-response: hook CanSpawnNow failed: {e}");
                    }
                }
            } else {
                summary.can_spawn_mode = "already-installed";
            }

            if mask & 2 == 0 {
                match detour_or_chain(
                    base,
                    size,
                    RVA_SPAWN_NEW_RESOURCES,
                    &EXPECTED_SPAWN_NEW_RESOURCES,
                    None,
                    hook_spawn_new_resources as *const () as usize,
                    &ORIG_SPAWN_NEW_RESOURCES,
                    &UNDO_SPAWN_RES,
                ) {
                    Ok(m) => {
                        mask |= 2;
                        summary.spawn_res_mode = m;
                    }
                    Err(e) => {
                        summary.spawn_res_mode = "failed";
                        viper::log!("police-response: hook SpawnNewResources failed: {e}");
                    }
                }
            } else {
                summary.spawn_res_mode = "already-installed";
            }

            if mask & 4 == 0 {
                match detour_or_chain(
                    base,
                    size,
                    RVA_DT8_SPAWN_CRUISER,
                    &EXPECTED_DT8_SPAWN_CRUISER,
                    None,
                    hook_dt8_spawn_cruiser as *const () as usize,
                    &ORIG_DT8_SPAWN_CRUISER,
                    &UNDO_DT8,
                ) {
                    Ok(m) => {
                        mask |= 4;
                        summary.dt8_mode = m;
                    }
                    Err(e) => {
                        summary.dt8_mode = "failed";
                        viper::log!("police-response: hook Dt8SpawnCruiser failed: {e}");
                    }
                }
            } else {
                summary.dt8_mode = "already-installed";
            }

            if mask & 8 == 0 {
                match detour_or_chain(
                    base,
                    size,
                    RVA_INCIDENT_TRIGGER_DISPATCH,
                    &EXPECTED_TRIGGER_DISPATCH_ENTRY,
                    Some(TRIGGER_DISPATCH_BODY_LEN),
                    hook_incident_trigger_dispatch as *const () as usize,
                    &ORIG_TRIGGER_DISPATCH,
                    &UNDO_TRIGGER,
                ) {
                    Ok(m) => {
                        mask |= 8;
                        summary.trigger_mode = m;
                    }
                    Err(e) => {
                        summary.trigger_mode = "failed";
                        viper::log!("police-response: hook Incident_TriggerDispatch failed: {e}");
                    }
                }
            } else {
                summary.trigger_mode = "already-installed";
            }

            INSTALLED_MASK.store(mask, Ordering::Release);
            summary.installed_count = mask.count_ones() as u8;
            if summary.installed_count > 0 {
                HOOK_ACTIVE.store(true, Ordering::Release);
            }

            viper::log!(
                "police-response: native hooks {}/{} installed (CanSpawnNow={}, SpawnRes={}, Dt8Cruiser={}, TriggerDispatch={}, slot_helper={}, faction_helper={})",
                summary.installed_count,
                summary.total_hooks,
                summary.can_spawn_mode,
                summary.spawn_res_mode,
                summary.dt8_mode,
                summary.trigger_mode,
                h_slot.is_some(),
                h_fac.is_some()
            );
        }

        summary
    }

    pub fn uninstall() {
        GATE_MODE.store(NativeGateMode::Open as u8, Ordering::Release);
        HOOK_ACTIVE.store(false, Ordering::Release);

        unsafe {
            let r1 = restore_slot(
                &UNDO_CAN_SPAWN,
                &EXPECTED_CAN_SPAWN_NOW,
                hook_can_spawn_now as *const () as usize,
            );
            let r2 = restore_slot(
                &UNDO_SPAWN_RES,
                &EXPECTED_SPAWN_NEW_RESOURCES,
                hook_spawn_new_resources as *const () as usize,
            );
            let r3 = restore_slot(
                &UNDO_DT8,
                &EXPECTED_DT8_SPAWN_CRUISER,
                hook_dt8_spawn_cruiser as *const () as usize,
            );
            let r4 = restore_slot(
                &UNDO_TRIGGER,
                &EXPECTED_TRIGGER_DISPATCH_ENTRY,
                hook_incident_trigger_dispatch as *const () as usize,
            );
            INSTALLED_MASK.store(0, Ordering::Release);
            viper::log!(
                "police-response: native hooks unloaded (CanSpawnNow={r1}, SpawnRes={r2}, Dt8Cruiser={r3}, TriggerDispatch={r4})"
            );
        }
    }

    /// Scans all 3 `CWantedComp` incident slots (`0, 1, 2`) for the local player ped,
    /// returning `(incident_ptr, incident_id)` pairs (0 = empty slot).
    pub fn get_player_wanted_incidents(player_ped_addr: usize) -> [(usize, i32); 3] {
        let mut out = [(0usize, -1i32); 3];
        if player_ped_addr == 0 {
            return out;
        }
        let f_addr = HELPER_GET_WANTED_SLOT.load(Ordering::Acquire);
        if f_addr == 0 {
            return out;
        }
        unsafe {
            let entity_id =
                core::ptr::read_unaligned((player_ped_addr + PED_ENTITY_ID_OFF) as *const u32);
            if entity_id == 0 {
                return out;
            }
            let f: FnGetWantedIncidentSlot = core::mem::transmute(f_addr);
            for slot in 0..WANTED_INCIDENT_SLOTS {
                let inc = f(entity_id, slot, 0);
                if !inc.is_null() {
                    let inc_type =
                        core::ptr::read_unaligned(inc.add(INCIDENT_TYPE_OFF) as *const i32);
                    if inc_type == INCIDENT_TYPE_WANTED {
                        let id = core::ptr::read_unaligned(inc.add(INCIDENT_ID_OFF) as *const i32);
                        out[slot as usize] = (inc as usize, id);
                    }
                }
            }
        }
        out
    }

    /// Directly invokes the original `Incident_TriggerDispatch(inc, trigger)` trampoline,
    /// bypassing our own hold hook so we can cleanly clear bit 21 on hold start or re-trigger
    /// bit 21 on hold release / Vanilla passthrough.
    pub fn force_incident_trigger_dispatch(incident_ptr: usize, trigger: bool) -> bool {
        if incident_ptr == 0 {
            return false;
        }
        let orig = ORIG_TRIGGER_DISPATCH.load(Ordering::Acquire);
        if orig != 0 {
            unsafe {
                let f: FnTriggerDispatch = core::mem::transmute(orig);
                f(incident_ptr as *mut u8, u8::from(trigger));
            }
            return true;
        }
        // Fallback if TriggerDispatch hook wasn't installed: call verified game RVA directly.
        let base = game_base();
        if base == 0 || !HELPERS_VERIFIED.load(Ordering::Acquire) {
            return false;
        }
        unsafe {
            let f: FnTriggerDispatch =
                core::mem::transmute(base + RVA_INCIDENT_TRIGGER_DISPATCH as usize);
            f(incident_ptr as *mut u8, u8::from(trigger));
        }
        true
    }

    /// Checks GTA VI's native `CPedFactionComp + 0x3c` bit 0 (`IsLawEnforcementPed`),
    /// covering every police officer, deputy, trooper, and SWAT ped model.
    pub fn is_law_enforcement_ped(ped_addr: usize) -> bool {
        if ped_addr == 0 {
            return false;
        }
        let f_addr = HELPER_GET_PED_FACTION.load(Ordering::Acquire);
        if f_addr == 0 {
            return false;
        }
        unsafe {
            let entity_id =
                core::ptr::read_unaligned((ped_addr + PED_ENTITY_ID_OFF) as *const u32);
            if entity_id == 0 {
                return false;
            }
            let f: FnGetPedFactionComp = core::mem::transmute(f_addr);
            let comp = f(entity_id);
            if comp.is_null() {
                return false;
            }
            let flags = core::ptr::read_unaligned(comp.add(PED_FACTION_FLAGS_OFF));
            (flags & 1) != 0
        }
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
mod imp {
    use super::*;

    pub fn install() -> HookStatusSummary {
        HookStatusSummary {
            installed_count: 0,
            total_hooks: 4,
            helpers_ok: false,
            can_spawn_mode: "non-win64",
            spawn_res_mode: "non-win64",
            dt8_mode: "non-win64",
            trigger_mode: "non-win64",
        }
    }

    pub fn uninstall() {
        GATE_MODE.store(NativeGateMode::Open as u8, Ordering::Release);
    }

    pub fn get_player_wanted_incidents(_player_ped_addr: usize) -> [(usize, i32); 3] {
        [(0, -1); 3]
    }

    pub fn force_incident_trigger_dispatch(_incident_ptr: usize, _trigger: bool) -> bool {
        false
    }

    pub fn is_law_enforcement_ped(_ped_addr: usize) -> bool {
        false
    }
}

pub use imp::{
    force_incident_trigger_dispatch, get_player_wanted_incidents, install, is_law_enforcement_ped,
    uninstall,
};

// ---------------------------------------------------------------------------
// Host Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn police_dispatch_type_bitmask_matches_game_and_excludes_fire_and_ambulance() {
        // Invalid / out-of-range
        assert!(!is_police_dispatch_type(-1));
        assert!(!is_police_dispatch_type(0));
        assert!(!is_police_dispatch_type(14));
        assert!(!is_police_dispatch_type(99));

        // Fire (3) and Ambulance (5) MUST NEVER be gated
        assert!(!is_police_dispatch_type(3));
        assert!(!is_police_dispatch_type(5));

        // All 11 police dispatch types (1,2,4,6,7,8,9,10,11,12,13) MUST be gated
        let expected_police = [1, 2, 4, 6, 7, 8, 9, 10, 11, 12, 13];
        for dt in expected_police {
            assert!(is_police_dispatch_type(dt), "DT={dt} must be police");
        }
        assert_eq!(POLICE_DISPATCH_TYPE_MASK.count_ones(), 11);
    }

    #[test]
    fn entry_byte_classification_handles_fresh_chained_ff25_chained_e9_and_mismatch() {
        let target = 0x1406C_D920usize;

        // Fresh stock prologue
        assert_eq!(
            classify_entry_bytes(&EXPECTED_SPAWN_NEW_RESOURCES, &EXPECTED_SPAWN_NEW_RESOURCES, target),
            EntryKind::Fresh
        );

        // Chained FF 25
        let prev = 0x0000_7FF8_1234_5678usize;
        let mut ff25 = [0x90u8; 16];
        ff25[..14].copy_from_slice(&encode_ff25(prev));
        assert_eq!(
            classify_entry_bytes(&ff25, &EXPECTED_SPAWN_NEW_RESOURCES, target),
            EntryKind::ChainedFf25(prev)
        );

        // Chained E9 rel32
        let relay = target + 0x0100_0000;
        let (e9_bytes, rel) = encode_e9(target, relay).expect("in rel32 range");
        let mut buf = EXPECTED_SPAWN_NEW_RESOURCES;
        buf[..5].copy_from_slice(&e9_bytes);
        assert_eq!(
            classify_entry_bytes(&buf, &EXPECTED_SPAWN_NEW_RESOURCES, target),
            EntryKind::ChainedE9 {
                dest: relay,
                rel32: rel,
            }
        );

        // Mismatch
        let bad = [0xCCu8; 16];
        assert_eq!(
            classify_entry_bytes(&bad, &EXPECTED_SPAWN_NEW_RESOURCES, target),
            EntryKind::Mismatch
        );
    }

    #[test]
    fn gate_mode_roundtrips_and_blocking_semantics() {
        assert_eq!(NativeGateMode::from_u8(0), NativeGateMode::Open);
        assert_eq!(NativeGateMode::from_u8(1), NativeGateMode::Armed);
        assert_eq!(NativeGateMode::from_u8(2), NativeGateMode::Holding);
        assert_eq!(NativeGateMode::from_u8(255), NativeGateMode::Open);

        assert!(!NativeGateMode::Open.blocks_dispatch());
        assert!(NativeGateMode::Armed.blocks_dispatch());
        assert!(NativeGateMode::Holding.blocks_dispatch());
    }

    #[test]
    fn verified_rvas_and_prologues_meet_minimum_detour_length() {
        assert_eq!(RVA_CAN_SPAWN_NOW, 0x006C_D7F0);
        assert_eq!(RVA_SPAWN_NEW_RESOURCES, 0x006C_D920);
        assert_eq!(RVA_DT8_SPAWN_CRUISER, 0x02F3_2CB0);
        assert_eq!(RVA_INCIDENT_TRIGGER_DISPATCH, 0x0595_D420);
        assert!(EXPECTED_CAN_SPAWN_NOW.len() >= 14);
        assert!(EXPECTED_SPAWN_NEW_RESOURCES.len() >= 14);
        assert!(EXPECTED_DT8_SPAWN_CRUISER.len() >= 14);
        assert!(EXPECTED_TRIGGER_DISPATCH_ENTRY.len() >= 14);
        assert_eq!(TRIGGER_DISPATCH_BODY_LEN, 53);
    }
}
