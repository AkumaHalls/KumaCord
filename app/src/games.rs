//! "Jogando X" (Discord's "Playing X"): which game is running on this computer right now.
//!
//! Discord never reads window titles for this: it polls the native process list (a Toolhelp32
//! snapshot on Windows) and matches every executable's basename against its catalogue of games.
//! This module does the same, for the same reason — the basename is the only signal, so a game
//! minimised, in the background or fullscreen-borderless is detected exactly like a focused one,
//! and a browser tab titled "CS2" is not.
//!
//! The public surface stays small and pure: [`running_exes`] is the only part that touches the OS,
//! [`catalogue_lookup`] and [`detect_from`] are plain functions over `&str` / `&[String]` and are
//! what the unit tests exercise. The UI polls [`detect`] every [`POLL_INTERVAL`].
//!
//! Launchers are deliberately absent from [`GAMES`]: Steam, the Epic launcher, Discord itself,
//! Battle.net, Riot Client and browsers are not games, and showing "Playing Steam" next to a name
//! is exactly the bug this catalogue avoids (see the tests).

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

/// How often the running processes are re-polled. Discord uses the same order of magnitude: a
/// game that starts between two polls shows up at most this late, and each poll is a cheap
/// snapshot of the process list.
pub const POLL_INTERVAL: Duration = Duration::from_secs(5);

/// Executable basename (lowercase, no ".exe") -> the name Discord shows.
///
/// The keys are the basenames people actually have on disk, including the aliases of the same game
/// (Steam's and the publisher launcher's executables differ, and so do the 32- and 64-bit builds).
/// Anything that ships a game *launcher* rather than the game itself is not here: Steam,
/// EpicGamesLauncher, Discord, Battle.net, RiotClient, GalaxyClient, UbisoftConnect, EADesktop and
/// the browsers all have to come back `None` from [`catalogue_lookup`].
///
/// The list is curated for breadth, not exhaustive: it covers the games people actually leave
/// running, grouped by genre so a new entry has an obvious home. The tests pin the lower and upper
/// bound, the uniqueness of every key and the launchers that must never appear.
const GAMES: &[(&str, &str)] = &[
    // ---------------------------------------------------------------- shooters / competitive
    ("cs2", "Counter-Strike 2"),
    ("csgo", "Counter-Strike: Global Offensive"),
    ("cs16", "Counter-Strike 1.6"),
    ("cstrike", "Counter-Strike 1.6"),
    ("valorant", "Valorant"),
    ("pubg", "PUBG: BATTLEGROUNDS"),
    ("tslgame", "PUBG: BATTLEGROUNDS"),
    ("apexlegends", "Apex Legends"),
    ("r5apex", "Apex Legends"),
    ("overwatch", "Overwatch 2"),
    ("rainbowsix", "Tom Clancy's Rainbow Six Siege"),
    ("destiny2", "Destiny 2"),
    ("warframe", "Warframe"),
    ("teamfortress2", "Team Fortress 2"),
    ("portal2", "Portal 2"),
    // Half-Life 2 and every Source mod run the same "hl2.exe"; Discord shows "Half-Life 2" for it,
    // so this is the honest mapping (Garry's Mod has its own key below and is reached only when the
    // executable really is named after it).
    ("hl2", "Half-Life 2"),
    ("garrysmod", "Garry's Mod"),
    ("gmod", "Garry's Mod"),
    ("left4dead2", "Left 4 Dead 2"),
    ("rustclient", "Rust"),
    ("dayz", "DayZ"),
    ("arma3", "ARMA 3"),
    ("helldivers2", "HELLDIVERS 2"),
    ("spacemarines2", "Warhammer 40,000: Space Marine 2"),
    ("deadbydaylight", "Dead by Daylight"),
    ("phasmophobia", "Phasmophobia"),
    ("lethalcompany", "Lethal Company"),
    ("contentwarning", "Content Warning"),
    // Arena Breakout: the shipping executable is "UAGame.exe" (Unreal); the launcher
    // ("GameLoader", "arena_breakout_infinite_launcher") is not the game and stays out.
    ("uagame", "Arena Breakout: Infinite"),
    ("battlefield3", "Battlefield 3"),
    ("bf3", "Battlefield 3"),
    ("battlefield4", "Battlefield 4"),
    ("bf4", "Battlefield 4"),
    ("battlefield1", "Battlefield 1"),
    ("bf1", "Battlefield 1"),
    ("battlefieldv", "Battlefield V"),
    ("bfv", "Battlefield V"),
    ("battlefield2042", "Battlefield 2042"),
    ("bf2042", "Battlefield 2042"),
    ("titanfall", "Titanfall"),
    ("titanfall2", "Titanfall 2"),
    ("cod", "Call of Duty"),
    ("codhq", "Call of Duty"),
    ("modernwarfare", "Call of Duty: Modern Warfare"),
    ("modernwarfare2", "Call of Duty: Modern Warfare II"),
    ("modernwarfare3", "Call of Duty: Modern Warfare III"),
    ("blackops3", "Call of Duty: Black Ops III"),
    ("blackops4", "Call of Duty: Black Ops 4"),
    ("blackopscoldwar", "Call of Duty: Black Ops Cold War"),
    ("blackops6", "Call of Duty: Black Ops 6"),
    ("warzone", "Call of Duty: Warzone"),
    ("escapefromtarkov", "Escape from Tarkov"),
    ("squad", "Squad"),
    ("squadgame", "Squad"),
    ("insurgency", "Insurgency: Sandstorm"),
    ("groundbranch", "Ground Branch"),
    ("readyornot", "Ready or Not"),
    ("huntgame", "Hunt: Showdown"),
    ("payday2", "Payday 2"),
    ("payday3", "Payday 3"),
    ("deeprockgalactic", "Deep Rock Galactic"),
    // Deep Rock Galactic ships as "FSD-Win64-Shipping", which peels down to "fsd".
    ("fsd", "Deep Rock Galactic"),
    ("gtfo", "GTFO"),
    ("riskofrain2", "Risk of Rain 2"),
    ("borderlands2", "Borderlands 2"),
    ("borderlands3", "Borderlands 3"),
    ("borderlands4", "Borderlands 4"),
    ("doometernal", "DOOM Eternal"),
    ("doometernalx64vk", "DOOM Eternal"),
    ("doomthedarkages", "DOOM: The Dark Ages"),
    ("haloinfinite", "Halo Infinite"),
    ("mccwin64", "Halo: The Master Chief Collection"),
    ("splitgate", "Splitgate"),
    ("thefinals", "THE FINALS"),
    ("marvelrivals", "Marvel Rivals"),
    ("xdefiant", "XDefiant"),
    ("battlebit", "BattleBit Remastered"),
    ("deltaforce", "Delta Force"),
    ("grayzonewarfare", "Gray Zone Warfare"),
    ("bodycam", "Bodycam"),
    ("stalker2", "S.T.A.L.K.E.R. 2: Heart of Chornobyl"),
    ("suicidequad", "Suicide Squad: Kill the Justice League"),
    ("vermintide2", "Warhammer: Vermintide 2"),
    ("darktide", "Warhammer 40,000: Darktide"),
    ("killingfloor2", "Killing Floor 2"),
    ("killingfloor3", "Killing Floor 3"),
    ("pavlov", "Pavlov VR"),
    ("contractors", "Contractors"),
    ("onward", "Onward"),
    ("bonelab", "BONELAB"),
    ("boneworks", "BONEWORKS"),
    ("worldwarz", "World War Z"),
    ("back4blood", "Back 4 Blood"),
    // ---------------------------------------------------------------- extraction / battle royale
    ("narakabladepoint", "NARAKA: BLADEPOINT"),
    ("vampirebloodhunt", "Vampire: The Masquerade - Bloodhunt"),
    ("superpeople", "Super People"),
    ("thecyclefrontier", "The Cycle: Frontier"),
    ("dungeonborne", "Dungeonborne"),
    ("darkanddarker", "Dark and Darker"),
    ("arcraiders", "ARC Raiders"),
    // ---------------------------------------------------------------- moba / blizzard
    ("leagueoflegends", "League of Legends"),
    ("league of legends", "League of Legends"),
    ("lol", "League of Legends"),
    ("dota2", "Dota 2"),
    ("dota", "Dota 2"),
    ("smite", "SMITE"),
    ("hearthstone", "Hearthstone"),
    ("diablo iv", "Diablo IV"),
    ("worldofwarcraft", "World of Warcraft"),
    ("wow", "World of Warcraft"),
    ("wow-64", "World of Warcraft"),
    ("heroesofthestorm", "Heroes of the Storm"),
    // ---------------------------------------------------------------- strategy / RTS / 4X
    ("aoe2de_s", "Age of Empires II: Definitive Edition"),
    ("aoe2de", "Age of Empires II: Definitive Edition"),
    ("aoe4", "Age of Empires IV"),
    ("ageofempires4", "Age of Empires IV"),
    ("sc2", "StarCraft II"),
    ("starcraft2", "StarCraft II"),
    ("starcraft", "StarCraft: Remastered"),
    ("warcraft iii", "Warcraft III: Reforged"),
    ("warcraft3", "Warcraft III: Reforged"),
    ("totalwarwarhammer3", "Total War: WARHAMMER III"),
    ("totalwarwarhammer2", "Total War: WARHAMMER II"),
    ("totalwarwarhammer", "Total War: WARHAMMER"),
    ("threekingdoms", "Total War: THREE KINGDOMS"),
    ("civilizationvi", "Sid Meier's Civilization VI"),
    ("civilization6", "Sid Meier's Civilization VI"),
    ("civ6", "Sid Meier's Civilization VI"),
    ("civilizationvii", "Sid Meier's Civilization VII"),
    ("civ7", "Sid Meier's Civilization VII"),
    ("humankind", "HUMANKIND"),
    ("anno1800", "Anno 1800"),
    ("anno117", "Anno 117: Pax Romana"),
    ("crusaderkings3", "Crusader Kings III"),
    ("stellaris", "Stellaris"),
    ("eu4", "Europa Universalis IV"),
    ("hoi4", "Hearts of Iron IV"),
    ("victoria3", "Victoria 3"),
    ("frostpunk", "Frostpunk"),
    ("frostpunk2", "Frostpunk 2"),
    ("againstthestorm", "Against the Storm"),
    ("manorlords", "Manor Lords"),
    ("xcom2", "XCOM 2"),
    ("battlebrothers", "Battle Brothers"),
    ("intothebreach", "Into the Breach"),
    ("darkestdungeon", "Darkest Dungeon"),
    ("darkestdungeonii", "Darkest Dungeon II"),
    // ---------------------------------------------------------------- survival / crafting / co-op
    ("minecraft", "Minecraft"),
    ("javaw", "Minecraft: Java Edition"),
    ("terraria", "Terraria"),
    ("stardewvalley", "Stardew Valley"),
    ("stardew valley", "Stardew Valley"),
    ("rimworld", "RimWorld"),
    ("rimworldwin64", "RimWorld"),
    ("factorio", "Factorio"),
    ("satisfactory", "Satisfactory"),
    ("shapez2", "shapez 2"),
    ("citiesskylines2", "Cities: Skylines II"),
    ("citiesskylinesii", "Cities: Skylines II"),
    ("astroneer", "ASTRONEER"),
    ("nms", "No Man's Sky"),
    ("valheim", "Valheim"),
    ("enshrouded", "Enshrouded"),
    ("vrising", "V Rising"),
    ("palworld", "Palworld"),
    ("oncehuman", "Once Human"),
    ("sonsoftheforest", "Sons Of The Forest"),
    ("subnautica", "Subnautica"),
    ("vampiresurvivors", "Vampire Survivors"),
    ("brotato", "Brotato"),
    ("balatro", "Balatro"),
    ("slaythespire", "Slay the Spire"),
    ("inscryption", "Inscryption"),
    ("hollowknight", "Hollow Knight"),
    ("hollow knight", "Hollow Knight"),
    ("hades", "Hades"),
    ("hades2", "Hades II"),
    ("hadesii", "Hades II"),
    ("subnauticabelowzero", "Subnautica: Below Zero"),
    ("theforest", "The Forest"),
    ("greenhell", "Green Hell"),
    ("raft", "Raft"),
    ("projectzomboid", "Project Zomboid"),
    ("7daystodie", "7 Days to Die"),
    ("conanexiles", "Conan Exiles"),
    ("arksurvivalevolved", "ARK: Survival Evolved"),
    ("arkascended", "ARK: Survival Ascended"),
    ("shootergame", "ARK: Survival Evolved"),
    ("icarus", "ICARUS"),
    ("smalland", "Smalland: Survive the Wilds"),
    ("nightingale", "Nightingale"),
    ("dontstarve", "Don't Starve"),
    ("dontstarvetogether", "Don't Starve Together"),
    ("corekeeper", "Core Keeper"),
    ("oxygennotincluded", "Oxygen Not Included"),
    ("dysonsphereprogram", "Dyson Sphere Program"),
    ("kenshi", "Kenshi"),
    ("bannerlord", "Mount & Blade II: Bannerlord"),
    ("mountandblade2bannerlord", "Mount & Blade II: Bannerlord"),
    ("theplanetcrafter", "The Planet Crafter"),
    ("dinkum", "Dinkum"),
    ("palia", "Palia"),
    // ---------------------------------------------------------------- open world / single-player
    ("eldenring", "ELDEN RING"),
    ("sekiro", "Sekiro: Shadows Die Twice"),
    ("darksoulsiii", "DARK SOULS III"),
    ("darksouls3", "DARK SOULS III"),
    ("darksoulsremastered", "Dark Souls: Remastered"),
    ("witcher3", "The Witcher 3: Wild Hunt"),
    ("cyberpunk2077", "Cyberpunk 2077"),
    ("baldursgate3", "Baldur's Gate 3"),
    ("bg3", "Baldur's Gate 3"),
    ("hogwartslegacy", "Hogwarts Legacy"),
    ("starfield", "Starfield"),
    ("fallout4", "Fallout 4"),
    ("fallout76", "Fallout 76"),
    ("skyrimse", "The Elder Scrolls V: Skyrim"),
    ("skyrim", "The Elder Scrolls V: Skyrim"),
    ("tesv", "The Elder Scrolls V: Skyrim"),
    ("gtav", "Grand Theft Auto V"),
    ("gta5", "Grand Theft Auto V"),
    ("rdr2", "Red Dead Redemption 2"),
    ("reddeadredemption2", "Red Dead Redemption 2"),
    ("monsterhunterwilds", "Monster Hunter Wilds"),
    ("monsterhunterworld", "Monster Hunter: World"),
    ("monsterhunterrise", "Monster Hunter Rise"),
    ("dragonsdogma2", "Dragon's Dogma 2"),
    ("liesofp", "Lies of P"),
    ("remnant2", "Remnant II"),
    ("residentevil4", "Resident Evil 4"),
    ("re4", "Resident Evil 4"),
    ("residentevilvillage", "Resident Evil Village"),
    ("re8", "Resident Evil Village"),
    ("pathofexile", "Path of Exile"),
    ("pathofexilesteam", "Path of Exile"),
    ("darksoulsii", "DARK SOULS II"),
    ("darksouls2", "DARK SOULS II"),
    ("armoredcore6", "ARMORED CORE VI FIRES OF RUBICON"),
    ("witcher2", "The Witcher 2: Assassins of Kings"),
    ("kingdomcome", "Kingdom Come: Deliverance"),
    ("kingdomcome2", "Kingdom Come: Deliverance II"),
    ("ghostoftsushima", "Ghost of Tsushima DIRECTOR'S CUT"),
    ("godofwar", "God of War"),
    ("godofwarragnarok", "God of War Ragnarök"),
    ("horizonzerodawn", "Horizon Zero Dawn"),
    ("horizonforbiddenwest", "Horizon Forbidden West"),
    ("daysgone", "Days Gone"),
    ("deathstranding", "DEATH STRANDING"),
    ("spider-man", "Marvel's Spider-Man Remastered"),
    ("spiderman", "Marvel's Spider-Man Remastered"),
    ("spiderman2", "Marvel's Spider-Man 2"),
    ("thelastofusparti", "The Last of Us Part I"),
    ("thelastofuspart2", "The Last of Us Part II Remastered"),
    ("uncharted", "UNCHARTED: Legacy of Thieves Collection"),
    ("detroitbecomehuman", "Detroit: Become Human"),
    ("nierautomata", "NieR:Automata"),
    ("nierreplicant", "NieR Replicant ver.1.22"),
    ("p5r", "Persona 5 Royal"),
    ("persona5royal", "Persona 5 Royal"),
    ("p3r", "Persona 3 Reload"),
    ("p4g", "Persona 4 Golden"),
    ("metaphor", "Metaphor: ReFantazio"),
    ("ff7remake", "FINAL FANTASY VII REMAKE"),
    ("ff7rebirth", "FINAL FANTASY VII REBIRTH"),
    ("ff16", "FINAL FANTASY XVI"),
    ("ffxiv_dx11", "FINAL FANTASY XIV Online"),
    ("ffxiv", "FINAL FANTASY XIV Online"),
    ("dragonageveilguard", "Dragon Age: The Veilguard"),
    ("starcitizen", "Star Citizen"),
    ("elitedangerous", "Elite Dangerous"),
    ("avowed", "Avowed"),
    ("oblivion", "The Elder Scrolls IV: Oblivion"),
    ("oblivionremastered", "The Elder Scrolls IV: Oblivion Remastered"),
    ("falloutnv", "Fallout: New Vegas"),
    ("fallout3", "Fallout 3"),
    ("theouterworlds", "The Outer Worlds"),
    ("dragonballfighterz", "DRAGON BALL FighterZ"),
    ("nioh", "Nioh"),
    ("nioh2", "Nioh 2"),
    ("wolong", "Wo Long: Fallen Dynasty"),
    ("stellarblade", "Stellar Blade"),
    // Black Myth: Wukong ships as "b1-Win64-Shipping", which peels down to "b1".
    ("b1", "Black Myth: Wukong"),
    ("clairobscur", "Clair Obscur: Expedition 33"),
    ("sandfall", "Clair Obscur: Expedition 33"),
    // SILENT HILL 2 ships as "SHProto-Win64-Shipping".
    ("shproto", "SILENT HILL 2"),
    ("residentevil2", "Resident Evil 2"),
    ("re2", "Resident Evil 2"),
    ("residentevil3", "Resident Evil 3"),
    ("re3", "Resident Evil 3"),
    ("residentevil7", "Resident Evil 7"),
    ("re7", "Resident Evil 7"),
    ("deadspace", "Dead Space"),
    ("callistoprotocol", "The Callisto Protocol"),
    ("alanwake2", "Alan Wake 2"),
    // "Control" ships as Control_DX11/Control_DX12; the bare name would collide with the Windows
    // control panel (`control.exe`).
    ("control_dx11", "Control"),
    ("control_dx12", "Control"),
    ("deathloop", "DEATHLOOP"),
    ("dishonored2", "Dishonored 2"),
    ("prey", "Prey"),
    ("bioshock", "BioShock Remastered"),
    ("bioshockinfinite", "BioShock Infinite"),
    ("riseofthetombraider", "Rise of the Tomb Raider"),
    ("shadowofthetombraider", "Shadow of the Tomb Raider"),
    ("acodyssey", "Assassin's Creed Odyssey"),
    ("acvalhalla", "Assassin's Creed Valhalla"),
    ("acorigins", "Assassin's Creed Origins"),
    ("acmirage", "Assassin's Creed Mirage"),
    ("acshadows", "Assassin's Creed Shadows"),
    ("acblackflag", "Assassin's Creed IV Black Flag"),
    ("farcry4", "Far Cry 4"),
    ("farcry5", "Far Cry 5"),
    ("farcry6", "Far Cry 6"),
    ("farcryprimal", "Far Cry Primal"),
    ("farcrynewdawn", "Far Cry New Dawn"),
    ("watchdogs", "Watch Dogs"),
    ("watchdogs2", "Watch Dogs 2"),
    ("watchdogslegion", "Watch Dogs: Legion"),
    ("thedivision", "Tom Clancy's The Division"),
    ("thedivision2", "Tom Clancy's The Division 2"),
    ("ghostreconbreakpoint", "Tom Clancy's Ghost Recon Breakpoint"),
    ("ghostreconwildlands", "Tom Clancy's Ghost Recon Wildlands"),
    ("rainbowsixextraction", "Tom Clancy's Rainbow Six Extraction"),
    ("sniperelite4", "Sniper Elite 4"),
    ("sniperelite5", "Sniper Elite 5"),
    ("hitman", "HITMAN World of Assassination"),
    ("hitman3", "HITMAN 3"),
    ("talesofarise", "Tales of Arise"),
    ("greedfall", "GreedFall"),
    ("dyinglightgame", "Dying Light"),
    ("dyinglight2", "Dying Light 2 Stay Human"),
    ("deadisland2", "Dead Island 2"),
    ("stateofdecay2", "State of Decay 2"),
    ("grounded", "Grounded"),
    // ---------------------------------------------------------------- racing / driving
    ("asphalt9", "Asphalt 9: Legends"),
    ("forza", "Forza"),
    ("forzahorizon5", "Forza Horizon 5"),
    ("acs", "Assetto Corsa"),
    ("assettocorsa", "Assetto Corsa"),
    ("contentmanager", "Assetto Corsa"),
    ("content manager", "Assetto Corsa"),
    ("beamng.drive", "BeamNG.drive"),
    ("ets2te", "Euro Truck Simulator 2"),
    ("eurotrucks2", "Euro Truck Simulator 2"),
    ("trackmania", "Trackmania"),
    ("rocketleague", "Rocket League"),
    ("wreckfest", "Wreckfest"),
    ("forzahorizon4", "Forza Horizon 4"),
    ("forzamotorsport", "Forza Motorsport"),
    ("f1_23", "F1 23"),
    ("f1_24", "F1 24"),
    ("f1_25", "F1 25"),
    // Assetto Corsa Competizione ships as "AC2-Win64-Shipping" and "acc.exe".
    ("acc", "Assetto Corsa Competizione"),
    ("ac2", "Assetto Corsa Competizione"),
    ("dirtrally2", "DiRT Rally 2.0"),
    ("dirt5", "DIRT 5"),
    ("wrc", "EA SPORTS WRC"),
    ("automobilista2", "Automobilista 2"),
    ("ams2", "Automobilista 2"),
    ("raceroom", "RaceRoom Racing Experience"),
    ("rfactor2", "rFactor 2"),
    ("rf2", "rFactor 2"),
    ("iracing", "iRacing"),
    ("iracingsim64dx11", "iRacing"),
    ("nfsheat", "Need for Speed Heat"),
    ("nfspayback", "Need for Speed Payback"),
    ("nfsunbound", "Need for Speed Unbound"),
    ("thecrew2", "The Crew 2"),
    ("thecrewmotorfest", "The Crew Motorfest"),
    ("snowrunner", "SnowRunner"),
    ("mudrunner", "MudRunner"),
    ("amtrucks", "American Truck Simulator"),
    ("carxdriftracingonline", "CarX Drift Racing Online"),
    // ---------------------------------------------------------------- sports / fighting
    ("fc24", "EA SPORTS FC 24"),
    ("fc25", "EA SPORTS FC 25"),
    ("fc26", "EA SPORTS FC 26"),
    ("fifa22", "FIFA 22"),
    ("fifa23", "FIFA 23"),
    ("efootball", "eFootball"),
    ("nba2k", "NBA 2K"),
    ("nba2k24", "NBA 2K24"),
    ("nba2k25", "NBA 2K25"),
    ("madden24", "Madden NFL 24"),
    ("ufc5", "EA SPORTS UFC 5"),
    ("golfwithyourfriends", "Golf With Your Friends"),
    ("streetfighter6", "Street Fighter 6"),
    ("tekken8", "TEKKEN 8"),
    ("mk1", "Mortal Kombat 1"),
    ("mk11", "Mortal Kombat 11"),
    ("ggst", "GUILTY GEAR -STRIVE-"),
    ("guiltygearstrive", "GUILTY GEAR -STRIVE-"),
    ("sfv", "Street Fighter V"),
    ("multiversus", "MultiVersus"),
    ("brawlhalla", "Brawlhalla"),
    // ---------------------------------------------------------------- gacha / anime
    ("genshinimpact", "Genshin Impact"),
    ("starrail", "Honkai: Star Rail"),
    ("honkaistarrail", "Honkai: Star Rail"),
    ("zenlesszonezero", "Zenless Zone Zero"),
    ("wutheringwaves", "Wuthering Waves"),
    ("honkaiimpact3", "Honkai Impact 3rd"),
    ("toweroffantasy", "Tower of Fantasy"),
    ("arknights", "Arknights"),
    ("bluearchive", "Blue Archive"),
    ("punishing", "Punishing: Gray Raven"),
    ("nikke", "GODDESS OF VICTORY: NIKKE"),
    ("azurlane", "Azur Lane"),
    ("umamusume", "Umamusume: Pretty Derby"),
    ("girlsfrontline2", "Girls' Frontline 2: Exilium"),
    ("reverse1999", "Reverse: 1999"),
    ("heavenburnsred", "Heaven Burns Red"),
    // ---------------------------------------------------------------- MMO
    ("eso", "The Elder Scrolls Online"),
    ("eso64", "The Elder Scrolls Online"),
    ("gw2", "Guild Wars 2"),
    ("gw2-64", "Guild Wars 2"),
    ("guildwars2", "Guild Wars 2"),
    ("blackdesert", "Black Desert"),
    ("blackdesert64", "Black Desert"),
    ("lostark", "Lost Ark"),
    ("newworld", "New World"),
    ("throneandliberty", "THRONE AND LIBERTY"),
    ("albion", "Albion Online"),
    ("albion-online", "Albion Online"),
    ("runescape", "RuneScape"),
    ("osclient", "Old School RuneScape"),
    ("runelite", "Old School RuneScape"),
    ("tibia", "Tibia"),
    ("maplestory", "MapleStory"),
    ("eveonline", "EVE Online"),
    ("swtor", "Star Wars: The Old Republic"),
    ("dcuniverseonline", "DC Universe Online"),
    // ---------------------------------------------------------------- card / auto battler
    ("mtga", "Magic: The Gathering Arena"),
    ("lor", "Legends of Runeterra"),
    ("runeterra", "Legends of Runeterra"),
    ("marvelsnap", "MARVEL SNAP"),
    ("gwent", "Gwent: The Witcher Card Game"),
    ("masterduel", "Yu-Gi-Oh! Master Duel"),
    ("dotaunderlords", "Dota Underlords"),
    ("teamfighttactics", "Teamfight Tactics"),
    // ---------------------------------------------------------------- party / social
    ("fortnite", "Fortnite"),
    ("robloxplayer", "Roblox"),
    ("robloxplayerbeta", "Roblox"),
    ("vrchat", "VRChat"),
    ("amongus", "Among Us"),
    ("osu!", "osu!"),
    ("osulazer", "osu!"),
    // ---------------------------------------------------------------- VR / sandbox / party games
    ("recroom", "Rec Room"),
    ("gorillatag", "Gorilla Tag"),
    ("beat saber", "Beat Saber"),
    ("beatsaber", "Beat Saber"),
    ("synthriders", "Synth Riders"),
    ("pistolwhip", "Pistol Whip"),
    ("neosvr", "Neos VR"),
    ("teardown", "Teardown"),
    ("peopleplayground", "People Playground"),
    ("tabletopsimulator", "Tabletop Simulator"),
    ("humanfallflat", "Human: Fall Flat"),
    ("gangbeasts", "Gang Beasts"),
    ("fallguys", "Fall Guys"),
    ("fallguys_client", "Fall Guys"),
    ("pummelparty", "Pummel Party"),
    ("overcooked2", "Overcooked! 2"),
    ("ittakestwo", "It Takes Two"),
    ("splitfiction", "Split Fiction"),
    ("chainedtogether", "Chained Together"),
    ("lockdownprotocol", "LOCKDOWN Protocol"),
    // ---------------------------------------------------------------- indie / roguelike
    ("hollow knight silksong", "Hollow Knight: Silksong"),
    ("hollowknight_silksong", "Hollow Knight: Silksong"),
    ("deadcells", "Dead Cells"),
    ("riskofrainreturns", "Risk of Rain Returns"),
    ("cultofthelamb", "Cult of the Lamb"),
    ("isaac-ng", "The Binding of Isaac: Rebirth"),
    ("bindingofisaac", "The Binding of Isaac: Rebirth"),
    ("celeste", "Celeste"),
    ("oriandthewillofthewisps", "Ori and the Will of the Wisps"),
    ("oriandtheblindforest", "Ori and the Blind Forest"),
    ("cuphead", "Cuphead"),
    ("pizzatower", "Pizza Tower"),
    ("ultrakill", "ULTRAKILL"),
    ("deltarune", "DELTARUNE"),
    ("undertale", "Undertale"),
    ("stray", "Stray"),
    ("outerwilds", "Outer Wilds"),
    ("discoelysium", "Disco Elysium"),
    ("pentiment", "Pentiment"),
    ("signalis", "SIGNALIS"),
    ("outlast", "Outlast"),
    ("outlast2", "Outlast 2"),
    ("repo", "R.E.P.O."),
    ("peak", "PEAK"),
    ("schedule i", "Schedule I"),
    ("buckshotroulette", "Buckshot Roulette"),
    ("geometrydash", "Geometry Dash"),
    ("musedash", "Muse Dash"),
    ("adofai", "A Dance of Fire and Ice"),
    ("20minutestilldawn", "20 Minutes Till Dawn"),
    ("hallsoftorment", "Halls of Torment"),
    // ---------------------------------------------------------------- horror
    ("themortuaryassistant", "The Mortuary Assistant"),
    ("devour", "DEVOUR"),
    ("demonologist", "The Demonologist"),
    ("fivenightsatfreddys", "Five Nights at Freddy's"),
    ("poppyplaytime", "Poppy Playtime"),
    ("amnesiarebirth", "Amnesia: Rebirth"),
    ("visage", "Visage"),
    ("madison", "MADiSON"),
    // ---------------------------------------------------------------- simulation / management
    ("cities", "Cities: Skylines"),
    ("planetzoo", "Planet Zoo"),
    ("planetcoaster", "Planet Coaster"),
    ("planetcoaster2", "Planet Coaster 2"),
    ("twopointcampus", "Two Point Campus"),
    ("twopointhospital", "Two Point Hospital"),
    ("jurassicworldevolution2", "Jurassic World Evolution 2"),
    ("farmingsimulator22", "Farming Simulator 22"),
    ("farmingsimulator25", "Farming Simulator 25"),
    ("houseflipper2", "House Flipper 2"),
    ("powerwashsimulator", "PowerWash Simulator"),
    ("flightsimulator", "Microsoft Flight Simulator"),
    ("flightsimulator2024", "Microsoft Flight Simulator 2024"),
    ("x-plane", "X-Plane 12"),
    ("dcs", "DCS World"),
    ("ksp", "Kerbal Space Program"),
    ("kerbalspaceprogram", "Kerbal Space Program"),
    ("besiege", "Besiege"),
    ("scrapmechanic", "Scrap Mechanic"),
    ("trailmakers", "Trailmakers"),
    ("stormworks", "Stormworks: Build and Rescue"),
    ("plagueinc", "Plague Inc: Evolved"),
    ("papersplease", "Papers, Please"),
    ("ts4", "The Sims 4"),
    ("ts4_x64", "The Sims 4"),
    ("thesims4", "The Sims 4"),
    // ---------------------------------------------------------------- asian F2P / mobile ports
    ("crossfire", "CrossFire"),
    ("identityv", "Identity V"),
    ("honorofkings", "Honor of Kings"),
];

/// The suffixes a game appends to its executable and that carry no meaning: the Unreal shipping
/// suffix, the architecture marker and the "client" of a launcher-style process name. They are
/// peeled off one at a time (each intermediate is also a candidate), so
/// "FortniteClient-Win64-Shipping" reaches "fortnite" and "arma3_x64" reaches "arma3".
const STRIPPABLE_SUFFIXES: &[&str] = &["-win64-shipping", "_x64", "-x64", "x64", "64", "client"];

/// The basename as [`GAMES`] is keyed: lowercased, without a directory and without the ".exe".
fn normalise(name: &str) -> String {
    let lowered = name.trim().to_ascii_lowercase();
    let last = lowered.rsplit(['\\', '/']).next().unwrap_or(&lowered);
    last.strip_suffix(".exe").unwrap_or(last).to_string()
}

/// Every key tried for an already-normalised basename, the basename first and then the suffixes of
/// [`STRIPPABLE_SUFFIXES`] peeled off one at a time.
fn candidate_keys(name: &str) -> Vec<&str> {
    let mut out = vec![name];
    let mut cur = name;
    loop {
        let next = STRIPPABLE_SUFFIXES.iter().find_map(|s| cur.strip_suffix(s)).filter(|s| !s.is_empty());
        match next {
            Some(shorter) => {
                out.push(shorter);
                cur = shorter;
            }
            None => break,
        }
    }
    out
}

/// The game a running executable is, or `None` when it is not in the catalogue (a launcher, a
/// browser, an editor, this very app).
///
/// Pure: the same basename always answers the same thing, so it is testable without starting a
/// single process. The exact basename wins first; only then the suffixes of
/// [`STRIPPABLE_SUFFIXES`] are peeled off, so "cs2" never becomes "cs" and "arma3_x64" does reach
/// "arma3".
pub fn catalogue_lookup(basename: &str) -> Option<&'static str> {
    let key = normalise(basename);
    if key.is_empty() {
        return None;
    }
    candidate_keys(&key)
        .into_iter()
        .find_map(|c| index().get(c).copied())
}

/// The catalogue as a lookup table, built once. The presence poll walks every process on the
/// machine every [`POLL_INTERVAL`], so a linear scan over the whole list per executable would be
/// pure waste; the table is built from the same [`GAMES`] the tests check.
fn index() -> &'static HashMap<&'static str, &'static str> {
    static INDEX: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    INDEX.get_or_init(|| GAMES.iter().copied().collect())
}

/// The game of the first catalogue hit among `exes`, or `None`.
///
/// The list is sorted first, so the answer never flickers between polls: two games running at the
/// same time always resolve to the same one, whichever order the process snapshot came out in.
pub fn detect_from(exes: &[String]) -> Option<&'static str> {
    let mut sorted: Vec<&str> = exes.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.iter().find_map(|exe| catalogue_lookup(exe))
}

/// The game running right now, if any. Pure core: [`detect_from`] over [`running_exes`].
pub fn detect() -> Option<&'static str> {
    detect_from(&running_exes())
}

/// The running process of the game (its catalogue name and pid), if any. The same ordering as
/// [`detect_from`], so the presence field and the clips recorder always agree on the game.
pub fn detect_process() -> Option<(&'static str, u32)> {
    detect_process_from(&running_processes())
}

/// Pure core of [`detect_process`]: the first catalogue hit in the sorted list.
pub fn detect_process_from(procs: &[(String, u32)]) -> Option<(&'static str, u32)> {
    let mut sorted: Vec<&(String, u32)> = procs.iter().collect();
    sorted.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    sorted.iter().find_map(|(exe, pid)| catalogue_lookup(exe).map(|name| (name, *pid)))
}

// ---------------------------------------------------------------- Windows: the real thing

/// The executable basenames (lowercased, without ".exe") and pids of the processes running right
/// now. Same snapshot as [`running_exes`], keeping the pid for the clips recorder.
#[cfg(windows)]
pub fn running_processes() -> Vec<(String, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};

    let mut out: Vec<(String, u32)> = Vec::new();
    // SAFETY: as in `running_exes`: an opaque snapshot handle closed on every path, a local
    // PROCESSENTRY32W with its own size set, and a fixed-size szExeFile buffer owned by the frame.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snap, &mut entry);
        while more != 0 {
            if let Some(name) = basename_from_wide(&entry.szExeFile) {
                out.push((name, entry.th32ProcessID));
            }
            more = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    out.sort();
    out.dedup();
    out
}

/// The executable basenames (lowercased, without ".exe") of the processes running right now.
///
/// A Toolhelp32 process snapshot: the same call Discord makes, and the only one that gives the
/// executable name of every process without opening a handle on each. Empty on any failure (no
/// snapshot, no first entry): a failed poll is indistinguishable from "nothing running", which is
/// the safe answer for a presence field.
#[cfg(windows)]
pub fn running_exes() -> Vec<String> {
    let mut names: Vec<String> = running_processes().into_iter().map(|(name, _)| name).collect();
    names.sort();
    names.dedup();
    names
}

/// The basename in a `szExeFile` buffer: up to the first NUL, the last path segment (some builds
/// hand back a full path), lowercased and without the ".exe".
#[cfg(windows)]
fn basename_from_wide(buf: &[u16]) -> Option<String> {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if end == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buf[..end]).to_ascii_lowercase();
    let name = full.rsplit(['\\', '/']).next().unwrap_or(&full);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    if name.is_empty() {
        return None;
    }
    Some(name.to_string())
}

/// Non-Windows: nothing to poll, the feature is Windows-only (as it is in Discord).
#[cfg(not(windows))]
pub fn running_exes() -> Vec<String> {
    Vec::new()
}

/// Non-Windows: nothing to poll, the feature is Windows-only (as it is in Discord).
#[cfg(not(windows))]
pub fn running_processes() -> Vec<(String, u32)> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pid the clips recorder gets is the one of the same game the presence field names, and
    /// the answer does not depend on the snapshot's order.
    #[test]
    fn the_detected_process_carries_the_game_pid() {
        let procs = vec![
            ("steam".to_string(), 10),
            ("cs2".to_string(), 4242),
            ("chrome".to_string(), 77),
            ("cs2".to_string(), 999),
        ];
        assert_eq!(detect_process_from(&procs), Some(("Counter-Strike 2", 999)));
        // Two copies of the same game: the lowest pid wins, always.
        let mut flipped = procs.clone();
        flipped.reverse();
        assert_eq!(detect_process_from(&flipped), Some(("Counter-Strike 2", 999)));
        assert_eq!(detect_process_from(&[("explorer".to_string(), 1)]), None);
        assert_eq!(detect_process_from(&[]), None);
    }

    /// The catalogue itself: lowercase keys, no ".exe", no duplicate keys, every key reachable, and
    /// a sane number of distinct games (the aliases do not count towards it).
    #[test]
    fn games_catalogue_is_well_formed() {
        let mut keys = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for (key, name) in GAMES {
            assert_eq!(*key, key.to_ascii_lowercase(), "{key} must be lowercase");
            assert!(!key.ends_with(".exe"), "{key} must not carry the extension");
            assert!(!key.is_empty() && !name.is_empty(), "{key}");
            assert!(keys.insert(*key), "{key} is listed twice");
            names.insert(*name);
            assert_eq!(catalogue_lookup(key), Some(*name), "{key} must resolve to itself");
        }
        assert!(names.len() >= 300, "only {} games catalogued", names.len());
        assert!(
            names.len() <= 500,
            "{} games catalogued, that is a lot to keep honest",
            names.len()
        );
    }

    /// The aliases people actually have on disk, one per common family.
    #[test]
    fn games_catalogue_lookup_finds_the_common_ones_and_their_aliases() {
        let cases = [
            ("cs2", "Counter-Strike 2"),
            ("csgo", "Counter-Strike: Global Offensive"),
            ("cs16", "Counter-Strike 1.6"),
            ("valorant", "Valorant"),
            ("leagueoflegends", "League of Legends"),
            ("league of legends", "League of Legends"),
            ("lol", "League of Legends"),
            ("dota2", "Dota 2"),
            ("apexlegends", "Apex Legends"),
            ("r5apex", "Apex Legends"),
            ("pubg", "PUBG: BATTLEGROUNDS"),
            ("overwatch", "Overwatch 2"),
            ("destiny2", "Destiny 2"),
            ("warframe", "Warframe"),
            ("teamfortress2", "Team Fortress 2"),
            ("hl2", "Half-Life 2"),
            ("portal2", "Portal 2"),
            ("garrysmod", "Garry's Mod"),
            ("left4dead2", "Left 4 Dead 2"),
            ("rustclient", "Rust"),
            ("dayz", "DayZ"),
            ("arma3", "ARMA 3"),
            ("hearthstone", "Hearthstone"),
            ("diablo iv", "Diablo IV"),
            ("worldofwarcraft", "World of Warcraft"),
            ("wow", "World of Warcraft"),
            ("pathofexile", "Path of Exile"),
            ("pathofexilesteam", "Path of Exile"),
            ("minecraft", "Minecraft"),
            ("javaw", "Minecraft: Java Edition"),
            ("terraria", "Terraria"),
            ("stardewvalley", "Stardew Valley"),
            ("rimworldwin64", "RimWorld"),
            ("factorio", "Factorio"),
            ("satisfactory", "Satisfactory"),
            ("citiesskylines2", "Cities: Skylines II"),
            ("valheim", "Valheim"),
            ("palworld", "Palworld"),
            ("lethalcompany", "Lethal Company"),
            ("phasmophobia", "Phasmophobia"),
            ("deadbydaylight", "Dead by Daylight"),
            ("helldivers2", "HELLDIVERS 2"),
            ("monsterhunterwilds", "Monster Hunter Wilds"),
            ("eldenring", "ELDEN RING"),
            ("sekiro", "Sekiro: Shadows Die Twice"),
            ("darksoulsiii", "DARK SOULS III"),
            ("witcher3", "The Witcher 3: Wild Hunt"),
            ("cyberpunk2077", "Cyberpunk 2077"),
            ("baldursgate3", "Baldur's Gate 3"),
            ("bg3", "Baldur's Gate 3"),
            ("hogwartslegacy", "Hogwarts Legacy"),
            ("starfield", "Starfield"),
            ("fallout4", "Fallout 4"),
            ("fallout76", "Fallout 76"),
            ("skyrimse", "The Elder Scrolls V: Skyrim"),
            ("tesv", "The Elder Scrolls V: Skyrim"),
            ("gtav", "Grand Theft Auto V"),
            ("gta5", "Grand Theft Auto V"),
            ("rdr2", "Red Dead Redemption 2"),
            ("reddeadredemption2", "Red Dead Redemption 2"),
            ("asphalt9", "Asphalt 9: Legends"),
            ("forzahorizon5", "Forza Horizon 5"),
            ("acs", "Assetto Corsa"),
            ("contentmanager", "Assetto Corsa"),
            ("beamng.drive", "BeamNG.drive"),
            ("ets2te", "Euro Truck Simulator 2"),
            ("eurotrucks2", "Euro Truck Simulator 2"),
            ("trackmania", "Trackmania"),
            ("rocketleague", "Rocket League"),
            ("genshinimpact", "Genshin Impact"),
            ("starrail", "Honkai: Star Rail"),
            ("honkaistarrail", "Honkai: Star Rail"),
            ("zenlesszonezero", "Zenless Zone Zero"),
            ("wutheringwaves", "Wuthering Waves"),
            ("toweroffantasy", "Tower of Fantasy"),
            ("fortnite", "Fortnite"),
            ("robloxplayer", "Roblox"),
            ("osu!", "osu!"),
            ("balatro", "Balatro"),
            ("hollowknight", "Hollow Knight"),
            ("hades2", "Hades II"),
        ];
        for (exe, want) in cases {
            assert_eq!(catalogue_lookup(exe), Some(want), "{exe}");
        }
    }

    /// The games the catalogue gained when it was widened: the online titles people actually
    /// leave running, including the ones whose real executable only reaches the catalogue after
    /// the Unreal suffix is peeled.
    #[test]
    fn games_catalogue_covers_the_wider_online_catalogue() {
        let cases = [
            ("uagame", "Arena Breakout: Infinite"),
            ("UAGame-Win64-Shipping.exe", "Arena Breakout: Infinite"),
            ("battlefield2042", "Battlefield 2042"),
            ("bf2042", "Battlefield 2042"),
            ("bf1", "Battlefield 1"),
            ("cod", "Call of Duty"),
            ("codhq", "Call of Duty"),
            ("warzone", "Call of Duty: Warzone"),
            ("escapefromtarkov", "Escape from Tarkov"),
            ("squadgame-win64-shipping", "Squad"),
            ("InsurgencyClient-Win64-Shipping.exe", "Insurgency: Sandstorm"),
            ("huntgame", "Hunt: Showdown"),
            ("FSD-Win64-Shipping.exe", "Deep Rock Galactic"),
            ("thefinals", "THE FINALS"),
            ("marvelrivals", "Marvel Rivals"),
            ("deltaforceclient-win64-shipping", "Delta Force"),
            ("stalker2-win64-shipping", "S.T.A.L.K.E.R. 2: Heart of Chornobyl"),
            ("darktide", "Warhammer 40,000: Darktide"),
            ("narakabladepoint", "NARAKA: BLADEPOINT"),
            ("darkanddarker", "Dark and Darker"),
            ("arcraiders", "ARC Raiders"),
            ("heroesofthestorm", "Heroes of the Storm"),
            ("HeroesOfTheStorm_x64.exe", "Heroes of the Storm"),
            ("SC2_x64.exe", "StarCraft II"),
            ("aoe2de_s", "Age of Empires II: Definitive Edition"),
            ("anno1800", "Anno 1800"),
            ("crusaderkings3", "Crusader Kings III"),
            ("projectzomboid", "Project Zomboid"),
            ("7daystodie", "7 Days to Die"),
            ("arksurvivalevolved", "ARK: Survival Evolved"),
            ("bannerlord", "Mount & Blade II: Bannerlord"),
            ("darksoulsii", "DARK SOULS II"),
            ("armoredcore6", "ARMORED CORE VI FIRES OF RUBICON"),
            ("ghostoftsushima", "Ghost of Tsushima DIRECTOR'S CUT"),
            ("godofwarragnarok", "God of War Ragnarök"),
            ("spider-man", "Marvel's Spider-Man Remastered"),
            ("thelastofusparti", "The Last of Us Part I"),
            ("p5r", "Persona 5 Royal"),
            ("ffxiv_dx11", "FINAL FANTASY XIV Online"),
            ("elitedangerous", "Elite Dangerous"),
            ("b1-win64-shipping", "Black Myth: Wukong"),
            ("shproto-win64-shipping", "SILENT HILL 2"),
            ("acvalhalla", "Assassin's Creed Valhalla"),
            ("farcry6", "Far Cry 6"),
            ("thedivision2", "Tom Clancy's The Division 2"),
            ("dyinglight2", "Dying Light 2 Stay Human"),
            ("forzahorizon4", "Forza Horizon 4"),
            ("f1_24", "F1 24"),
            ("AC2-Win64-Shipping.exe", "Assetto Corsa Competizione"),
            ("iracingsim64dx11", "iRacing"),
            ("nfsunbound", "Need for Speed Unbound"),
            ("amtrucks", "American Truck Simulator"),
            ("fc25", "EA SPORTS FC 25"),
            ("tekken8", "TEKKEN 8"),
            ("ggst-win64-shipping", "GUILTY GEAR -STRIVE-"),
            ("hollow knight silksong", "Hollow Knight: Silksong"),
            ("repo", "R.E.P.O."),
            ("peak", "PEAK"),
            ("schedule i", "Schedule I"),
            ("thesims4", "The Sims 4"),
            ("TS4_x64.exe", "The Sims 4"),
            ("flightsimulator2024", "Microsoft Flight Simulator 2024"),
            ("eso64", "The Elder Scrolls Online"),
            ("gw2-64", "Guild Wars 2"),
            ("blackdesert64", "Black Desert"),
            ("runelite", "Old School RuneScape"),
            ("mtga", "Magic: The Gathering Arena"),
            ("fallguys_client", "Fall Guys"),
            ("beatsaber", "Beat Saber"),
            ("arknights", "Arknights"),
            ("crossfire", "CrossFire"),
        ];
        for (exe, want) in cases {
            assert_eq!(catalogue_lookup(exe), Some(want), "{exe}");
        }
    }

    /// Arena Breakout's launcher and loader are not the game: only the shipping executable counts.
    #[test]
    fn games_catalogue_ignores_the_arena_breakout_launcher() {
        for exe in [
            "gameloader",
            "GameLoader.exe",
            "arena_breakout_infinite_launcher",
            "arena_breakout_infinite_launcher.exe",
            "abinfinite",
            "uagameshipping",
        ] {
            assert_eq!(catalogue_lookup(exe), None, "{exe} is not the game");
        }
    }

    /// The normalisations: the exact basename wins, then the shipping / architecture / client
    /// suffixes come off one at a time. Case and the extension never matter.
    #[test]
    fn games_catalogue_lookup_normalises_case_extension_and_suffixes() {
        // The extension and the case: the OS hands back the name as the game wrote it.
        assert_eq!(catalogue_lookup("CS2.exe"), Some("Counter-Strike 2"));
        assert_eq!(catalogue_lookup("VALORANT-Win64-Shipping.EXE"), Some("Valorant"));
        assert_eq!(catalogue_lookup("DayZ_X64.exe"), Some("DayZ"));
        assert_eq!(catalogue_lookup("PathOfExileSteam_x64.exe"), Some("Path of Exile"));
        assert_eq!(catalogue_lookup("BeamNG.drive_x64.exe"), Some("BeamNG.drive"));
        // Unreal's shipping suffix, then the "client" of a launcher-style process name.
        assert_eq!(catalogue_lookup("FortniteClient-Win64-Shipping"), Some("Fortnite"));
        assert_eq!(catalogue_lookup("fortniteclient-win64-shipping.exe"), Some("Fortnite"));
        assert_eq!(catalogue_lookup("RustClient"), Some("Rust"));
        assert_eq!(catalogue_lookup("R5Apex"), Some("Apex Legends"));
        // A path, when a build hands one back.
        assert_eq!(catalogue_lookup(r"C:\Games\CS2\bin\cs2.exe"), Some("Counter-Strike 2"));
        // Only the trailing "64" comes off: "cs2" stays "cs2", never "cs".
        assert_eq!(catalogue_lookup("cs2"), Some("Counter-Strike 2"));
        // Peeling never empties a key into a match.
        assert_eq!(catalogue_lookup("client-win64-shipping"), None);
    }

    /// Launchers, browsers, editors and this app are not games.
    #[test]
    fn games_catalogue_lookup_never_matches_launchers_or_browsers() {
        for exe in [
            "steam",
            "steam.exe",
            "steamwebhelper",
            "epicgameslauncher",
            "epicwebhelper",
            "discord",
            "discordptb",
            "battle.net",
            "riotclient",
            "riotclientux",
            "bethesdanetwork",
            "ubisoftconnect",
            "goggalaxy",
            "galaxyclient",
            "origin",
            "eaapp",
            "eadesktop",
            "xboxapp",
            "minecraftlauncher",
            "chrome",
            "msedge",
            "firefox",
            "brave",
            "opera",
            "vivaldi",
            "safari",
            "code",
            "devenv",
            "notepad",
            "explorer",
            "spotify",
            "obs64",
            "kumacord",
        ] {
            assert_eq!(catalogue_lookup(exe), None, "{exe} is not a game");
        }
    }

    /// Anything unknown answers `None` instead of guessing.
    #[test]
    fn games_catalogue_lookup_unknown_executables_are_none() {
        for exe in ["", "  ", "mygame2025", "notagame", "a", "game.exe", "cs3", "csgo2"] {
            assert_eq!(catalogue_lookup(exe), None, "{exe:?}");
        }
    }

    /// `detect_from` is the pure core: nothing running, nothing to show.
    #[test]
    fn games_detect_from_an_empty_list_is_none() {
        assert_eq!(detect_from(&[]), None);
        let only_launchers = vec!["steam".to_string(), "discord".to_string(), "chrome".to_string()];
        assert_eq!(detect_from(&only_launchers), None);
    }

    /// The first hit in sorted order, so the answer never depends on the snapshot's order.
    #[test]
    fn games_detect_from_sorts_before_matching_so_it_never_flickers() {
        let a = ["zzz".to_string(), "cs2".to_string(), "explorer".to_string()];
        let b = ["explorer".to_string(), "cs2".to_string(), "zzz".to_string()];
        assert_eq!(detect_from(&a), Some("Counter-Strike 2"));
        assert_eq!(detect_from(&b), Some("Counter-Strike 2"));
        assert_eq!(detect_from(&a), detect_from(&b), "the same set must always answer the same");
        // With two games up, the alphabetically first basename wins, every time.
        let two = ["valorant".to_string(), "cs2".to_string()];
        let flipped = ["cs2".to_string(), "valorant".to_string()];
        assert_eq!(detect_from(&two), Some("Counter-Strike 2"));
        assert_eq!(detect_from(&flipped), Some("Counter-Strike 2"));
    }

    /// The real list comes out of `running_exes` already sorted and deduplicated, but `detect`
    /// works over whatever it is given.
    #[test]
    fn games_detect_over_a_realistic_process_list() {
        let exes = [
            "kumacord".to_string(),
            "steam".to_string(),
            "steamwebhelper".to_string(),
            "explorer".to_string(),
            "cs2".to_string(),
            "discord".to_string(),
        ];
        assert_eq!(detect_from(&exes), Some("Counter-Strike 2"));
    }

    /// The suffix peeling is total: it always terminates and never yields an empty key.
    #[test]
    fn games_candidate_keys_peel_suffixes_one_at_a_time() {
        assert_eq!(candidate_keys("fortniteclient-win64-shipping"), vec!["fortniteclient-win64-shipping", "fortniteclient", "fortnite"]);
        assert_eq!(candidate_keys("arma3_x64"), vec!["arma3_x64", "arma3"]);
        assert_eq!(candidate_keys("cs2"), vec!["cs2"]);
        assert_eq!(candidate_keys("client-win64-shipping"), vec!["client-win64-shipping", "client"]);
    }
}
