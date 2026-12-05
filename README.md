# TTC Reborn: Talking Tom Camp server

A game server for **Talking Tom Camp 1.8.16** (Android), written from scratch in Rust.
The official servers are long gone. This project brings the game back to a playable state.

**Created by Scleroz.** Discord: `Sclerozi` or `scleroz`.
If you use this code, please keep the credit, mention the author and give the repo a ⭐.

💬 **Questions or need help?** If you want to know how something works or need help with anything,
message me on Discord: `Sclerozi` or `scleroz`.

> Fan project, not affiliated with Outfit7. No game files (APK, libraries, assets) are included,
> you need your own copy of the original APK. Please don't sell access to it.

## What works

- Registration, player keys, request signing (DH/AES, HMAC MD5), saves in SQLite
- Tutorial, building and upgrades, resources and generators, obstacles and their regrowth
- Troops, pranks, laboratory, heroes, quests, gift boxes, beaver dam
- Campaign: all 6 episodes, attack and defense missions, stars and loot
- Challenge battles against reconstructed camps, medals and rank
- Bot raids on your camp, defense log, revenge, attack history, battle replays
- Leaderboard and visiting camps from it

Most rules are read directly from the game's own code (`server/data/apk-*.json`).
The camps of campaign missions are **rebuilt by hand from 2018 gameplay videos**, they are not the original maps.

## What is left

1. **Firebase replacement.** Clans, team chat, team events and online status used Firebase Realtime Database.
   None of this is implemented yet (only an empty team search).
2. **Hosting.** Put the server on a VPS with a domain and HTTPS and point the client there
   (the client patch currently targets `127.0.0.1:8080`).
3. **Real multiplayer.** Battles against real players' camps, their attacks in your defense log
   (with replays), a leaderboard of real players.
4. Smaller things: ad reward buttons (there are no ads), in app purchases, push notifications.
   Campaign camps and some prices could be made closer to the original by checking more gameplay videos.

## How to run

Requirements: Windows, Rust, Python 3.13 (with `capstone` and `pyelftools`), Java 21, Android SDK, BlueStacks or an Android device.

1. Put the original `talking-tom-camp-1-8-16 (1).apk` (SHA256 `768c7c2e…c72c3`) in the repo root
   and `apktool.jar` in `.tools/`. Decode the APK with apktool into `.tools/apk-decoded`
   and disassemble its dex files with baksmali into `.tools/apk-smali` (`smali_classes3` is patched).
   Install `capstone` and `pyelftools` into `.tools/python` (`pip install --target .tools/python …`).
2. Build the client: `./tools/build_test_client.ps1` makes `build/talking-tom-camp-revival-test.apk`.
   It redirects the game to the server and fixes the game's built in data
   (campaign teaser troops, obstacle prices, map bounds). The original APK alone will not work.
3. The server needs `runtime/apk-default-profile.json`, the starting camp exported from the game itself
   (`./tools/build_test_client.ps1 -ExportSeed`, see `tools/native_seed_export.c`).
   `runtime/client-constants.json` (protocol constants) is extracted automatically on the first start.
4. Start the server with `Start server.cmd` or `./tools/start_local.ps1`
   (health check: <http://127.0.0.1:8080/healthz>), install the APK and play.

Settings: `TTC_BIND` (default `127.0.0.1:8080`) and `TTC_DATA_DIR` (default `runtime`).
Tests: `cargo test --locked --manifest-path server/Cargo.toml`.

`tools/` also holds the scripts that extracted the game rules from the APK (`extract_*.py`)
and checks of the protocol and the game code (`verify_*.py`, `smoke_protocol.py`).

## Кратко по-русски

Собственный сервер Talking Tom Camp 1.8.16 на Rust. **Автор: Scleroz** (Discord: `Sclerozi` или `scleroz`).
Работает почти вся одиночная игра: стройка, войска, пранки, герои, кампания, бои, рейды, реплеи, таблица лидеров.
Осталось: замена Firebase (кланы и чат), выкладка на VPS с HTTPS и настоящий мультиплеер.
Если используешь код, укажи автора и поставь ⭐.
💬 Есть вопросы, как что работает, или нужна помощь? Пиши в Discord: `Sclerozi` или `scleroz`.
