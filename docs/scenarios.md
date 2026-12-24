# Usage scenarios, theme/accessibility behaviour and UI test tooling

Working notes for real-world use of `liquidglass-overlay` / `GlassOverlay` beyond the
benchmarks in `performance.md`: what users will actually put the glass over, what
can break, which system preferences matter, and what existing tools are worth using
for theme / UI tests. Measured or inspected on 2026-12-24; treat unchecked items
as open work, not as claims.

## Already verified (so not repeated below)

- Two outputs with different DPI (2560×1600 @ 200 %, 2560×1440 @ 125 %, negative
  desktop Y); DXGI and WGC monitor capture on both; per-output placement.
- HDR float mirror + FP16 scRGB output swap chain exercised via `--hdr-output force`;
  no real HDR display available.
- Capture-loss recovery (display mode change / lock / simulated loss), WGC window
  capture, capture exclusion (`WDA_EXCLUDEFROMCAPTURE`).
- Echo filter: real changes under the overlay are kept, the overlay's own
  presentation and other capture-excluded windows are dropped (fixed frozen glass
  and stale IME candidate baking).
- Two overlapping overlays: idle when static, do not wake each other, upper glass
  occludes lower glass; not nested refraction.
- Refresh-locked / adaptive pacing at 60 Hz and 120 Hz primary; 100 Hz secondary
  follows the primary's composition cadence. Display-side scanout not measured.

## Real-world usage scenarios

Priority is a guess at user impact × likelihood. "Test idea" is what a repeatable
check would do, not what has been run.

### 1. Input, hit-testing and z-order (desktop overlay)

| Scenario | Risk | Current state / test idea |
|---|---|---|
| Clicking through the glass to the app underneath | The overlay used to be one hit-test rectangle including the shadow margin, and `WS_EX_TRANSPARENT` without `WS_EX_LAYERED` did not pass clicks across processes. | **Done:** the overlay window is now two windows — a visual `WS_EX_LAYERED \| WS_EX_TRANSPARENT` DirectComposition window that never takes mouse input, and an invisible input window whose region (`SetWindowRgn`) is the panel's rounded rectangle (`HitRegion`). Verified with real `SendInput` clicks: panel centre is intercepted by the overlay, the shadow margin and corners pass through, `--click-through` passes the panel centre too; swap-chain pixels unchanged. |
| IME candidate box, touch keyboard, handwriting panel | Topmost z-order decides whether the candidate box is above or below the glass; echo filter only prevents stale copies. | Manual checklist: Chinese/Japanese input while typing under and next to the panel, candidate moved/resized, Esc cancel; on-screen keyboard. |
| Start menu, quick settings, notification centre, taskbar flyouts, Alt-Tab / Task View, context menus, tooltips, Snipping Tool | Same topmost band; a `WS_EX_TOPMOST` overlay can cover system UI or sit behind an active topmost app. | Manual / scripted matrix with `Win+L`? no — Win key, Alt-Tab, right-click, hover tooltip, Win+Shift+S. Check focus is never stolen (`WS_EX_NOACTIVATE` already set). |
| UAC secure desktop, lock screen, other virtual desktops | Overlay is not on the secure desktop (expected); capture stops and must recover on return. | Lock / unlock, UAC prompt, virtual desktop switch, fast user switching; expect capture-loss path to recreate. |
| Other topmost apps (PiP video, game overlays, screen dimmers, magnifier, screen-recording borders) | Mutual occlusion and capture interaction. | Place overlay with a PiP video, Steam/Discord/GeForce overlay, f.lux-like dimmer. |
| Dragging the panel to another output | Capture source is chosen at start-up (`Source` -> output N / monitor N / window) while `move_panel_to` only moves the window: the glass would sample the old output at the new desktop position. | Move to the secondary output while running and inspect; either re-open the source on the new output or reject / document cross-output moves. Also check per-output DPI scale is not recomputed on move (scale is computed once at construction). |
| Panel clipped at an output edge / partially off-screen | Blur ROI clamp, shadow cutoff. | Move to each edge/corner, check screenshot and stats. |
| Hover, cursor shape, drag-and-drop, scroll wheel, precision touchpad, pen/touch | Interactive panels (`click_through = false`) and future glass controls. | With click-through working, cursor/hover/wheel/drag must reach the app below; if glass controls become interactive, hit-test per control and pen/touch. |
| Accessibility of interactive controls | `GlassOverlay` is a decorative tool window (no taskbar / Alt-Tab / focus). In-app `GlassControl` owners must supply UIA names, roles, focus visuals, keyboard order. | Accessibility Insights for Windows / Narrator / UIA tree; tab stops test. |

### 2. Backdrop content and capture source

| Scenario | Risk | Test idea |
|---|---|---|
| Ordinary windows: browsers/Electron, WinUI 3 with Mica, WPF, WinForms, GDI, Windows Terminal | Rendering looks different but capture is uniform composed desktop; Mica windows are already translucent. | Visual sanity over each kind; check echo filter while typing/scrolling inside each. |
| Fullscreen borderless video / games; exclusive fullscreen mode switch | Mode switch causes capture loss; exclusive fullscreen may be captured or black depending on flip path. | Play fullscreen video and a borderless game; Alt+Enter exclusive fullscreen; verify recovery and time to first frame after. |
| DRM / protected playback (Netflix, Prime Video, some banking/enterprise windows) | Protected surfaces are not returned to desktop duplication (usually black); glass over black looks wrong and cannot be "fixed" with public APIs. | Play protected content under the panel; document as known limitation; consider degrade-to-solid / hide option. |
| Animated / video wallpaper, live tiles, desktop widgets | Backdrop changes every frame, so `OnDemand` renders every frame too (no dirty-rect coalescing across frames). | Measure sustained GPU/CPU with a video wallpaper; consider a frame-rate cap or static-blur reuse policy. |
| HDR display, 10-bit output, HDR toggle while running, Night light, colour filters | HDR output path exists but only forced on SDR; colour filters/Night light apply after composition. | Real HDR monitor run (still open); toggle HDR in Settings while running; toggle Night light. |
| Mixed refresh-rate outputs | Composition cadence follows the primary output (100 Hz secondary got 8.33 ms ticks under a 120 Hz primary). Physical scanout on the 100 Hz panel is unverified. | `IDXGISwapChain::GetFrameStatistics` or high-speed camera if available. |
| Screen capture / screen sharing / recording / screenshots | `WDA_EXCLUDEFROMCAPTURE` hides the overlay from screenshots, Teams/Zoom/OBS and the Snipping Tool — intended for the backdrop, but users may report "my glass is missing from my screenshot". With `--no-exclude` the overlay captures itself unless the source is WGC-window or the echo filter breaks the loop. | Check Snipping Tool, OBS, Teams/Zoom screen share, PrintScreen; document both modes. |
| Protected/enterprise capture policies | Some EDR/DLP or remote-session setups restrict duplication or display-affinity; RDP/VDI may not support DXGI duplication the same way. | RDP session, Hyper-V/VMware/VDI if available; fallback WGC. |

### 3. Lifecycle, devices and power

| Scenario | Risk | Test idea |
|---|---|---|
| Display hot-plug / dock / undock / monitor power / resolution / refresh / orientation / scale / HDR change | Existing capture-loss path recreates capture and recentres, rebuilds HDR swap chain on HDR change. | Scripted resolution / refresh / HDR toggles (`ChangeDisplaySettingsEx`) with recovery assertions; check panel pinned position is restored. |
| GPU driver reset / TDR (`DXGI_ERROR_DEVICE_REMOVED`, `DXGI_ERROR_DEVICE_RESET`), driver update, hybrid GPU switch | `GlassOverlay` recovers capture loss but has no device-lost rebuild of `Device` / renderer / overlay. | Trigger TDR (test tool / driver update) and inspect error returned; add rebuild if missing. |
| Sleep / resume, lock / unlock, fast user switching, session disconnect | Capture loss on resume/lock; overlay should not stay on stale frame. | Power sleep/wake 2 cycles; lock 30 s; check capture recovery timing. |
| Multiple overlays in one process and across processes; multi-monitor + mixed DPI | Already partly tested (two overlays, two outputs). | Matrix: two overlays on one output + one on the second; memory and GPU totals. |
| Long-running soak | Handle / DWM / D3D resource leaks, GPU timer readback, working-set growth. | 8 h run with idle and periodic motion; sample working set, handles, GPU memory, `present_gaps_ms`. |
| Battery / power saver / energy recommendations | `RefreshLocked` runs a glass pass every refresh even when static; on battery this should respect power state / user settings. | Test on battery / efficiency mode; consider auto-switching to OnDemand. |
| Cold start, exit, restart, startup folder | First-frame latency, black flash, leftover windows / handles on kill. | Time to first presented frame; terminate and verify no orphan window/handle. |

### 4. Themes, accessibility and visual legibility

These are the "theme" cases most likely to be asked about for a public library.
`liquidglass_overlay::prefs::SystemPreferences` reads the listed preferences through
public APIs; `Config::respect_system_preferences` (default on) applies opaque solid
fill for transparency off / high contrast (high contrast also removes the shadow)
and reduced-motion behaviour for `Pacing::Adaptive`; changes apply live on
`WM_SETTINGCHANGE` / `WM_THEMECHANGED`; CLI `--ignore-system-prefs` forces live glass.

| Preference | Where Windows stores it | Expected behaviour for a production glass library | Current state |
|---|---|---|---|
| Light / dark app & system theme | `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize` `AppsUseLightTheme`, `SystemUsesLightTheme`; `WM_SETTINGCHANGE` (`ImmersiveColorSet`) | Tint / rim / shadow settle per theme; react live to change | `AppsUseLightTheme` is read for the solid fallback colour (dark `#202020` / light `#F3F3F3`); live glass material still uses fixed tint/rim |
| Contrast themes (Aquatic, Desert, Dusk, Night sky) | `SystemParametersInfo(SPI_GETHIGHCONTRAST)` (`HIGHCONTRASTW`); Settings > Accessibility > Contrast themes | Opaque or near-opaque fallback, disable refraction; system-colour rim; target text contrast ≥ 4.5:1 | Detected (`SystemPreferences::high_contrast`): opaque fill with system `COLOR_WINDOW` colour, no shadow, no blur; live reaction via `WM_SETTINGCHANGE`/`WM_THEMECHANGED`. Contrast ratio not yet measured with a test card |
| Transparency effects off | `Personalize\EnableTransparency` = 0 / `UISettings.AdvancedEffectsEnabled` | Reduce to opaque material as Windows does for Mica/Acrylic | Read (`transparency_enabled`); opaque theme surface fill, no blur/redraw on backdrop changes. Dev machine has it set to 0, so default CLI run now shows the solid fallback; `--ignore-system-prefs` shows live glass |
| Animation effects / reduced motion off | `SystemParametersInfo(SPI_GETCLIENTAREAANIMATION)`; `UISettings.AnimationsEnabled` | No spring/slide motion; snap repositioning; `Adaptive` behaves like static or skips animations | Read (`animations_enabled`, `ui_effects_enabled`): `Pacing::Adaptive` does not extend refresh-locked pacing on a move when reduced motion applies. Dev machine reports `animations=false`; explicit `set_paced(true)` is still honoured |
| Text scaling / Magnifier / DPI | Settings > Accessibility > Text size, per-monitor DPI | Physical pixel layout stays crisp; in-app controls honour text scale | DPI scaling done for overlay; text scaling in in-app controls untested |
| Colour filters / Night light / high contrast pointer | Settings > Accessibility > Colour filters; Night light | Applies post-composition in DWM for overlays; don't encode information in colour alone | Not tested |
| System accent colour / transparency toggle while running | `WM_SETTINGCHANGE` / `WM_DWMCOLORIZATIONCOLORCHANGED` | Optional system-tinted material updates live | Preferences re-queried on `WM_SETTINGCHANGE` / `WM_THEMECHANGED` (verified structure; live toggle not scripted); accent colour not used |

Contrast check method: render a deterministic test card behind the glass (pure
white, pure black, saturated primaries, grey ramp, 12 pt CJK + Latin text), capture
`--shot`, and measure the worst-case WCAG contrast ratio of text over the panel
(target ≥ 4.5:1 for body text). Run the same card under each contrast theme and
with transparency off.

Dev machine state captured during this survey (for reproducibility):
`AppsUseLightTheme=0`, `SystemUsesLightTheme=0`, `EnableTransparency=0`,
`HighContrast Flags=126` (high contrast off, hotkey active), `animations=false`,
`uiEffects=true`.

## Existing test scripts / tools (survey)

No maintained off-the-shelf repository provides a ready-made "theme matrix visual
regression" harness for native Windows desktop overlays. The useful pieces:

| Tool | What it gives you | Fit for this project |
|---|---|---|
| Microsoft **WinApp CLI** `winapp ui` (official, 2026) — `inspect`, `screenshot`, `click`, `invoke`, `search`, `set-value`, `record` | UI Automation tree dump, element interaction, window screenshots/video, CI-friendly commands for Win32/WPF/WinForms/Electron/WinUI | Best scriptable UIA/screenshot layer for `inapp-demo` and future glass controls; no built-in theme switching or pixel diff |
| **FlaUI** (MIT, .NET; UIA2/UIA3), **Robot Framework FlaUI**, **Katalon Studio** (FlaUI-based), **pywinauto**, **Appium Windows Driver / WinAppDriver** | Classic desktop object-based automation and assertions; record/playback in Katalon | Good for driving Windows Settings / app controls and asserting UIA state; theme-agnostic, needs our own visual checks |
| **Accessibility Insights for Windows** (Microsoft, open source) | Live Inspect, FastPass automated checks (60+), Tab stops test, contrast checker, UIA events | Best manual/semi-automated tool for contrast, high-contrast theme and screen-reader checks |
| Classic Windows SDK tools: **Inspect**, **UIA Verify**, **AccEvent** | UIA property/pattern inspection and verification | Legacy fallback for debugging UIA exposure |
| **SikuliX**, **Airtest**, **Sakuli**, **pyui-automation** | Image-recognition GUI automation; screenshot compare / OCR | Cross-app visual checks without code hooks; heavier runtime (Java/Python), sensitive to theme/resolution; useful for ad-hoc visual regression, not ideal in CI |
| **Playwright** emulation (`colorScheme`, `reducedMotion`, `forcedColors`, `contrast`) + web visual regression tools (`@public-ui/visual-tests`, BackstopJS, Chromatic) | Emulated theme / forced-colors / reduced-motion and screenshot baselines | Web/WebView2 content only; does not drive DWM or a native overlay. Useful if a browser-hosted demo is added |
| PowerShell theme helpers (e.g. `windows-theme` module; registry edits) | Switch `AppsUseLightTheme`, `SystemUsesLightTheme`, `EnableTransparency`; high contrast via `HKCU\Control Panel\Accessibility\HighContrast` / `SPI_SETHIGHCONTRAST` | Use for an opt-in theme matrix that snapshots and restores the previous settings; some changes need `WM_SETTINGCHANGE` broadcast or sign-out. Never auto-run on a developer's live desktop |
| Our own hooks in this repo | `--shot PATH` (RGBA8 swap-chain capture), `--dump-mirror`, `--stats`, `--simulate-lost-after`, `--output`, `--scale`, `--pacing`, core golden images (8) | Already enough for deterministic backdrop tests; missing: synthetic test-card window, theme/DPI matrix script, pixel-diff helper, UIA checks |

Microsoft's accessibility testing guidance recommends Accessibility Insights
first, legacy Inspect/UIA Verify for deeper UIA work, and testing under every
contrast theme with a contrast-ratio check for visible text (WCAG 2.2 G18).

## Recommended next steps (priority order)

1. **Input hit-testing:** done — two-window hit-testing (layered+transparent
   visual window + rounded-rect `SetWindowRgn` input window), real-click verified.
   Optional follow-up: an automated in-CI regression needs an interactive desktop,
   so the click test stays a manual/opt-in script.
2. **System preference policy:** done — `SystemPreferences`, `Config::respect_system_preferences`,
   opaque `P7` fallback, reduced-motion pacing, live `WM_SETTINGCHANGE` refresh,
   CLI `--ignore-system-prefs`; solid fallback verified on the dev machine
   (transparency off). Remaining: scripted high-contrast toggle + contrast-ratio
   test card.
3. **Theme / DPI test harness (opt-in, not in CI):** synthetic test-card backdrop
   (white / black / saturated / checkerboard / text) + snapshot-and-restore theme
   switch + `--shot` captures per state + pixel diff against baselines.
4. **Device-loss and cross-output moves:** rebuild on `DEVICE_REMOVED`/`RESET`;
   define whether `move_panel_to` across outputs is rejected or re-opens the
   capture source and recomputes DPI.
5. **Manual/scripted checklist:** IME candidate box, Start/Alt-Tab/taskbar flyouts,
   UAC/lock, fullscreen video/game, DRM video, RDP, Snipping Tool/screen share,
   Accessibility Insights + contrast check.
6. **Soak / power:** 8 h idle+motion, battery saver, animated wallpaper
   sustained-load measurement.