# Police Response Time (`viper_police_response.dll`)

Customize GTA VI police dispatch response times independently for six crime categories, requested by **Prince Sora**:

1. **Petty Crime** — assault, disturbing the peace, and minor street offenses (1–2 stars).
2. **Common Stores** — convenience stores, gas stations, restaurants, and everyday retail interiors.
3. **Jewelry Stores / Pawn Shops** — high-value retail robberies (3-star interior crimes or any interior tagged as Jewelry / Pawn).
4. **Grand Theft Auto** — carjacking and vehicle theft.
5. **Gang Spots** — gang neighborhoods and shootouts around hostile gang members.
6. **Higher-End Heists** — banks, armored trucks, explosives, and major 4–6 star crimes.

## How It Works

This mod drives GTA VI's real law-enforcement dispatch pipeline directly:

- When a wanted incident starts, the mod classifies the active crime category and looks up your configured delay (`Vanilla`, `Instant (0s)`, or `5s`–`600s`).
- For delayed responses (`> 0s`), the mod arms 4 verified RAGE9 native police dispatch hooks (`CWantedIncident::CanSpawnNow`, `CDispatchService::SpawnNewResourcesForIncident`, `DT8_SpawnCruiserForExistingOrder`, and `Incident_TriggerDispatch`) so all 11 police dispatch services (patrol cars, foot units, helicopters, SWAT, roadblocks, boats, backup) are held synchronously from Frame 0, leaving Fire and Ambulance dispatch untouched.
- Those hooks only stop *new* units. Police already in the world (patrols, foot cops, units left from an earlier chase) respond to the wanted level itself, so while the countdown runs the mod also holds your wanted level back: the stars go away, new crimes are ignored, and police already on the street stop heading your way. When the countdown ends the wanted level comes back (at least as high as it was) and units respond.
- When the countdown reaches `0s` (or immediately for `Instant (0s)`), the mod releases the dispatch gates and triggers GTA VI's immediate incident response command so units deploy on cue.
- If a crime escalates mid-countdown to a higher-priority category with a shorter delay (e.g. a Petty Crime turning into a Higher-End Heist), the deadline tightens automatically.
- If **Break Hold If Cop Nearby** is enabled and a live patrol officer is already within 25 m, dispatch is released immediately.
- Disabling the mod or unloading it always releases every dispatch gate and puts a held wanted level back. Dying during the countdown drops it.

## Configuration

- **In-Game Menu:** Open the **Police Response Time** menu using the mod menu key assigned by VIper Launcher (F5–F12) to toggle presets, tune each of the 6 categories, toggle HUD countdowns, inspect live incident state, or tag the interior you are currently standing in as a **Common Store**, **Jewelry / Pawn Shop**, or **Higher-End Heist**.
- **VIper Launcher UI:** Adjust presets, all 6 per-category response times, and behavior toggles directly in the launcher's mod settings panel (`mods/viper_police_response.toml`).

## Credits

- **VIper Community** & **Prince Sora**
