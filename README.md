# Achievement Shelf

A desktop widget for Windows that shows your Steam, GOG Galaxy, Ubisoft Connect, EA app, RetroAchievements and Xbox achievements on a set of shelves in the corner of your screen. You pick which achievements sit on the trophy shelf, and new ones appear as you unlock them.

For the PC launchers it reads the achievement data they already store on your PC, so there's no account to connect and nothing to log in to. RetroAchievements, for retro games played in emulators, is optional and needs your username and Web API key. Xbox is optional too, and you sign in with your Microsoft account in your browser.

## Features

- **Trophy shelf:** pick the achievements you're proudest of and arrange them in the order you want.
- **Recent unlocks:** extra rows that fill with your latest achievements and update live while you play.
- **Rarity tiers:** each achievement is coloured by how many players have it: Common, Uncommon, Rare, Epic or Legendary.
- **Platinum:** when you unlock every achievement in a game, the one that completed it gets a Platinum label next to its rarity.
- **Details on hover:** the game's banner, name, achievement description, unlock date and rarity, plus your play time for Steam, GOG, Xbox, Epic, RetroAchievements, PlayStation (PS4 and PS5), RPCS3 and shadPS4 games.
- **Steam, GOG, Ubisoft, EA, RetroAchievements and Xbox together** on one shelf.
- **One game across platforms:** a game you own on more than one platform is listed once in the trophy picker, with each achievement tagged with its platform. Games are matched by name.
- **Export shelves:** make a set of shelves to export, choosing each one's size (Steam showcases, square, wide, banner or your own), which levels go in, the layout, background, title and mark. Post the set to Steam, save it as PNGs, or copy one to paste anywhere. An animated GIF backdrop stays animated when saved or posted.
- **Game shelves:** pick achievements from one game and arrange them on their own rails, in front of the game's store art or a picture of your own. They're saved, so you can export them again whenever you like.
- **Discord status:** optionally show your latest achievement, one you choose, or a slideshow of your trophy shelf, with its game, icon and rarity, in your Discord status.
- **Stays out of the way:** clicks outside the shelf go straight through to your desktop. It can sit behind your windows or stay on top.
- **Updates itself** when a new version is released, then shows what's new.

## Install

1. Download `Achievement.Shelf_<version>_x64-setup.exe` from the [latest release](https://github.com/ConnorKnoetze/achievement-shelf/releases/latest).
2. Run it. Windows may show a SmartScreen warning because the installer isn't code-signed. Click **More info**, then **Run anyway**.

The shelf appears in the bottom-right corner of your screen. Hold the right mouse button on the shelf and pull toward an action to pick it, or right-click and then click one: **Refresh**, **Choose trophies**, **Export**, **Settings** and **Quit**, plus **Remove** when you start over a trophy. The tray icon's menu has:

- **Choose trophies...** to pick the trophy shelf, set its trophy and recent levels and how many achievements fit on each, and hide or show games
- **Export or post to Steam...** to export your shelf and game shelves, and post them to your Steam profile, save or copy them
- **Settings...** for which display the shelf is on, its size, the theme, the size of the app's windows (also Ctrl +, Ctrl − and Ctrl 0 in any of them), and signing in to your accounts
- **Keep above other windows** and **Start with Windows**
- **Refresh** and **Quit**

## Requirements

- Windows 10 or 11
- At least one of Steam, GOG Galaxy, Ubisoft Connect or the EA app installed, signed in, and used on this PC at least once, or a RetroAchievements, Xbox, Epic Games, PlayStation or Rockstar Games account

Steam rarity percentages that aren't stored locally are fetched from Steam's public Web API and cached for a week. Game shelf backdrops for Steam and Rockstar games come from the game's Steam store page (its library art, page background and screenshots), looked up on Steam's public store API by app id and cached for a week; pictures you choose yourself, for a game shelf or behind the main shelf, are copied into Achievement Shelf's data folder. Icons and banners are downloaded from the Steam, GOG, Ubisoft, EA and Rockstar image servers; Ubisoft achievement icons come from the launcher's own files, and Rockstar games use their Steam store art as banners.

EA achievements are read from the EA app's log, which only covers recent sessions: a game shows up once you've played it since the log was last cleared. Achievement Shelf keeps everything it has read, so unlocks stay on the shelf after the log rotates.

RetroAchievements unlocks and rarity come from the retroachievements.org Web API. Your Web API key is kept in Windows Credential Manager. The shelf checks for new unlocks every few seconds while an emulator that supports RetroAchievements is running, every few minutes otherwise, and re-reads your whole library every few hours or when you choose **Refresh**.

Xbox unlocks and rarity come from Xbox Live. Signing in happens on Microsoft's own page in your browser, so Achievement Shelf never sees your password. It keeps only the sign-in token, in Windows Credential Manager. The shelf checks your Xbox games for new unlocks once a minute, and for play time every 15 minutes. Xbox 360 games aren't shown yet.

Rockstar Games achievements (experimental) come from Social Club, because the Rockstar Games Launcher's own files are encrypted. Signing in happens on Social Club's own page, in a window of the app with its own cookies; Achievement Shelf keeps only your Rockstar ID and nickname, in Windows Credential Manager. It reads Grand Theft Auto V and IV, Red Dead Redemption 2, Max Payne 3 and L.A. Noire every half hour, the way the Social Club website does, including the PlayStation and Xbox achievements Social Club tracks for GTA V, Red Dead Redemption 2 and L.A. Noire. Rockstar doesn't support this for other apps and could stop it working at any time. Social Club has no rarity or play time, so rarity comes from Steam's global percentages for the same game on PC (matched by title, from its public achievements page) and from [Exophase](https://www.exophase.com) for consoles, looked up weekly.

Posting the shelf to Steam (experimental) uploads a picture of it as public artwork through Steam Community's own artwork upload page, in a window of the app with its own cookies; you sign in there the first time. Afterwards that window opens your profile's showcase settings, where you choose the Featured Artwork Showcase and the new picture yourself. The picture is always the same size, framed for that showcase (630×354 px as Steam shows it, drawn at twice that so it stays sharp); a shelf that doesn't fit that shape has its levels rearranged in the picture, side by side or on shorter rails, so its achievements are drawn as large as they can be. The exporter can post several pictures at once, each titled with its name. Each new post replaces the last: once every picture in it is up, the shelf pictures Achievement Shelf posted before are deleted, and nothing else in your artwork is touched. Achievement Shelf never changes your profile itself. Steam has no supported way to do this for other apps, so it could stop working at any time.

Showing an achievement on Discord is off until you pick **Latest**, **My choice** or **Slideshow** in **Settings**. To choose one, right-click it in **Choose trophies** and pick **Show on Discord**. Achievement Shelf passes the achievement's name, description, game, rarity, platform and icon address to the Discord app running on your PC, which shows them in your status for as long as Achievement Shelf and Discord are both open. **Latest** skips games you've hidden. **Slideshow** shows each trophy on your shelf in turn, changing as often as you set, from every 10 seconds to every 2 minutes. Icons of games played in emulators and the Bloodborne port come from the game's Exophase trophy page, the one rarity is read from. Ubisoft achievements, and trophies Exophase has no match for, show the Achievement Shelf logo.

Bloodborne trophies earned in the [Bloodborne Windows port](https://github.com/Supermedo/bloodborne_pc) come from its `user	rophies.log`, with the names and icons the port writes on each start (from your own copy of the game). Like the emulators, the port is found once Windows has recorded it being run, or when it runs while Achievement Shelf is open.

RPCS3, shadPS4, Xenia and the Bloodborne port save no rarity, so for games played in them it's looked up on [Exophase](https://www.exophase.com) (the share of its tracked players with each trophy) and cached for a week. When you're signed in to PlayStation and the same game is on your account, Sony's own percentage is used if it's lower.

## Development

You need [Node.js](https://nodejs.org/) and the [Rust toolchain](https://rustup.rs/), plus the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for Windows.

```sh
npm install
npm run tauri dev     # run with hot reload
npm run tauri build   # build installers into src-tauri/target/release/bundle
```

Xbox sign-in runs as Achievement Shelf's Azure app registration, whose client ID is in `src-tauri/src/xbox.rs`. To use another one (a public client for personal Microsoft accounts with the redirect URI `http://localhost` under **Mobile and desktop applications**), set its client ID in the `XBOX_CLIENT_ID` environment variable when building.

Built with [Tauri 2](https://v2.tauri.app/), TypeScript and Vite.

## Releases

Day-to-day work goes on the `dev` branch, which doesn't build anything. To ship, merge `dev` into `main`.

Every push to `main` runs [`.github/workflows/release.yml`](.github/workflows/release.yml), which builds signed installers and publishes them as a GitHub Release. The version is `<major>.<minor>.<run number>`, where major and minor come from `src-tauri/tauri.conf.json`. The release description is the `## Release notes` section of the merged PR's description (see [AGENTS.md](AGENTS.md)).

Installed copies check `releases/latest/download/latest.json` when they start and install newer versions automatically. After an update, the new version shows the release's `## Release notes` section once, in a What's new window (dev builds can preview it from the tray menu). Update packages are signed with a key stored in the `TAURI_SIGNING_PRIVATE_KEY` repository secret. If that key is lost, installed copies can't update again.
