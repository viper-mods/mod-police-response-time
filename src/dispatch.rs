//! Pure crime classification, preset/config management, and police dispatch state machine.
//!
//! Kept free of direct game FFI calls so every rule and state transition can be exhaustively
//! unit-tested on the host (`cargo test --lib --target aarch64-apple-darwin`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::native_hooks::NativeGateMode;

// ---------------------------------------------------------------------------
// Verified GTA VI (1.0.2.1) Law / Incident / Relationship script command hashes
// ---------------------------------------------------------------------------
//
// NOTE: `g_LawFlags` (`0x14A1E8940`) bits 5 & 6 (`0xD41C_3E86_7A5D_4652` and
// `0x17F3_890A_33BB_0E1C`) ONLY gate Fire (`CFireIncident`) and Ambulance
// (`CInjuryIncident`), NOT police dispatch. Police dispatch gating is enforced
// directly by the 4 native RAGE9 hooks in `crate::native_hooks`.

/// `(ScriptHandle player_ped, u32 region_0, bool include_inactive) -> i32`
/// Returns the active wanted incident ID in `CIncidentPool` (`-1` if none).
pub const CMD_GET_PLAYER_WANTED_INCIDENT_ID: u64 = 0xC608_3B9E_AAA4_6238;

/// `(i32 incident_id, bool hold) -> ()` — sets/clears bit 32 (`0x1_0000_0000`) of
/// `[incident + 0xb240]`, holding `Incident_TriggerDispatch` until stage 3.
pub const CMD_HOLD_INCIDENT_DISPATCH_UNTIL_STAGE_3: u64 = 0xC2F0_F59F_0FE3_4DE2;

/// `(i32 incident_id) -> ()` — promotes the incident to stage 3 and invokes
/// `Incident_TriggerDispatch(incident, 1)` immediately.
pub const CMD_TRIGGER_INCIDENT_IMMEDIATE_RESPONSE: u64 = 0xD832_48EA_117A_958C;

/// `(ScriptHandle ped_a, ScriptHandle ped_b) -> i32` — relationship group status (`5 == Hate`).
pub const CMD_GET_RELATIONSHIP_BETWEEN_PEDS: u64 = 0xF150_8EDE_145A_52C5;

/// Relationship return value meaning active hostility (`Hate`).
pub const RELATIONSHIP_HATE: i32 = 5;

/// Maximum custom response delay in seconds (10 minutes).
pub const MAX_DELAY_SECS: u32 = 600;

/// How long to wait for a freshly-created wanted incident ID before giving up on instant trigger.
pub const INSTANT_WAIT_TIMEOUT_MS: u64 = 3_000;

// ---------------------------------------------------------------------------
// Game Clock
// ---------------------------------------------------------------------------

/// The mod's clock: milliseconds of game time, built from `GET_GAME_TIMER` samples.
///
/// Every deadline (countdown, theft and explosion windows) is a time on this clock, and the
/// countdown is always `deadline - now`. Nothing counts ticks: mod ticks come in irregularly
/// (about 1 to 8 a second), so only the time that has passed is used. `GET_GAME_TIMER` stands
/// still while the game is paused, so the countdown pauses with it. The raw timer is 32 bits; the
/// clock adds up the differences between samples, so it never wraps, and a timer that goes back
/// (a save loaded) adds nothing instead of a huge jump.
#[derive(Clone, Copy, Debug, Default)]
pub struct GameClock {
    last_raw: Option<u32>,
    now_ms: u64,
}

impl GameClock {
    /// Feeds one `GET_GAME_TIMER` reading; returns the clock's time.
    pub fn update(&mut self, raw: u32) -> u64 {
        match self.last_raw {
            None => {
                // Start at the raw value (never 0, which the windows treat as "never").
                self.now_ms = u64::from(raw).max(1);
            }
            Some(last) => {
                let delta = raw.wrapping_sub(last);
                if delta < 0x8000_0000 {
                    self.now_ms += u64::from(delta);
                }
            }
        }
        self.last_raw = Some(raw);
        self.now_ms
    }

    /// The time at the last reading.
    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    /// The last raw `GET_GAME_TIMER` reading (for the log).
    pub fn raw(&self) -> u32 {
        self.last_raw.unwrap_or(0)
    }
}

/// Verified GTA VI law-enforcement ped model hashes (officers, deputies, SWAT).
pub const LEO_PED_MODELS: &[u64] = &[
    0x38F7_2C47_5916_5F35, // s_m_m_dirtycops_00
    0xA818_DEF9_0575_E389,
    0x1790_F600_F07B_321B,
    0xA562_4D7F_943B_F2D0,
    0xE309_3586_4A8F_DB5A, // s_m_x_aa_armoredswat_00
    0x7836_2824_84C6_4B0B,
    0xEE73_56B2_4682_FB94,
    0x578E_3969_C3F1_BC3A,
    0x397A_DC12_AC14_EEE3,
    0x7C16_0984_8CA4_9D85,
    0x12CD_96FF_8452_592A,
];

/// Verified GTA VI gang member ped model hashes.
pub const GANG_PED_MODELS: &[u64] = &[
    0xB71C_A950_F8EA_DFE5, // g_m_m_polillanegra_00
    0x99AA_B817_C549_B47E,
    0x724A_BB11_BF7F_968F, // g_m_m_cashcity_00
    0xC678_1EFA_67D2_DAE7, // g_m_m_kingfishers_00
    0xF409_F72C_EE49_EDE6, // g_m_m_finalchapter_00
    0xBC9F_F63E_CE77_DB3C, // g_m_m_koltandassoc_00
];

pub fn is_known_leo_model(hash: u64) -> bool {
    LEO_PED_MODELS.contains(&hash)
}

pub fn is_known_gang_model(hash: u64) -> bool {
    GANG_PED_MODELS.contains(&hash)
}

// ---------------------------------------------------------------------------
// Crime Categories
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CrimeCategory {
    PettyCrime,
    CommonStores,
    JewelryPawn,
    GrandTheftAuto,
    GangSpots,
    HigherEndHeist,
}

impl CrimeCategory {
    pub const ALL: [CrimeCategory; 6] = [
        CrimeCategory::PettyCrime,
        CrimeCategory::CommonStores,
        CrimeCategory::JewelryPawn,
        CrimeCategory::GrandTheftAuto,
        CrimeCategory::GangSpots,
        CrimeCategory::HigherEndHeist,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            CrimeCategory::PettyCrime => "petty_crime",
            CrimeCategory::CommonStores => "common_stores",
            CrimeCategory::JewelryPawn => "jewelry_pawn",
            CrimeCategory::GrandTheftAuto => "grand_theft_auto",
            CrimeCategory::GangSpots => "gang_spots",
            CrimeCategory::HigherEndHeist => "higher_end_heists",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            CrimeCategory::PettyCrime => "Petty Crime",
            CrimeCategory::CommonStores => "Common Stores",
            CrimeCategory::JewelryPawn => "Jewelry / Pawn Shops",
            CrimeCategory::GrandTheftAuto => "Grand Theft Auto",
            CrimeCategory::GangSpots => "Gang Spots",
            CrimeCategory::HigherEndHeist => "Higher-End Heists",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            CrimeCategory::PettyCrime => "Assault, disturbing the peace, and minor 1-2 star street crimes.",
            CrimeCategory::CommonStores => "Convenience stores, gas stations, restaurants, and retail interiors.",
            CrimeCategory::JewelryPawn => "Jewelry stores, pawn shops, and 3-star high-value interior robberies.",
            CrimeCategory::GrandTheftAuto => "Carjacking and vehicle theft.",
            CrimeCategory::GangSpots => "Gang neighborhoods and shootouts near hostile gang members.",
            CrimeCategory::HigherEndHeist => "Banks, armored trucks, explosives, and 4-6 star major heists.",
        }
    }

    /// Severity priority used when deciding whether an ongoing hold should reclassify.
    pub const fn priority(self) -> u8 {
        match self {
            CrimeCategory::PettyCrime => 1,
            CrimeCategory::GrandTheftAuto => 2,
            CrimeCategory::GangSpots => 3,
            CrimeCategory::CommonStores => 4,
            CrimeCategory::JewelryPawn => 5,
            CrimeCategory::HigherEndHeist => 6,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            CrimeCategory::PettyCrime => 0,
            CrimeCategory::CommonStores => 1,
            CrimeCategory::JewelryPawn => 2,
            CrimeCategory::GrandTheftAuto => 3,
            CrimeCategory::GangSpots => 4,
            CrimeCategory::HigherEndHeist => 5,
        }
    }

    pub fn parse_key(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "petty_crime" | "petty" => Some(CrimeCategory::PettyCrime),
            "common_stores" | "store" | "stores" => Some(CrimeCategory::CommonStores),
            "jewelry_pawn" | "jewelry" | "pawn" => Some(CrimeCategory::JewelryPawn),
            "grand_theft_auto" | "gta" | "vehicle_theft" => Some(CrimeCategory::GrandTheftAuto),
            "gang_spots" | "gang" | "gangs" => Some(CrimeCategory::GangSpots),
            "higher_end_heists" | "heist" | "heists" => Some(CrimeCategory::HigherEndHeist),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Response Setting & Presets
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseSetting {
    /// Leave GTA VI's native dispatch timing untouched.
    Vanilla,
    /// `0` = trigger immediate dispatch; `> 0` = hold dispatch for this many seconds.
    Seconds(u32),
}

pub const STEP_OPTIONS: &[ResponseSetting] = &[
    ResponseSetting::Seconds(0),
    ResponseSetting::Seconds(5),
    ResponseSetting::Seconds(10),
    ResponseSetting::Seconds(15),
    ResponseSetting::Seconds(20),
    ResponseSetting::Seconds(25),
    ResponseSetting::Seconds(30),
    ResponseSetting::Seconds(45),
    ResponseSetting::Seconds(60),
    ResponseSetting::Seconds(90),
    ResponseSetting::Seconds(120),
    ResponseSetting::Seconds(180),
    ResponseSetting::Seconds(240),
    ResponseSetting::Seconds(300),
    ResponseSetting::Vanilla,
];

impl ResponseSetting {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim().to_ascii_lowercase();
        if s.is_empty() {
            return None;
        }
        if matches!(s.as_str(), "vanilla" | "off" | "default" | "none") {
            return Some(ResponseSetting::Vanilla);
        }
        if s == "instant" {
            return Some(ResponseSetting::Seconds(0));
        }
        let digits = s.strip_suffix('s').unwrap_or(&s).trim();
        let secs: u32 = digits.parse().ok()?;
        Some(ResponseSetting::Seconds(secs.min(MAX_DELAY_SECS)))
    }

    pub fn to_config_value(self) -> String {
        match self {
            ResponseSetting::Vanilla => String::from("vanilla"),
            ResponseSetting::Seconds(s) => format!("{}", s.min(MAX_DELAY_SECS)),
        }
    }

    pub fn display_label(self) -> String {
        match self {
            ResponseSetting::Vanilla => String::from("Vanilla"),
            ResponseSetting::Seconds(0) => String::from("Instant (0s)"),
            ResponseSetting::Seconds(s) => format!("{s}s"),
        }
    }

    /// Steps forward through `STEP_OPTIONS`, snapping custom values to the next higher step.
    pub fn next_step(self) -> Self {
        match self {
            ResponseSetting::Vanilla => STEP_OPTIONS[0],
            ResponseSetting::Seconds(s) => {
                for opt in STEP_OPTIONS {
                    if let ResponseSetting::Seconds(v) = *opt {
                        if v > s {
                            return *opt;
                        }
                    }
                }
                ResponseSetting::Vanilla
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Realistic,
    Slow,
    Fast,
    Instant,
    Vanilla,
}

impl Preset {
    pub const ALL: [Preset; 5] = [
        Preset::Realistic,
        Preset::Slow,
        Preset::Fast,
        Preset::Instant,
        Preset::Vanilla,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Preset::Realistic => "Realistic",
            Preset::Slow => "Slow / Rural",
            Preset::Fast => "Fast / High Security",
            Preset::Instant => "Instant (0s)",
            Preset::Vanilla => "Vanilla",
        }
    }

    pub const fn delays(self) -> [ResponseSetting; 6] {
        use ResponseSetting::{Seconds as S, Vanilla as V};
        // Order: PettyCrime, CommonStores, JewelryPawn, GrandTheftAuto, GangSpots, HigherEndHeist
        match self {
            Preset::Realistic => [S(45), S(30), S(20), S(35), S(75), S(15)],
            Preset::Slow => [S(120), S(90), S(60), S(90), S(180), S(45)],
            Preset::Fast => [S(15), S(10), S(5), S(10), S(25), S(0)],
            Preset::Instant => [S(0), S(0), S(0), S(0), S(0), S(0)],
            Preset::Vanilla => [V, V, V, V, V, V],
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Preset::Realistic => Preset::Slow,
            Preset::Slow => Preset::Fast,
            Preset::Fast => Preset::Instant,
            Preset::Instant => Preset::Vanilla,
            Preset::Vanilla => Preset::Realistic,
        }
    }
}

// ---------------------------------------------------------------------------
// Mod Configuration & Interior Tags
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteriorTag {
    CommonStore,
    JewelryPawn,
    HigherEndHeist,
}

impl InteriorTag {
    pub const fn category(self) -> CrimeCategory {
        match self {
            InteriorTag::CommonStore => CrimeCategory::CommonStores,
            InteriorTag::JewelryPawn => CrimeCategory::JewelryPawn,
            InteriorTag::HigherEndHeist => CrimeCategory::HigherEndHeist,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            InteriorTag::CommonStore => "store",
            InteriorTag::JewelryPawn => "jewelry",
            InteriorTag::HigherEndHeist => "heist",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            InteriorTag::CommonStore => "Common Store",
            InteriorTag::JewelryPawn => "Jewelry / Pawn Shop",
            InteriorTag::HigherEndHeist => "Higher-End Heist",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "store" | "common_stores" => Some(InteriorTag::CommonStore),
            "jewelry" | "pawn" | "jewelry_pawn" => Some(InteriorTag::JewelryPawn),
            "heist" | "bank" | "higher_end_heists" => Some(InteriorTag::HigherEndHeist),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub enabled: bool,
    pub delays: [ResponseSetting; 6],
    pub hud_countdown: bool,
    pub break_on_cop_sight: bool,
    pub force_immediate_on_expire: bool,
    pub manual_override: Option<CrimeCategory>,
    pub tagged_interiors: Vec<(u64, InteriorTag)>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            delays: Preset::Realistic.delays(),
            hud_countdown: true,
            break_on_cop_sight: true,
            force_immediate_on_expire: true,
            manual_override: None,
            tagged_interiors: Vec::new(),
        }
    }
}

impl Config {
    pub fn delay_for(&self, cat: CrimeCategory) -> ResponseSetting {
        self.delays[cat.index()]
    }

    pub fn set_delay(&mut self, cat: CrimeCategory, val: ResponseSetting) {
        self.delays[cat.index()] = val;
    }

    pub fn apply_preset(&mut self, preset: Preset) {
        self.delays = preset.delays();
    }

    pub fn matching_preset(&self) -> Option<Preset> {
        for p in Preset::ALL {
            if self.delays == p.delays() {
                return Some(p);
            }
        }
        None
    }

    pub fn preset_label(&self) -> &'static str {
        self.matching_preset().map_or("Custom", Preset::label)
    }

    /// Returns `true` when the mod is enabled and at least one reachable crime category
    /// configures a non-zero dispatch delay (`Seconds(s)` where `s > 0`), meaning the
    /// native hooks should stay `Armed` while idle to catch Frame-0 dispatch with zero race.
    pub fn has_any_active_delay(&self) -> bool {
        if !self.enabled {
            return false;
        }
        if let Some(manual) = self.manual_override {
            return matches!(self.delay_for(manual), ResponseSetting::Seconds(s) if s > 0);
        }
        self.delays
            .iter()
            .any(|d| matches!(d, ResponseSetting::Seconds(s) if *s > 0))
    }

    pub fn interior_tag(&self, name_hash: u64) -> Option<InteriorTag> {
        self.tagged_interiors
            .iter()
            .find(|(h, _)| *h == name_hash)
            .map(|(_, t)| *t)
    }

    pub fn set_interior_tag(&mut self, name_hash: u64, tag: InteriorTag) {
        if let Some((_, existing)) = self.tagged_interiors.iter_mut().find(|(h, _)| *h == name_hash) {
            *existing = tag;
        } else {
            self.tagged_interiors.push((name_hash, tag));
        }
    }

    pub fn clear_interior_tag(&mut self, name_hash: u64) -> bool {
        let before = self.tagged_interiors.len();
        self.tagged_interiors.retain(|(h, _)| *h != name_hash);
        self.tagged_interiors.len() != before
    }

    pub fn serialize_tagged_interiors(&self) -> String {
        let mut out = String::new();
        for (idx, (hash, tag)) in self.tagged_interiors.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str(&format!("{hash:#018x}={}", tag.code()));
        }
        out
    }

    pub fn parse_tagged_interiors(raw: &str) -> Vec<(u64, InteriorTag)> {
        let mut out = Vec::new();
        for entry in raw.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let Some((h_str, tag_str)) = entry.split_once('=') else { continue };
            let h_clean = h_str.trim();
            let parsed_hash = if let Some(hex) = h_clean.strip_prefix("0x").or_else(|| h_clean.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).ok()
            } else {
                h_clean.parse::<u64>().ok()
            };
            if let (Some(h), Some(tag)) = (parsed_hash, InteriorTag::parse(tag_str)) {
                if !out.iter().any(|(eh, _)| *eh == h) {
                    out.push((h, tag));
                }
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Crime Classifier
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CrimeSignals {
    pub wanted_level: u32,
    pub in_interior: bool,
    pub interior_name_hash: Option<u64>,
    pub stole_vehicle_recently: bool,
    pub nearby_hostile_gang_count: u32,
    pub recent_explosion: bool,
    pub near_armored_vehicle: bool,
    pub nearby_leo_engaging: bool,
    /// `true` when a native dispatch hook intercepted a live police dispatch attempt for the
    /// local player's `CWantedIncident` (handles Frame-0 / witness dispatch before stars update).
    pub dispatch_intercepted: bool,
}

/// Classifies an active crime into one of Prince Sora's 6 categories.
///
/// Priority (highest -> lowest):
/// 1. Manual override (if set by user in menu)
/// 2. Higher-End Heists (wanted >= 4, recent explosion, armored heist truck nearby, or tagged Heist interior)
/// 3. Jewelry Stores / Pawn Shops (tagged Jewelry/Pawn interior, or 3-star interior crime)
/// 4. Common Stores (tagged Common Store interior, or 1-2 star interior crime)
/// 5. Grand Theft Auto (player stole/entered a new vehicle recently)
/// 6. Gang Spots (>= 2 nearby hostile/gang peds)
/// 7. Petty Crime (default street crime)
pub fn classify_crime(signals: &CrimeSignals, cfg: &Config) -> CrimeCategory {
    if let Some(manual) = cfg.manual_override {
        return manual;
    }

    let tagged = signals
        .interior_name_hash
        .and_then(|h| cfg.interior_tag(h));

    // 1. Higher-End Heists
    if signals.wanted_level >= 4
        || signals.recent_explosion
        || signals.near_armored_vehicle
        || tagged == Some(InteriorTag::HigherEndHeist)
    {
        return CrimeCategory::HigherEndHeist;
    }

    // 2. Jewelry Stores / Pawn Shops
    if tagged == Some(InteriorTag::JewelryPawn)
        || (signals.in_interior && signals.wanted_level == 3)
    {
        return CrimeCategory::JewelryPawn;
    }

    // 3. Common Stores
    if tagged == Some(InteriorTag::CommonStore) || signals.in_interior {
        return CrimeCategory::CommonStores;
    }

    // 4. Grand Theft Auto
    if signals.stole_vehicle_recently {
        return CrimeCategory::GrandTheftAuto;
    }

    // 5. Gang Spots
    if signals.nearby_hostile_gang_count >= 2 {
        return CrimeCategory::GangSpots;
    }

    // 6. Petty Crime
    CrimeCategory::PettyCrime
}

// ---------------------------------------------------------------------------
// Dispatch State Machine
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseReason {
    TimerExpired,
    InstantConfigured,
    OfficerOnScene,
    EscalationExpired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControllerPhase {
    Idle,
    VanillaPassthrough {
        category: CrimeCategory,
    },
    PendingInstant {
        category: CrimeCategory,
        started_ms: u64,
    },
    Holding {
        category: CrimeCategory,
        started_ms: u64,
        target_delay_ms: u64,
        held_incident_id: Option<i32>,
    },
    Dispatched {
        category: CrimeCategory,
        dispatched_ms: u64,
        reason: ReleaseReason,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DispatchNotice {
    HoldingStarted {
        category: CrimeCategory,
        delay_secs: u32,
    },
    Escalated {
        from: CrimeCategory,
        to: CrimeCategory,
        remaining_secs: u32,
    },
    Dispatched {
        category: CrimeCategory,
        reason: ReleaseReason,
    },
    ClearHud,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DispatchActions {
    /// Set native police dispatch gates (`true` = hold, `false` = release).
    pub set_dispatch_blocked: Option<bool>,
    /// Replay `Incident_TriggerDispatch(inc, true)` on active player incidents in case
    /// our `Armed` or `Holding` hook suppressed an earlier synchronous trigger.
    pub replay_suppressed_trigger: bool,
    /// Set/clear per-incident stage-3 hold (`(incident_id, hold)`).
    pub hold_incident: Option<(i32, bool)>,
    /// Fire immediate dispatch response on this incident ID.
    pub trigger_immediate: Option<i32>,
    /// Optional notification/HUD transition event.
    pub notice: Option<DispatchNotice>,
}

pub struct DispatchController {
    phase: ControllerPhase,
    gates_blocked: bool,
    held_incident_id: Option<i32>,
}

impl Default for DispatchController {
    fn default() -> Self {
        Self::new()
    }
}

impl DispatchController {
    pub fn new() -> Self {
        Self {
            phase: ControllerPhase::Idle,
            gates_blocked: false,
            held_incident_id: None,
        }
    }

    pub fn phase(&self) -> ControllerPhase {
        self.phase
    }

    pub fn gates_blocked(&self) -> bool {
        self.gates_blocked
    }

    /// Computes the exact native hook gate mode for the current controller phase & config.
    pub fn desired_gate_mode(&self, cfg: &Config) -> NativeGateMode {
        if !cfg.enabled {
            return NativeGateMode::Open;
        }
        match self.phase {
            ControllerPhase::Idle => {
                if cfg.has_any_active_delay() {
                    NativeGateMode::Armed
                } else {
                    NativeGateMode::Open
                }
            }
            ControllerPhase::Holding { .. } => NativeGateMode::Holding,
            ControllerPhase::VanillaPassthrough { .. }
            | ControllerPhase::PendingInstant { .. }
            | ControllerPhase::Dispatched { .. } => NativeGateMode::Open,
        }
    }

    pub fn remaining_secs(&self, now_ms: u64) -> Option<u32> {
        match self.phase {
            ControllerPhase::Holding {
                started_ms,
                target_delay_ms,
                ..
            } => {
                let elapsed = now_ms.saturating_sub(started_ms);
                let rem_ms = target_delay_ms.saturating_sub(elapsed);
                Some(((rem_ms + 999) / 1000) as u32)
            }
            _ => None,
        }
    }

    pub fn active_category(&self) -> Option<CrimeCategory> {
        match self.phase {
            ControllerPhase::Idle => None,
            ControllerPhase::VanillaPassthrough { category }
            | ControllerPhase::PendingInstant { category, .. }
            | ControllerPhase::Holding { category, .. }
            | ControllerPhase::Dispatched { category, .. } => Some(category),
        }
    }

    /// Unconditionally releases all dispatch holds (call on disable, wanted==0, or `on_unload`).
    pub fn release_all(&mut self) -> DispatchActions {
        let mut act = DispatchActions::default();
        if self.gates_blocked {
            self.gates_blocked = false;
            act.set_dispatch_blocked = Some(false);
            act.replay_suppressed_trigger = true;
        }
        if let Some(id) = self.held_incident_id.take() {
            act.hold_incident = Some((id, false));
        }
        if !matches!(self.phase, ControllerPhase::Idle) {
            act.notice = Some(DispatchNotice::ClearHud);
        }
        self.phase = ControllerPhase::Idle;
        act
    }

    /// Advances the dispatch controller by one tick.
    pub fn step(
        &mut self,
        now_ms: u64,
        signals: &CrimeSignals,
        incident_id: Option<i32>,
        cfg: &Config,
    ) -> DispatchActions {
        let crime_active = signals.wanted_level > 0 || signals.dispatch_intercepted;
        // Master toggle off or no active wanted crime -> always release everything cleanly.
        if !cfg.enabled || !crime_active {
            return self.release_all();
        }

        let detected = classify_crime(signals, cfg);
        let setting = cfg.delay_for(detected);

        match self.phase {
            ControllerPhase::Idle => self.begin_incident(now_ms, detected, setting, incident_id, signals, cfg),

            ControllerPhase::VanillaPassthrough { category } => {
                // If user changed config or crime escalated to a configured category, start handling it.
                if detected != category && detected.priority() > category.priority() {
                    return self.begin_incident(now_ms, detected, setting, incident_id, signals, cfg);
                }
                if !matches!(setting, ResponseSetting::Vanilla) && cfg.delay_for(category) != ResponseSetting::Vanilla {
                    return self.begin_incident(now_ms, category, cfg.delay_for(category), incident_id, signals, cfg);
                }
                DispatchActions::default()
            }

            ControllerPhase::PendingInstant { category, started_ms } => {
                if let Some(id) = incident_id {
                    self.phase = ControllerPhase::Dispatched {
                        category,
                        dispatched_ms: now_ms,
                        reason: ReleaseReason::InstantConfigured,
                    };
                    return DispatchActions {
                        set_dispatch_blocked: if self.gates_blocked {
                            self.gates_blocked = false;
                            Some(false)
                        } else {
                            None
                        },
                        replay_suppressed_trigger: true,
                        hold_incident: self.held_incident_id.take().map(|h| (h, false)),
                        trigger_immediate: Some(id),
                        notice: Some(DispatchNotice::Dispatched {
                            category,
                            reason: ReleaseReason::InstantConfigured,
                        }),
                    };
                }
                if now_ms.saturating_sub(started_ms) >= INSTANT_WAIT_TIMEOUT_MS {
                    self.phase = ControllerPhase::Dispatched {
                        category,
                        dispatched_ms: now_ms,
                        reason: ReleaseReason::InstantConfigured,
                    };
                }
                DispatchActions::default()
            }

            ControllerPhase::Holding {
                mut category,
                started_ms,
                mut target_delay_ms,
                mut held_incident_id,
            } => {
                let mut act = DispatchActions::default();

                // 1. Live config changed to Vanilla while holding -> release immediately.
                let active_setting = cfg.delay_for(category);
                if matches!(active_setting, ResponseSetting::Vanilla) {
                    act = self.release_all();
                    self.phase = ControllerPhase::VanillaPassthrough { category };
                    return act;
                }

                // 2. Check for live config change to current category's delay.
                if let ResponseSetting::Seconds(s) = active_setting {
                    let configured_ms = u64::from(s) * 1000;
                    if configured_ms != target_delay_ms {
                        target_delay_ms = configured_ms;
                    }
                }

                // 3. Check for escalation to a higher-priority category (tightens deadline if shorter).
                let mut escalated_from: Option<CrimeCategory> = None;
                if detected != category && detected.priority() > category.priority() {
                    match setting {
                        ResponseSetting::Vanilla => {
                            let release = self.release_all();
                            self.phase = ControllerPhase::VanillaPassthrough { category: detected };
                            return release;
                        }
                        ResponseSetting::Seconds(new_secs) => {
                            let new_ms = u64::from(new_secs) * 1000;
                            escalated_from = Some(category);
                            category = detected;
                            if new_ms < target_delay_ms {
                                target_delay_ms = new_ms;
                            }
                        }
                    }
                }

                // 4. Attach per-incident hold if incident_id just became available or rotated.
                if let Some(id) = incident_id {
                    if held_incident_id != Some(id) {
                        held_incident_id = Some(id);
                        self.held_incident_id = Some(id);
                        act.hold_incident = Some((id, true));
                    }
                }

                // 5. Check early release if patrol officer is already on scene.
                if cfg.break_on_cop_sight && signals.nearby_leo_engaging {
                    return self.finish_hold(now_ms, category, incident_id, ReleaseReason::OfficerOnScene, cfg);
                }

                // 6. Check timer expiry.
                let elapsed = now_ms.saturating_sub(started_ms);
                if elapsed >= target_delay_ms {
                    let reason = if escalated_from.is_some() {
                        ReleaseReason::EscalationExpired
                    } else {
                        ReleaseReason::TimerExpired
                    };
                    return self.finish_hold(now_ms, category, incident_id, reason, cfg);
                }

                // Stay in Holding state.
                self.phase = ControllerPhase::Holding {
                    category,
                    started_ms,
                    target_delay_ms,
                    held_incident_id,
                };
                if !self.gates_blocked {
                    self.gates_blocked = true;
                    act.set_dispatch_blocked = Some(true);
                }
                if let Some(from) = escalated_from {
                    let rem_secs = (((target_delay_ms.saturating_sub(elapsed)) + 999) / 1000) as u32;
                    act.notice = Some(DispatchNotice::Escalated {
                        from,
                        to: category,
                        remaining_secs: rem_secs,
                    });
                }
                act
            }

            ControllerPhase::Dispatched { category, dispatched_ms, reason } => {
                // Keep track of category escalation for status display, never re-block an already-dispatched chase.
                if detected.priority() > category.priority() {
                    self.phase = ControllerPhase::Dispatched {
                        category: detected,
                        dispatched_ms,
                        reason,
                    };
                }
                DispatchActions::default()
            }
        }
    }

    fn begin_incident(
        &mut self,
        now_ms: u64,
        category: CrimeCategory,
        setting: ResponseSetting,
        incident_id: Option<i32>,
        signals: &CrimeSignals,
        cfg: &Config,
    ) -> DispatchActions {
        match setting {
            ResponseSetting::Vanilla => {
                let mut act = self.release_all();
                // If `Armed` suppressed Frame-0 `Incident_TriggerDispatch`, replay it now.
                act.replay_suppressed_trigger = true;
                self.phase = ControllerPhase::VanillaPassthrough { category };
                act.notice = None;
                act
            }
            ResponseSetting::Seconds(0) => {
                let mut act = DispatchActions::default();
                if self.gates_blocked {
                    self.gates_blocked = false;
                    act.set_dispatch_blocked = Some(false);
                }
                act.replay_suppressed_trigger = true;
                if let Some(old) = self.held_incident_id.take() {
                    act.hold_incident = Some((old, false));
                }
                if let Some(id) = incident_id {
                    self.phase = ControllerPhase::Dispatched {
                        category,
                        dispatched_ms: now_ms,
                        reason: ReleaseReason::InstantConfigured,
                    };
                    act.trigger_immediate = Some(id);
                    act.notice = Some(DispatchNotice::Dispatched {
                        category,
                        reason: ReleaseReason::InstantConfigured,
                    });
                } else {
                    self.phase = ControllerPhase::PendingInstant {
                        category,
                        started_ms: now_ms,
                    };
                }
                act
            }
            ResponseSetting::Seconds(secs) => {
                // If an officer is already right next to the player on scene, skip holding.
                if cfg.break_on_cop_sight && signals.nearby_leo_engaging {
                    return self.finish_hold(now_ms, category, incident_id, ReleaseReason::OfficerOnScene, cfg);
                }
                let target_delay_ms = u64::from(secs) * 1000;
                self.gates_blocked = true;
                self.held_incident_id = incident_id;
                self.phase = ControllerPhase::Holding {
                    category,
                    started_ms: now_ms,
                    target_delay_ms,
                    held_incident_id: incident_id,
                };
                DispatchActions {
                    set_dispatch_blocked: Some(true),
                    replay_suppressed_trigger: false,
                    hold_incident: incident_id.map(|id| (id, true)),
                    trigger_immediate: None,
                    notice: Some(DispatchNotice::HoldingStarted {
                        category,
                        delay_secs: secs,
                    }),
                }
            }
        }
    }

    fn finish_hold(
        &mut self,
        now_ms: u64,
        category: CrimeCategory,
        incident_id: Option<i32>,
        reason: ReleaseReason,
        cfg: &Config,
    ) -> DispatchActions {
        let mut act = DispatchActions::default();
        if self.gates_blocked {
            self.gates_blocked = false;
            act.set_dispatch_blocked = Some(false);
        }
        act.replay_suppressed_trigger = true;
        let unhold_id = self.held_incident_id.take().or(incident_id);
        if let Some(id) = unhold_id {
            act.hold_incident = Some((id, false));
        }
        if cfg.force_immediate_on_expire {
            if let Some(id) = incident_id.or(unhold_id) {
                act.trigger_immediate = Some(id);
            }
        }
        self.phase = ControllerPhase::Dispatched {
            category,
            dispatched_ms: now_ms,
            reason,
        };
        act.notice = Some(DispatchNotice::Dispatched { category, reason });
        act
    }
}

/// Formats a compact status line for the HUD help box while holding.
pub fn format_hold_hud(category: CrimeCategory, remaining_secs: u32) -> String {
    format!(
        "Police Response [{}]: Dispatch in {}s",
        category.label(),
        remaining_secs
    )
}

/// Formats a one-line summary for the menu's Live Status row.
pub fn format_phase_summary(phase: ControllerPhase, now_ms: u64) -> String {
    match phase {
        ControllerPhase::Idle => String::from("Idle (No active wanted incident)"),
        ControllerPhase::VanillaPassthrough { category } => {
            format!("Vanilla ({})", category.label())
        }
        ControllerPhase::PendingInstant { category, .. } => {
            format!("Instant dispatch pending ({})", category.label())
        }
        ControllerPhase::Holding {
            category,
            started_ms,
            target_delay_ms,
            ..
        } => {
            let rem = ((target_delay_ms.saturating_sub(now_ms.saturating_sub(started_ms)) + 999) / 1000) as u32;
            format!("Holding {} ({}s left)", category.label(), rem)
        }
        ControllerPhase::Dispatched { category, reason, .. } => {
            let tag = match reason {
                ReleaseReason::TimerExpired => "Timer",
                ReleaseReason::InstantConfigured => "Instant",
                ReleaseReason::OfficerOnScene => "Cop on scene",
                ReleaseReason::EscalationExpired => "Escalated",
            };
            format!("Dispatched - {} ({})", category.label(), tag)
        }
    }
}

// ---------------------------------------------------------------------------
// Host Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_command_hashes_are_pinned() {
        assert_eq!(CMD_GET_PLAYER_WANTED_INCIDENT_ID, 0xC608_3B9E_AAA4_6238);
        assert_eq!(CMD_HOLD_INCIDENT_DISPATCH_UNTIL_STAGE_3, 0xC2F0_F59F_0FE3_4DE2);
        assert_eq!(CMD_TRIGGER_INCIDENT_IMMEDIATE_RESPONSE, 0xD832_48EA_117A_958C);
        assert_eq!(CMD_GET_RELATIONSHIP_BETWEEN_PEDS, 0xF150_8EDE_145A_52C5);
    }

    #[test]
    fn desired_gate_mode_arms_on_idle_holds_during_countdown_and_opens_on_release_or_vanilla() {
        let mut cfg = Config::default(); // Realistic preset (all delays > 0)
        let mut ctrl = DispatchController::new();

        // Idle + Realistic -> Armed (zero-race Frame-0 hold!)
        assert!(cfg.has_any_active_delay());
        assert_eq!(ctrl.desired_gate_mode(&cfg), NativeGateMode::Armed);

        // Crime starts -> Holding
        let sig = CrimeSignals {
            wanted_level: 1,
            ..Default::default()
        };
        let a_start = ctrl.step(1_000, &sig, Some(10), &cfg);
        assert_eq!(a_start.set_dispatch_blocked, Some(true));
        assert!(!a_start.replay_suppressed_trigger);
        assert_eq!(ctrl.desired_gate_mode(&cfg), NativeGateMode::Holding);

        // Countdown expires -> Open + replay_suppressed_trigger
        let a_exp = ctrl.step(50_000, &sig, Some(10), &cfg);
        assert_eq!(a_exp.set_dispatch_blocked, Some(false));
        assert!(a_exp.replay_suppressed_trigger);
        assert_eq!(ctrl.desired_gate_mode(&cfg), NativeGateMode::Open);

        // Wanted clears -> back to Armed
        ctrl.step(55_000, &CrimeSignals::default(), None, &cfg);
        assert_eq!(ctrl.desired_gate_mode(&cfg), NativeGateMode::Armed);

        // Vanilla preset -> never armed
        cfg.apply_preset(Preset::Vanilla);
        assert!(!cfg.has_any_active_delay());
        assert_eq!(ctrl.desired_gate_mode(&cfg), NativeGateMode::Open);

        // Instant (0s) preset -> never armed
        cfg.apply_preset(Preset::Instant);
        assert!(!cfg.has_any_active_delay());
        assert_eq!(ctrl.desired_gate_mode(&cfg), NativeGateMode::Open);

        // Disabled -> Open even with Realistic delays
        cfg.apply_preset(Preset::Realistic);
        cfg.enabled = false;
        assert!(!cfg.has_any_active_delay());
        assert_eq!(ctrl.desired_gate_mode(&cfg), NativeGateMode::Open);
    }

    #[test]
    fn armed_intercept_before_stars_starts_hold_and_vanilla_replays_trigger() {
        let mut cfg = Config::default();
        cfg.set_delay(CrimeCategory::PettyCrime, ResponseSetting::Vanilla);
        cfg.set_delay(CrimeCategory::CommonStores, ResponseSetting::Seconds(30));
        let mut ctrl = DispatchController::new();
        assert_eq!(ctrl.desired_gate_mode(&cfg), NativeGateMode::Armed);

        // Frame-0 hook intercepted dispatch for PettyCrime (configured Vanilla)
        let sig_petty = CrimeSignals {
            wanted_level: 0,
            dispatch_intercepted: true,
            ..Default::default()
        };
        let a_van = ctrl.step(1_000, &sig_petty, Some(5), &cfg);
        assert!(a_van.replay_suppressed_trigger);
        assert_eq!(ctrl.desired_gate_mode(&cfg), NativeGateMode::Open);

        // Now fresh incident inside a Common Store (30s) intercepted before stars update
        let mut ctrl2 = DispatchController::new();
        let sig_store = CrimeSignals {
            wanted_level: 0,
            in_interior: true,
            dispatch_intercepted: true,
            ..Default::default()
        };
        let a_hold = ctrl2.step(2_000, &sig_store, Some(6), &cfg);
        assert_eq!(a_hold.set_dispatch_blocked, Some(true));
        assert_eq!(ctrl2.desired_gate_mode(&cfg), NativeGateMode::Holding);
        assert_eq!(ctrl2.remaining_secs(12_000), Some(20));
    }

    #[test]
    fn classify_all_six_crime_categories_and_priority() {
        let mut cfg = Config::default();

        // 1. Petty crime default (1-star street crime)
        let petty = CrimeSignals {
            wanted_level: 1,
            ..Default::default()
        };
        assert_eq!(classify_crime(&petty, &cfg), CrimeCategory::PettyCrime);

        // 2. Gang spots (>= 2 hostile/gang peds)
        let gang = CrimeSignals {
            wanted_level: 2,
            nearby_hostile_gang_count: 2,
            ..Default::default()
        };
        assert_eq!(classify_crime(&gang, &cfg), CrimeCategory::GangSpots);

        // 3. Grand Theft Auto (stole vehicle)
        let gta = CrimeSignals {
            wanted_level: 1,
            stole_vehicle_recently: true,
            ..Default::default()
        };
        assert_eq!(classify_crime(&gta, &cfg), CrimeCategory::GrandTheftAuto);

        // 4. Common Stores (interior at 1-2 stars)
        let store = CrimeSignals {
            wanted_level: 2,
            in_interior: true,
            interior_name_hash: Some(0x1111_2222),
            ..Default::default()
        };
        assert_eq!(classify_crime(&store, &cfg), CrimeCategory::CommonStores);

        // 5. Jewelry / Pawn Shops (3-star interior OR tagged interior)
        let jewelry_3star = CrimeSignals {
            wanted_level: 3,
            in_interior: true,
            ..Default::default()
        };
        assert_eq!(classify_crime(&jewelry_3star, &cfg), CrimeCategory::JewelryPawn);

        cfg.set_interior_tag(0xABCD_1234, InteriorTag::JewelryPawn);
        let jewelry_tagged = CrimeSignals {
            wanted_level: 1,
            in_interior: true,
            interior_name_hash: Some(0xABCD_1234),
            ..Default::default()
        };
        assert_eq!(classify_crime(&jewelry_tagged, &cfg), CrimeCategory::JewelryPawn);

        // 6. Higher-End Heists (4+ stars, explosion, armored truck, or tagged heist)
        let heist_stars = CrimeSignals {
            wanted_level: 4,
            in_interior: true,
            ..Default::default()
        };
        assert_eq!(classify_crime(&heist_stars, &cfg), CrimeCategory::HigherEndHeist);

        let heist_explosion = CrimeSignals {
            wanted_level: 2,
            recent_explosion: true,
            ..Default::default()
        };
        assert_eq!(classify_crime(&heist_explosion, &cfg), CrimeCategory::HigherEndHeist);

        let heist_armored = CrimeSignals {
            wanted_level: 2,
            near_armored_vehicle: true,
            ..Default::default()
        };
        assert_eq!(classify_crime(&heist_armored, &cfg), CrimeCategory::HigherEndHeist);

        cfg.set_interior_tag(0xDEAD_BEEF, InteriorTag::HigherEndHeist);
        let heist_tagged = CrimeSignals {
            wanted_level: 1,
            in_interior: true,
            interior_name_hash: Some(0xDEAD_BEEF),
            ..Default::default()
        };
        assert_eq!(classify_crime(&heist_tagged, &cfg), CrimeCategory::HigherEndHeist);

        // Manual override beats automatic signals
        cfg.manual_override = Some(CrimeCategory::GangSpots);
        assert_eq!(classify_crime(&heist_stars, &cfg), CrimeCategory::GangSpots);
    }

    #[test]
    fn game_clock_follows_game_time_across_wrap_pause_and_reload() {
        let mut c = GameClock::default();
        assert_eq!(c.update(5_000), 5_000);
        // Irregular ticks: only the time that passed counts.
        assert_eq!(c.update(5_430), 5_430);
        assert_eq!(c.update(7_100), 7_100);
        // Paused: the timer stands still, so does the clock.
        assert_eq!(c.update(7_100), 7_100);
        assert_eq!(c.update(7_100), 7_100);
        // A save loaded: the timer went back; nothing is added.
        assert_eq!(c.update(1_000), 7_100);
        assert_eq!(c.update(1_500), 7_600);
        // 32-bit wrap.
        let mut w = GameClock::default();
        w.update(u32::MAX - 99);
        assert_eq!(w.update(100), u64::from(u32::MAX - 99) + 200);
        // A first reading of 0 still starts above 0 (0 means "never" for the windows).
        assert_eq!(GameClock::default().update(0), 1);
    }

    #[test]
    fn countdown_ends_on_game_time_whatever_the_tick_rhythm() {
        // A 45 s hold sampled at irregular 120..1100 ms ticks, with a 20 s pause in it:
        // it ends on the first tick at or after 45 s of game time, and only once.
        let mut cfg = Config::default();
        cfg.set_delay(CrimeCategory::PettyCrime, ResponseSetting::Seconds(45));
        let sig = CrimeSignals { wanted_level: 2, ..Default::default() };
        let mut ctrl = DispatchController::new();
        let mut clock = GameClock::default();
        let mut raw: u32 = 100_000;
        let start = clock.update(raw);
        ctrl.step(start, &sig, Some(7), &cfg);
        let gaps = [120u32, 1100, 480, 260, 900, 150, 700, 330, 1000, 610];
        let mut released = Vec::new();
        let mut wall: u32 = 0;
        for i in 0..400 {
            let gap = gaps[i % gaps.len()];
            wall += gap;
            // Paused from 10 s to 30 s of real time: ticks keep coming, the game timer stands still.
            if !(10_000..30_000).contains(&wall) {
                raw += gap;
            }
            let now = clock.update(raw);
            let a = ctrl.step(now, &sig, Some(7), &cfg);
            if let Some(DispatchNotice::Dispatched { reason, .. }) = a.notice {
                released.push((now - start, wall, reason));
            }
            if let Some(rem) = ctrl.remaining_secs(now) {
                let left_ms = 45_000u64.saturating_sub(now - start);
                assert_eq!(u64::from(rem), (left_ms + 999) / 1000);
            }
        }
        assert_eq!(released.len(), 1, "{released:?}");
        let (at, wall_at, reason) = released[0];
        assert_eq!(reason, ReleaseReason::TimerExpired);
        assert!((45_000..45_000 + 1_100).contains(&at), "released at {at} ms game time");
        // The 20 s pause is not counted.
        assert!(wall_at >= 65_000, "released at {wall_at} ms real time");
    }

    #[test]
    fn hold_countdown_then_release_and_trigger_immediate() {
        let mut cfg = Config::default();
        cfg.set_delay(CrimeCategory::PettyCrime, ResponseSetting::Seconds(30));
        let mut ctrl = DispatchController::new();
        let sig = CrimeSignals {
            wanted_level: 1,
            ..Default::default()
        };

        // Start crime at t=1000ms with incident 42
        let a1 = ctrl.step(1_000, &sig, Some(42), &cfg);
        assert_eq!(a1.set_dispatch_blocked, Some(true));
        assert_eq!(a1.hold_incident, Some((42, true)));
        assert_eq!(a1.trigger_immediate, None);
        assert_eq!(
            a1.notice,
            Some(DispatchNotice::HoldingStarted {
                category: CrimeCategory::PettyCrime,
                delay_secs: 30,
            })
        );
        assert!(ctrl.gates_blocked());
        assert_eq!(ctrl.remaining_secs(16_000), Some(15));

        // Still holding at t=30_500ms (29.5s elapsed)
        let a2 = ctrl.step(30_500, &sig, Some(42), &cfg);
        assert_eq!(a2.set_dispatch_blocked, None);
        assert_eq!(a2.trigger_immediate, None);
        assert!(ctrl.gates_blocked());

        // Expire at t=31_000ms (30s elapsed)
        let a3 = ctrl.step(31_000, &sig, Some(42), &cfg);
        assert_eq!(a3.set_dispatch_blocked, Some(false));
        assert_eq!(a3.hold_incident, Some((42, false)));
        assert_eq!(a3.trigger_immediate, Some(42));
        assert_eq!(
            a3.notice,
            Some(DispatchNotice::Dispatched {
                category: CrimeCategory::PettyCrime,
                reason: ReleaseReason::TimerExpired,
            })
        );
        assert!(!ctrl.gates_blocked());

        // Subsequent ticks while wanted stay Dispatched and never re-block
        let a4 = ctrl.step(35_000, &sig, Some(42), &cfg);
        assert_eq!(a4, DispatchActions::default());

        // Wanted cleared -> Idle & ClearHud
        let clear = CrimeSignals::default();
        let a5 = ctrl.step(40_000, &clear, None, &cfg);
        assert_eq!(ctrl.phase(), ControllerPhase::Idle);
        assert_eq!(a5.notice, Some(DispatchNotice::ClearHud));
    }

    #[test]
    fn escalation_tightens_deadline_and_can_expire_immediately() {
        let mut cfg = Config::default();
        cfg.set_delay(CrimeCategory::PettyCrime, ResponseSetting::Seconds(60));
        cfg.set_delay(CrimeCategory::HigherEndHeist, ResponseSetting::Seconds(15));
        let mut ctrl = DispatchController::new();

        // Start Petty Crime (60s) at t=0
        let petty = CrimeSignals {
            wanted_level: 1,
            ..Default::default()
        };
        ctrl.step(0, &petty, Some(7), &cfg);
        assert_eq!(ctrl.remaining_secs(5_000), Some(55));

        // At t=5_000ms escalate to Higher-End Heist (15s) -> only 10s left!
        let heist = CrimeSignals {
            wanted_level: 4,
            ..Default::default()
        };
        let a_esc = ctrl.step(5_000, &heist, Some(7), &cfg);
        assert_eq!(
            a_esc.notice,
            Some(DispatchNotice::Escalated {
                from: CrimeCategory::PettyCrime,
                to: CrimeCategory::HigherEndHeist,
                remaining_secs: 10,
            })
        );
        assert_eq!(ctrl.remaining_secs(5_000), Some(10));

        // Now test escalation AFTER the shorter deadline already elapsed
        let mut ctrl2 = DispatchController::new();
        ctrl2.step(0, &petty, Some(9), &cfg);
        let a_now = ctrl2.step(20_000, &heist, Some(9), &cfg);
        assert_eq!(a_now.set_dispatch_blocked, Some(false));
        assert_eq!(a_now.trigger_immediate, Some(9));
        assert_eq!(
            a_now.notice,
            Some(DispatchNotice::Dispatched {
                category: CrimeCategory::HigherEndHeist,
                reason: ReleaseReason::EscalationExpired,
            })
        );
    }

    #[test]
    fn instant_zero_seconds_triggers_immediately_even_if_incident_arrives_next_tick() {
        let mut cfg = Config::default();
        cfg.apply_preset(Preset::Instant);
        let mut ctrl = DispatchController::new();
        let sig = CrimeSignals {
            wanted_level: 2,
            ..Default::default()
        };

        // Tick 1: incident_id not yet created
        let a1 = ctrl.step(1_000, &sig, None, &cfg);
        assert_eq!(a1.set_dispatch_blocked, None);
        assert_eq!(a1.trigger_immediate, None);
        assert!(matches!(ctrl.phase(), ControllerPhase::PendingInstant { .. }));

        // Tick 2: incident_id 55 appears -> immediate trigger!
        let a2 = ctrl.step(1_250, &sig, Some(55), &cfg);
        assert_eq!(a2.trigger_immediate, Some(55));
        assert_eq!(
            a2.notice,
            Some(DispatchNotice::Dispatched {
                category: CrimeCategory::PettyCrime,
                reason: ReleaseReason::InstantConfigured,
            })
        );
    }

    #[test]
    fn vanilla_passthrough_never_blocks_and_disable_releases_hold() {
        let mut cfg = Config::default();
        cfg.apply_preset(Preset::Vanilla);
        let mut ctrl = DispatchController::new();
        let sig = CrimeSignals {
            wanted_level: 2,
            ..Default::default()
        };

        let a = ctrl.step(1_000, &sig, Some(12), &cfg);
        assert_eq!(a.set_dispatch_blocked, None);
        assert_eq!(a.hold_incident, None);
        assert_eq!(a.trigger_immediate, None);
        assert!(!ctrl.gates_blocked());

        // Switch to Realistic hold, then disable mid-hold -> must release all flags!
        cfg.apply_preset(Preset::Realistic);
        let mut ctrl2 = DispatchController::new();
        ctrl2.step(1_000, &sig, Some(13), &cfg);
        assert!(ctrl2.gates_blocked());

        cfg.enabled = false;
        let rel = ctrl2.step(2_000, &sig, Some(13), &cfg);
        assert_eq!(rel.set_dispatch_blocked, Some(false));
        assert_eq!(rel.hold_incident, Some((13, false)));
        assert!(!ctrl2.gates_blocked());
        assert_eq!(ctrl2.phase(), ControllerPhase::Idle);
    }

    #[test]
    fn cop_on_scene_breaks_hold_early_when_enabled() {
        let mut cfg = Config::default();
        cfg.set_delay(CrimeCategory::CommonStores, ResponseSetting::Seconds(45));
        let mut ctrl = DispatchController::new();

        let store = CrimeSignals {
            wanted_level: 1,
            in_interior: true,
            ..Default::default()
        };
        ctrl.step(1_000, &store, Some(21), &cfg);
        assert!(ctrl.gates_blocked());

        // Cop walks into view at t=4_000ms
        let store_cop = CrimeSignals {
            nearby_leo_engaging: true,
            ..store
        };
        let a = ctrl.step(4_000, &store_cop, Some(21), &cfg);
        assert_eq!(a.set_dispatch_blocked, Some(false));
        assert_eq!(a.hold_incident, Some((21, false)));
        assert_eq!(a.trigger_immediate, Some(21));
        assert_eq!(
            a.notice,
            Some(DispatchNotice::Dispatched {
                category: CrimeCategory::CommonStores,
                reason: ReleaseReason::OfficerOnScene,
            })
        );

        // If break_on_cop_sight is false, hold continues!
        cfg.break_on_cop_sight = false;
        let mut ctrl2 = DispatchController::new();
        ctrl2.step(1_000, &store_cop, Some(22), &cfg);
        assert!(ctrl2.gates_blocked());
    }

    #[test]
    fn late_incident_id_attaches_per_incident_hold() {
        let mut cfg = Config::default();
        cfg.set_delay(CrimeCategory::GrandTheftAuto, ResponseSetting::Seconds(35));
        let mut ctrl = DispatchController::new();
        let gta = CrimeSignals {
            wanted_level: 1,
            stole_vehicle_recently: true,
            ..Default::default()
        };

        let a1 = ctrl.step(1_000, &gta, None, &cfg);
        assert_eq!(a1.set_dispatch_blocked, Some(true));
        assert_eq!(a1.hold_incident, None);

        let a2 = ctrl.step(1_250, &gta, Some(88), &cfg);
        assert_eq!(a2.hold_incident, Some((88, true)));

        let rel = ctrl.release_all();
        assert_eq!(rel.set_dispatch_blocked, Some(false));
        assert_eq!(rel.hold_incident, Some((88, false)));
    }

    #[test]
    fn settings_presets_and_tagged_interiors_roundtrip() {
        assert_eq!(ResponseSetting::parse("vanilla"), Some(ResponseSetting::Vanilla));
        assert_eq!(ResponseSetting::parse("instant"), Some(ResponseSetting::Seconds(0)));
        assert_eq!(ResponseSetting::parse("45s"), Some(ResponseSetting::Seconds(45)));
        assert_eq!(ResponseSetting::parse("9999"), Some(ResponseSetting::Seconds(MAX_DELAY_SECS)));
        assert_eq!(ResponseSetting::Seconds(30).next_step(), ResponseSetting::Seconds(45));
        assert_eq!(ResponseSetting::Seconds(300).next_step(), ResponseSetting::Vanilla);
        assert_eq!(ResponseSetting::Vanilla.next_step(), ResponseSetting::Seconds(0));

        let mut cfg = Config::default();
        assert_eq!(cfg.matching_preset(), Some(Preset::Realistic));
        cfg.apply_preset(Preset::Slow);
        assert_eq!(cfg.matching_preset(), Some(Preset::Slow));
        cfg.set_delay(CrimeCategory::PettyCrime, ResponseSetting::Seconds(77));
        assert_eq!(cfg.matching_preset(), None);
        assert_eq!(cfg.preset_label(), "Custom");

        cfg.set_interior_tag(0x1234_5678_9ABC_DEF0, InteriorTag::JewelryPawn);
        cfg.set_interior_tag(0x0000_0000_0000_CAFE, InteriorTag::HigherEndHeist);
        let ser = cfg.serialize_tagged_interiors();
        let parsed = Config::parse_tagged_interiors(&ser);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], (0x1234_5678_9ABC_DEF0, InteriorTag::JewelryPawn));
        assert_eq!(parsed[1], (0x0000_0000_0000_CAFE, InteriorTag::HigherEndHeist));
    }
}
