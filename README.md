# KeySpeak

A Rust PDF reader and rich-text notepad for Windows ARM64 and x64. Both the
frontend and backend are Rust, using native Win32 controls, PDFium, Windows
audio playback, and sherpa-onnx CPU inference. No Python, .NET, WinUI, browser,
or WebView is required at runtime.

## MenuDesign

The approved `FluentDesign2` is merged into `main`. `MenuDesign` keeps its
visual inspiration from [PowerToys Settings](https://github.com/microsoft/PowerToys):
an ambient blue/green/plum gradient, colored navigation icons, layered cards,
rounded dropdown rows, and switch-style settings controls. The empty reader has
a welcome card; the PDF toolbar stays compact and normal reading feedback blends
with the footer. Windows supplies the Segoe Fluent Icons font, with a Segoe MDL2
fallback. No PowerToys artwork or source code is bundled.

Both frontend and backend remain Rust, with no WinUI, XAML, .NET or browser
runtime added. The original native controls still own input, keyboard navigation,
selection and accessibility. Fonts are cached by display scale, and drawing is
event-driven rather than a continuous animation loop.
Windows 11 manages the rounded window corners and Mica-style title-bar backdrop;
older Windows versions keep solid native chrome. High-contrast mode uses Windows
system colors and disables the decorative gradient.

The draggable sidebar, compact responsive PDF toolbar, native keyboard controls,
dialog scrolling and read-along popup remain in place. Rendering is event-driven,
not a continuous animation loop; speech, PDF rendering, model storage and user
profiles are unchanged. The published `v1.0.0` installers predate both Fluent
designs; build this branch with `KeySpeak.bat` to use `MenuDesign`.

Top-level actions live in a named **Menu** at the upper left, with expandable
File, Workspace, PDF View and Notepad groups, plus Voices & Audio, Speech Rules,
Dark Mode and Settings. **Alt+M** opens Menu. A unified current/total page
selector and previous/next page arrows remain centered in the header, with the filename on the right.
Enter a page number and press Enter to jump; Page Up/Down remain available.
Contents selection follows page navigation and reveals the active section.
**Fit to Page** (Ctrl+0) fits both dimensions so the entire page is visible.
The compact playback footer puts
reading information on the left, previous/play/next buttons in the center, and
the active voice to the left of the speed slider and value on the right. The sentence counter and sentence seek bar are
removed. Status text wraps only when needed, without reserving a second footer row.

Design references:
[Windows app structure](https://learn.microsoft.com/en-us/windows/apps/develop/ui/windows-app-sdk-app-structure),
[color](https://fluent2.microsoft.design/color),
[typography](https://fluent2.microsoft.design/typography),
[layout](https://fluent2.microsoft.design/layout) and
[design tokens](https://fluent2.microsoft.design/design-tokens).

Custom rounded surfaces, icon glyphs, focus rings, dropdown chevrons and ambient
gradients use antialiased GDI+. GDI remains for native-control text/compatibility
and final PDF bitmap presentation; custom decoration uses it only as a fallback.
DWM independently handles window corners, title-bar theme and system backdrop.
GDI+ is provided by Windows; no additional UI runtime is bundled.
Decorative window backgrounds are assembled in a temporary offscreen buffer and
presented in one blit to avoid showing intermediate gradient/card drawing; the
buffer is released immediately after painting.

Both architectures pass 68 active Rust tests, formatting, strict Clippy, native
layout/scrolling checks and the Kokoro read-along keyboard/focus checks.

Historical FluentDesign2 measurements on an ARM64 PC with the same two-page sample PDF and window size,
without a speech model loaded (medians of three interleaved runs per build):

| Metric | First Fluent (`bb0f7bc`) | FluentDesign2 (`4aa5af7`) |
| --- | --- | --- |
| Total working set | 37.16 MiB | 37.54 MiB |
| Private working set | 15.46 MiB | 15.55 MiB |
| Measured idle CPU, one core | 0.0% | 0.0% |
| PDF-ready startup | 235 ms | 274 ms |
| Theme change to presentation | 33.0 ms | 33.3 ms |
| Executable size | 5.19 MiB | 5.20 MiB |

Compared with the first Fluent design (`bb0f7bc`), FluentDesign2 adds 19 KiB to the executable.
Private working set increases by 0.09 MiB, with no measured idle-CPU increase.
Startup is 39 ms longer in this test; theme presentation remains within the same
display-frame interval. Larger PDFs and loaded speech models have their own memory
requirements.

## Run and build

Download the installers from the
[latest GitHub release](https://github.com/Muhammad-Rajput-IT-Professional/KeySpeak/releases/latest).
Run `KeySpeak-Setup-arm64.exe` on Snapdragon/ARM PCs, or
`KeySpeak-Setup-x64.exe` on Intel/AMD PCs. Setup installs into
`%LOCALAPPDATA%\Programs\SpeakaloudRust`, adds Start menu shortcuts and an
entry in Windows Installed Apps, and offers an optional desktop shortcut.
The Microsoft Visual C++ runtime is bundled and installed if needed; that
prerequisite may request administrator permission. The app itself installs
for the current user without administrator access.

Run the installed copy from the Start menu; it does not depend on the project
folder. Upgrades and uninstall preserve the separate SpeakaloudRust profile,
including library, reading progress, rules, drafts, caches and downloaded models.
Existing Python app installations are not changed.

The release also includes `KeySpeak-Portable-arm64.zip` and
`KeySpeak-Portable-x64.zip`. Extract the entire archive and run `KeySpeak.exe`;
keep its DLLs and licenses together. Install the matching Microsoft Visual C++
2015-2022 Redistributable if it is not already installed.

Double-click `KeySpeak.bat`. The previous launcher names remain compatible. The launcher builds
the matching architecture if necessary. After building, the EXE runs without
any compiler or SDK.

```powershell
.\rust\Build.ps1 -Architecture arm64 -Test
.\rust\Build.ps1 -Architecture x64 -Test
.\rust\Make-Installer.ps1 -Architecture arm64
.\rust\Make-Installer.ps1 -Architecture x64
```

Portable builds are in `rust\artifacts\win-arm64\` and
`rust\artifacts\win-x64\`. Keep the entire output directory, including DLLs and
licenses. Offline inference needs the matching Microsoft Visual C++ 2015-2022
Redistributable. Source builds install user-local Rust and portable LLVM
tools, without changing the system PATH or requiring Visual Studio.
Intermediates live in `%LOCALAPPDATA%\Speakaloud\build-tools\rust-target`,
outside the project directory.
Installer builds additionally require NSIS 3. Use `-SkipBuild` to package an
existing portable build without rebuilding Rust.

## Reading and speech

The reader includes single-page and continuous views, zoom, word hit-testing,
sentence/word highlights, auto-scroll, library/progress/contents/bookmarks,
0.5x-3x playback, sleep timer, themes, and cloud/Kokoro/Piper voices. Cloud
voices provide actual word boundaries; offline word timings within each
synthesized sentence are estimated, with measured sentence starts.
Scanned PDFs require OCR before reading.

**Voices & Audio** includes all 54 speakers in the shared Kokoro v1.0 bundle
and 187 Piper model variants from the official sherpa-onnx `tts-models`
release. Piper low, medium, high, and extra-low variants are separate entries;
search a name, locale, or quality. Download only the models you want. Kokoro
speakers share one download; Piper models download separately.

Drag the divider to the right of the library/contents sidebar to widen or narrow
it. Its width is saved; shrinking the window preserves room for the reader.
The filename sits at the upper right, with a unified page selector and previous/next arrows centered.
The arrows disable at the first and last pages. Other top actions are grouped in Menu. Fit to Page shows the whole page,
and the contents panel follows page changes. A single click or keyboard selection
in Contents & bookmarks navigates immediately. Stroked PDF text uses bounded
supersampling to avoid PDFium's overly thick minimum-pixel glyph strokes; only
the display-resolution bitmap is retained afterward.
The playback footer stays compact and expands only when
status messages need wrapping; playback is centered and speed plus voice stay on the right.
The library highlights the active document even while browsing other entries.
Hovering over a library row slides an X into view on its left; leaving the row
slides it away. Animation timers stop when the transition finishes.
Closing a row removes it and its saved
position from the library, without deleting the PDF file; reopening starts at
page 1. Menu > Close PDF does the same for the active document. Switching books
or exiting Windows normally continues to preserve reading positions.
The Bookmark position button is removed; automatic progress saving is unchanged.
The Dark Mode menu item toggles light/dark mode and shows the current state with a checkmark.

Double-click a word to read from it. KeySpeak prepares all speakable
sentences on the **current page, previous page, and next two pages** in the
background. The status bar reports preparation progress. A new reading
request takes priority over background synthesis. Prepared full-sentence
audio is reused. Cloud speech seeks using its word-boundary metadata.
For offline voices, clicking inside a sentence synthesizes and caches the
exact suffix instead of cutting into a word using estimated timings.
Sentence starts preserve their audio lead-in and quiet opening phonemes at every speed.
Native silence compression is disabled; only effectively silent trailing audio is shortened.
Kokoro and Piper synthesize at normal speed and Windows applies the selected playback rate,
avoiding phoneme compression during accelerated model inference. Initial uncached
speech still needs synthesis; instant reuse applies once the audio is ready.
Local synthesis writes PCM to an atomic WAV file chunk by chunk, rather than
retaining the entire selection's floating-point samples and a second WAV buffer.
Popup reading stops unrelated background preparation and releases the offline
model once its clip is ready. Speed changes and sentence navigation use that clip
without keeping the model loaded. Uncached inference still temporarily needs
the model and its native working buffers.

Preparation follows the selected voice, speed, prosody, and saved speech
rules. Audio stays on disk, not as four pages of decoded audio in RAM.
Routine cleanup removes audio unused for seven days; **Clear audio cache**
removes it immediately without deleting library entries, rules, drafts, or
models. Offline models unload after preparation finishes when idle, or when
switching to cloud voices.

English voices skip confirmed Arabic-origin text and damaged Arabic-font
glyphs using per-glyph font evidence and embedded Unicode mappings. Genuine
English symbols and transliterated names remain. Cleanup affects speech only:
the PDF stays unchanged and highlighting retains its original geometry.
Arabic and unknown-language voices do not receive English-only suppression.
This filter is built into the application, not a removable pronunciation rule.
The supplied `Arabic_Skipping_Fix_History_and_Reuse_Guide.txt` is retained.

Visual line wraps, including separate text blocks in PowerPoint-exported PDFs,
stay within the same spoken sentence. Paragraph spacing, indentation, bullets,
and sentence punctuation still mark reading boundaries.

## Speech rules and selected text

**Speech Rules** uses a searchable rule list, an editor, and a separate live
test tab inspired by the Android application. Test either all saved rules or
the unsaved editor draft. Text/regex rules support enable/disable, whole-word
and case options, ordering, deletion, and defaults. Preview reads the shown
transformation without applying the rules twice.

With KeySpeak running, select text in another application and press
**Ctrl+Alt+R**. The shortcut reads the selection without bringing the main window
to the foreground or replacing its PDF/notepad. Press it again while reading
or preparing speech to stop; it also stops PDF/notepad playback. A native
context menu over the selection can be dismissed automatically. Change or disable the binding
in **Options**. A conflicting binding leaves the previous shortcut working.

A resizable, maximizable read-along window appears in the center of the primary screen,
and takes keyboard focus automatically. Copied RTF preserves rich-text formatting;
the popup uses theme-readable display colors so copied black/white text stays
visible outside the active highlight, without changing the saved notepad or source.
HTML selections retain basic bold, italic, underline, headings and lists. Plain-text
sources remain plain. Filtering and pronunciation rules still apply to speech,
with sentence/word highlighting and automatic scrolling. It also works while the main window is minimized.
Previous, Pause/Resume, and Next buttons control the selected text, not the
open PDF. Space immediately pauses/resumes; the
Left/Right arrow keys move to the previous/next sentence. Sentence jumps stay within
the selection and reuse the same audio clip. Its speed slider synchronizes with the
main window and saves the selected rate. Speed changes apply to the current audio
without re-synthesizing the selection or restarting the popup. When the slider has
focus, Left/Right adjusts speed instead of changing sentences.
The window closes automatically when reading finishes or stops; closing it
manually stops the speech.

Selection capture uses Windows UI Automation to find selected text and normal
copying to retrieve its rich formatting, with plain-text fallback. Copying
snapshots and restores clipboard formats unless another
clipboard change intervenes. Protected/non-copyable content and applications
at a higher privilege level may prevent capture.

## Notepad, shortcuts, and data

The native rich-text notepad supports formatting, headings, automatic lists,
Unicode, RTF/text import/export, legacy formatting tags, autosave, and
cursor/double-click reading.

| Shortcut | Action |
|---|---|
| Ctrl+O | Open PDF |
| Space, outside text fields | Play/pause |
| Left/Right | Previous/next sentence |
| Page Up/Page Down | Previous/next page |
| +/-; Ctrl+0 | Zoom; fit width |
| Ctrl+B/I/U in Notepad | Bold/italic/underline |
| Ctrl+S in Notepad | Save |
| Ctrl+Enter in Notepad | Read from cursor |
| Ctrl+Alt+R, configurable | Read selected text; stop active speech |

The profile remains `%LOCALAPPDATA%\SpeakaloudRust` for upgrade compatibility,
as do the internal installation directory and registry identity. Setup replaces
the old executable and shortcuts with KeySpeak without resetting any data.
Legacy library, settings,
rules, and drafts are imported only into missing destination files. Existing
installed applications and their profiles are not removed by this project's
source cleanup. Compatible native models may be reused read-only; downloads
and model deletion affect Rust-owned models only.

For isolated tests, set `SPEAKALOUD_RUST_DATA_DIR` to another directory.
An isolated profile does not import legacy data unless
`SPEAKALOUD_LEGACY_DIR` is explicitly supplied.

## Historical ARM64 comparison

Three rotating-order trials per application: the same 528-page PDF, pages
5-13, dark single-page view, collapsed sidebar, 1600x1000 windows, exactly
1197 pixels of PDF paper width, isolated profiles, and warm OS file cache.
These medians predate the four-page speech preparation feature.

| Metric | Installed Python | WinUI/C# | Rust/Win32 |
|---|---:|---:|---:|
| Private resident RAM after navigation | 105.3 MiB | 218.9 MiB | 13.7 MiB |
| Total working set after navigation | 158.0 MiB | 355.3 MiB | 35.8 MiB |
| CPU for eight page changes | 1.094 s | 1.750 s | 0.125 s |
| Elapsed time for eight page changes | 1.437 s | 1.762 s | 0.612 s |
| Window visible, **not PDF-ready** | 1.298 s | 0.350 s | 0.083 s |

Painted page completion and saved final page were checked. Original profiles
and executable hashes were unchanged. Timings include external input/capture
overhead; differences below 0.1 seconds are not decisive. These measurements
cover PDF navigation, not active inference, and compare implementations
rather than languages in isolation.
