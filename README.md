# سهم · Sahm

مدير تحميلات سريع لويندوز، بيقسم كل ملف على كذا اتصال في نفس الوقت.

A fast download manager for Windows, built with Tauri and Rust.

- Multi-connection downloads with pause and resume
- Video sites through yt-dlp (qualities, playlists, subtitles, MP3)
- Queue, schedule, speed limits, sleep/shutdown when done
- Chrome extension that hands downloads to Sahm
- Updates itself from this repo's releases

**Download:** grab `Sahm_x.y.z_x64-setup.exe` from [Releases](../../releases/latest).

## Build

```powershell
npm install
npx tauri build
```

Publishing a release (needs the signing key): see `release.ps1`.
