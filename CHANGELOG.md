## v0.10.8

- fix: bump reassarus to 0.2, drop wesl pin
- fix: bump repose-text to 0.39
- fix: pin deterministic wesl
- fix: fold consecutive labeled batches into one undo step
- feat: shape fill gradients
- fix: shape kind wildcard for downstream crates
- feat: shape clip kind end to end
- feat: voice isolation filter
- feat: mirror horizontal and vertical filters
- feat: gate, compressor and limiter audio filters
- feat: solarize, chorus and distortion filters
- feat: invert, chromatic aberration, swirl, edge detect, delay, tremolo, bitcrush, flanger
- feat: subject cutout filter, pitch shift and ring mod audio
- wasm preview: rebuild decode cache when sources missing
- Decode frame grabs at requested size


## v0.10.7

- preview: frame server playback, coarse seeks
- preview: remove stray marker in VideoPreviewPanel
- media: fix subject_segment wasm cfg placement
- media: ML subject segmentation for SubjectBlur filter
- preview: step lagging submits, skip bad grabs
- preview: scale_y, properties search and layout fixes
- preview: revert playhead pacing, adapt buffer size
- filters: BackgroundBlur cutout variant
- preview: pace playhead to published frame
- fix: wasm_export apply_video_filters call sites
- filters: Stabilize variant with per-sample offsets
- preview: fall through to surface on long stalls
- filters: Enhance auto grade variant
- preview: draw surface into canvas rect
- preview: publish slow renders, keep decoders warm
- preview: play through stills without size flicker
- audio: source-map miss is silence, never filesystem
- preview: cross clip boundaries without parking
- preview: hold playhead until master clock catches up
- audio: realtime mixer peak tracking for meters
- preview: hold playhead until master clock catches up
- transform: transparent outside frame, no edge streaks
- preview: live session for shaping, align glyphs, unhide composite text
- edit: roll clip command for edit-point rolls


## v0.10.6

- deps: videoson 0.7.2
- preview: cross clip boundaries without parking
- preview: hold playhead until master clock catches up
- audio: realtime mixer peak tracking for meters
- preview: hold playhead until master clock catches up
- transform: transparent outside frame, no edge streaks
- preview: live session for shaping, align glyphs, unhide composite text
- edit: roll clip command for edit-point rolls
- audio: soloed tracks are the only audible ones
- preview: stop at clip end instead of restarting
- test: curved overlay draws glyphs
- preview: play through clip gaps, last frame at end
- deps: muxfin 0.7.1 export durations
- fix: image stills, text effects, end-of-clip loop
- test: realtime mixer source-map decode
- audio: realtime mixer source-map constructor
- audio: realtime window mixer


## v0.10.5

- preview: split twins share one player clock
- preview: audio clock masters playback
- Revert "preview: correct audio drift to video clock"
- preview: correct audio drift to video clock
- preview: re-assert play during playback
- preview: follow player clock, defer decode in playback
- ui: material icons only, no unicode symbols
- preview: keep play intent, defer background decode
- audio: per-track gain and mixer
- thumbnails: fall back to sequential decode
- preview: reliable text tap target
- preview: don't snap playback emissions
- wasm: sized thumbnail extern signatures
- wasm: resolve preview text scale without native export
- preview: stable seek, text scale, import fix
- decode: keyframe seek and sized thumbnails


## v0.10.4

- preview: wait for player duration before seeking
- preview: seek to 1ms not 0 from ended
- preview: seek surface on scrub
- decode: use baaba 0.4.0 queue bound
- decode: bound baaba inflight frames
- timeline: keep width under representable limit
- timeline: pass width cap into ruler
- timeline: cap width by representable constraints
- preview: align queue pixel cap with panel sizing


## v0.10.3

- android: add preview font shaping actuals
- subtitles: honor ASS styling on wasm
- Update release notes for v0.10.2
- decode: software backend on wasm
- timeline: center solo S glyph
- preview: composite route on wasm
- export: share gif limits via export_shared
- preview: unique font aliases, infallible shaping
- android: handle ACTION_EDIT intents
- export: gif on wasm
- preview: stop copying every frame twice, atomic queue state
- preview: shape overlay text, binary frames, capability filters
- preview: fix playback stall and buffer sizing, route plain video to the player
- preview: one scene revision, one worker, bounded size
- add mp3 writer
- Update release notes for v0.10.1


## v0.10.2

- decode: software backend on wasm
- timeline: center solo S glyph
- preview: composite route on wasm
- export: share gif limits via export_shared
- preview: unique font aliases, infallible shaping
- android: handle ACTION_EDIT intents
- export: gif on wasm
- preview: stop copying every frame twice, atomic queue state
- preview: shape overlay text, binary frames, capability filters
- preview: fix playback stall and buffer sizing, route plain video to the player
- preview: one scene revision, one worker, bounded size
- add mp3 writer
- Update release notes for v0.10.1


## v0.10.1

- No user-facing changes were mentioned since previous release


## v0.10.0

- fix focus crash on return to editor
- restore section gap after reorder
- order advanced controls last
- mask overlay expansion and tracker rotation parity
- path masks rotate in screen space
- fix undo history panel popup crash
- rotated mask rotation in screen space
- control consolidation and recovery autosave
- gif export
- autosave recovery and durable saves
- undo history panel
- rect ellipse mask expansion
- bezier handle dragging and renderer exact mask overlay
- chroma spill and choke
- loudness and limiter
- curved text
- text outline shadow plate ui
- in out range export
- cross track group drag
- track management
- user markers
- slip slide roll edits
- speed curve ripples to fit
- preview renders the render plan
- scope mask keyframes per mask
- clip clipboard and duplicate
- timeline filmstrip thumbnails
- keyboard shortcuts
- multi clip selection
- scene detection auto split
- adjustment layers
- audio denoise
- write colour metadata in exports
- bezier keyframe easing
- share tracking core
- patch every sps copy, muxfin 0.6
- motion tracking for masks
- remove silence
- render legacy mask composition
- speed keyframes recompute clip duration
- freeze ripples every track
- rotate rectangle masks per pixel
- preserve static transform fields
- warp stabilizer
- auto reframe
- stream colour from parameter sets, vp9 sniff
- speed curve presets
- software sps colour, hardware stats
- unify mask transform pivot
- freeze frame
- limited range yuv, colour signalling, baaba 0.3.6
- path masks, mask modes, feather, expansion
- av1 software fallback flag, baaba 0.3.5
- fit and fill framing
- hardware probe status, reusable va readback image
- text animation presets
- bump baaba to 0.3.2
- vignette, posterize, duotone, grain, ducking, exact speed integration, crop fix, apply to all
- blend modes, grading, chroma key, mosaic, blurs, transitions, audio eq, speed ramp, luts, beats
- bump videoson for hevc 4:2:2/4:4:4


## v0.9.7

- fix undo redo sync and export cancel state
- prune stale staged exports
- masks in preview, proxy-fed scrub seek fix
- crop mask text touch edit, ruler scrub
- join clips, mixer pan channel freeze, wasm drain
- preview zoom reset and text drag


## v0.9.6

- fix proxy export undo render bugs
- verbump and strings
- lock videoson to 0.6.2 for VP9 colour
- agree with the software decoder on the H.273 matrix codes
- fill in the decoder config fields the hw decoder now requires
- use the reported colour instead of guessing from frame height
- fix(ci): exclude scoped conventional commits, namespace publish group


## v0.9.5

- Fix fdroid build


## v0.9.4

- ci(android): keep artifacts when Play upload fails
- Update release notes for v0.9.3
- Update release notes for v0.9.2
- Update release notes for v0.9.1
- Update release notes for v0.9.0
- mkv export format support
- flac export support
- fix(subtitles): wire picked font through Repose-only export
- Wire quality settings (#4) and swap less-avc with rusty_h264
- Update release notes for v0.8.5
- choore: reass again
- Update release notes for v0.8.4
- diag(decode): per-band staleness tracking (SWSTALE) vs previous frame
- diag(decode): SW plane/row-hash trace + surface WebCodecs runtime fallback error
- fix the av1 encoder bug
- Update release notes for v0.8.3
- add oled theme, and yml auto-bump types
- remove ACCESS_NETWORK_STATE perm (#29)
- missing output mode calls
- feat: Import progress
- Intent handling (#28)
- rm probe fallback and log it instead


## v0.9.3

- Update release notes for v0.9.2
- Update release notes for v0.9.1
- Update release notes for v0.9.0
- mkv export format support
- flac export support
- fix(subtitles): wire picked font through Repose-only export
- Wire quality settings (#4) and swap less-avc with rusty_h264
- Update release notes for v0.8.5
- choore: reass again
- Update release notes for v0.8.4
- diag(decode): per-band staleness tracking (SWSTALE) vs previous frame
- diag(decode): SW plane/row-hash trace + surface WebCodecs runtime fallback error
- fix the av1 encoder bug
- Update release notes for v0.8.3
- add oled theme, and yml auto-bump types
- remove ACCESS_NETWORK_STATE perm (#29)
- missing output mode calls
- feat: Import progress
- Intent handling (#28)
- rm probe fallback and log it instead


## v0.9.2

- Update release notes for v0.9.1
- Update release notes for v0.9.0
- mkv export format support
- flac export support
- fix(subtitles): wire picked font through Repose-only export
- Wire quality settings (#4) and swap less-avc with rusty_h264
- Update release notes for v0.8.5
- choore: reass again
- Update release notes for v0.8.4
- diag(decode): per-band staleness tracking (SWSTALE) vs previous frame
- diag(decode): SW plane/row-hash trace + surface WebCodecs runtime fallback error
- fix the av1 encoder bug
- Update release notes for v0.8.3
- add oled theme, and yml auto-bump types
- remove ACCESS_NETWORK_STATE perm (#29)
- missing output mode calls
- feat: Import progress
- Intent handling (#28)
- rm probe fallback and log it instead


## v0.9.1

- Update release notes for v0.9.0
- mkv export format support
- flac export support
- fix(subtitles): wire picked font through Repose-only export
- Wire quality settings (#4) and swap less-avc with rusty_h264
- Update release notes for v0.8.5
- choore: reass again
- Update release notes for v0.8.4
- diag(decode): per-band staleness tracking (SWSTALE) vs previous frame
- diag(decode): SW plane/row-hash trace + surface WebCodecs runtime fallback error
- fix the av1 encoder bug
- Update release notes for v0.8.3
- add oled theme, and yml auto-bump types
- remove ACCESS_NETWORK_STATE perm (#29)
- missing output mode calls
- feat: Import progress
- Intent handling (#28)
- rm probe fallback and log it instead


## v0.9.0

- mkv export format support
- flac export support
- fix(subtitles): wire picked font through Repose-only export
- Wire quality settings (#4) and swap less-avc with rusty_h264
- Update release notes for v0.8.5
- choore: reass again
- Update release notes for v0.8.4
- diag(decode): per-band staleness tracking (SWSTALE) vs previous frame
- diag(decode): SW plane/row-hash trace + surface WebCodecs runtime fallback error
- fix the av1 encoder bug
- Update release notes for v0.8.3
- add oled theme, and yml auto-bump types
- remove ACCESS_NETWORK_STATE perm (#29)
- missing output mode calls
- feat: Import progress
- Intent handling (#28)
- rm probe fallback and log it instead


## v0.8.5

- choore: reass again
- Update release notes for v0.8.4
- diag(decode): per-band staleness tracking (SWSTALE) vs previous frame
- diag(decode): SW plane/row-hash trace + surface WebCodecs runtime fallback error
- fix the av1 encoder bug
- Update release notes for v0.8.3
- add oled theme, and yml auto-bump types
- remove ACCESS_NETWORK_STATE perm (#29)
- missing output mode calls
- feat: Import progress
- Intent handling (#28)
- rm probe fallback and log it instead


## v0.8.4

- diag(decode): per-band staleness tracking (SWSTALE) vs previous frame
- diag(decode): SW plane/row-hash trace + surface WebCodecs runtime fallback error
- fix the av1 encoder bug
- Update release notes for v0.8.3
- add oled theme, and yml auto-bump types
- remove ACCESS_NETWORK_STATE perm (#29)
- missing output mode calls
- feat: Import progress
- Intent handling (#28)
- rm probe fallback and log it instead


## v0.8.3

- add oled theme, and yml auto-bump types
- remove ACCESS_NETWORK_STATE perm (#29)
- missing output mode calls
- feat: Import progress
- Intent handling (#28)
- rm probe fallback and log it instead


## v0.8.2

- add Dynamic Theme support (for android)


## v0.8.1

- move pts correction to the baa4ba crate
- fix h265 cros-codecs issue
- chorma speed inc. and deduping
- add monochrome icon
- colorProfile (to fix the mismatched chroma issue)
- change REORDER_DEPTH to 8
- fix h265 parsing (though seek shouldn't work for thumbnails?)


## v0.7.5

- Add h265, vp8, vp9 software decoders


## v0.7.4

- h265 and vp9 (slight) still stutter when exported on my devices, but they might work differently elsewhere so will wait... (though would recommend converting to AV1 always before importing)
- fix h265 decode (though h265 hw decode will be mostly stuttery)
- bump to uniffi 0.32
- Add masks support


## v0.7.3

- Update release notes for v0.7.2
- try fixing freeze for hevc
- fix text not being aligned as intended in export
- add flags for codecs that require hardware acceleration
- linux: hw decode cfg (missed)


## v0.7.2

- try fixing freeze for hevc
- fix text not being aligned as intended in export
- add flags for codecs that require hardware acceleration
- linux: hw decode cfg (missed)


## v0.7.1

- fix mkv support (wire symphonia vid demuxing properly)
- custom font support for text and subs (export)
- move subtitles and frame rate to one column in export
- enable hard subs export
- path to git
- text previews
- subtitles preview rendering
- add an ogg export option


## v0.6.4

- provide an option to select custom resolution & fps on project creation
- sync resolution changes from export screen to preview panel


## v0.6.3

- Display only encoding hw codecs for linux in export UI


## v0.6.1

- Add image support via image crate
- save unified demuxer
- test oxideav
- Add transition out for clips, and also fix few transitions not appearing
- fix mp4 decode skipping frames
- the logic works and runs on web!
- web shenanigans (vid doesn't play, but projectl loads)
- remove thumbnail caching, causes too many issues to preserve (due to wasm)
- fix kotlin
- platform media paths
- going experimental (use my hardware d&e crate (web init too)
- Create rust-toolchain.toml
- replace encoder with less-avc
- Partial hard subs (save, but add soft subs via ass -> srt in muxide fork)
- replace opusic-sys with mousiki (pure rust)
- save
- Fix dual audio clips not being condensed, and also av1 video being not exported correctly with blank space
- Fix video size issue for few mp4s, and opus audio err
- s1
- add text fade out
- base rust functionality with AOL
- add base rust structure
- Clarify Android save workaround in README


## v0.5.15




## v0.5.14




## v0.5.13




## v0.5.12




## v0.5.11

- remove internet perm
- add screenshots and a note in readme


## v0.5.10

- add screenshots and a note in readme


## v0.5.9




## v0.5.8

- fix clipping with speed filters, and other misc fixes
- icons
- hide text on android (font issues)
- fix text bg not being removable
- text transition testing
- Text refactoring 1
- Better desktop transition UX


## v0.5.7

- build parts
- s3
- cont.
- fix build
- transitions work on desktop only, even text
- multi layer overlay test (jvm works, android partial)
- Fix android saving once again!
- add all the boilerplate rel. stuff
- icon
- Transitions, fill blank space with black bg, and fix project load
- Multi track clipping fix for android
- Fix filters for android
- add error track printing
- File saving logic fix
- android URI handling 1
- fix android crash
- Text rendering, and audio export on jvm
- It exports tracks with filters!
- Add import button back
- Much better timeline sync (although it needs to be paused in between)
- add some logging
- add supported format, auto save wiring, android fixes, and others
- Some more UI changes to wire later
- Export screen wiring (UI only)
- It works when video is paused and changes are made (trial 3 for video preview sync)
- trial 2 for video preview sync
- trial 1 for video preview sync
- refactor for mobile first UI
- add panel before refactor
- Add partial project dialog
- Add import button for more files, for a project, and basic audio wiring
- moving b/w tracks works
- Make preview speed actually go in the right direction
- fix clip snaps, and other minor issues
- Undo redo, opacity, and recent projects wiring
- Add icon
- Better timelines
- Text displays somewhat, mediaplayer doesn't react to few changes inbetween
- android impl + setup extends (like )Uuid
- jvm plays, rest -> placeholders
- save copy


## v0.5.6

- s3
- cont.
- fix build
- transitions work on desktop only, even text
- multi layer overlay test (jvm works, android partial)
- Fix android saving once again!
- add all the boilerplate rel. stuff
- icon
- Transitions, fill blank space with black bg, and fix project load
- Multi track clipping fix for android
- Fix filters for android
- add error track printing
- File saving logic fix
- android URI handling 1
- fix android crash
- Text rendering, and audio export on jvm
- It exports tracks with filters!
- Add import button back
- Much better timeline sync (although it needs to be paused in between)
- add some logging
- add supported format, auto save wiring, android fixes, and others
- Some more UI changes to wire later
- Export screen wiring (UI only)
- It works when video is paused and changes are made (trial 3 for video preview sync)
- trial 2 for video preview sync
- trial 1 for video preview sync
- refactor for mobile first UI
- add panel before refactor
- Add partial project dialog
- Add import button for more files, for a project, and basic audio wiring
- moving b/w tracks works
- Make preview speed actually go in the right direction
- fix clip snaps, and other minor issues
- Undo redo, opacity, and recent projects wiring
- Add icon
- Better timelines
- Text displays somewhat, mediaplayer doesn't react to few changes inbetween
- android impl + setup extends (like )Uuid
- jvm plays, rest -> placeholders
- save copy


## v0.5.5

- fix build
- transitions work on desktop only, even text
- multi layer overlay test (jvm works, android partial)
- Fix android saving once again!
- add all the boilerplate rel. stuff
- icon
- Transitions, fill blank space with black bg, and fix project load
- Multi track clipping fix for android
- Fix filters for android
- add error track printing
- File saving logic fix
- android URI handling 1
- fix android crash
- Text rendering, and audio export on jvm
- It exports tracks with filters!
- Add import button back
- Much better timeline sync (although it needs to be paused in between)
- add some logging
- add supported format, auto save wiring, android fixes, and others
- Some more UI changes to wire later
- Export screen wiring (UI only)
- It works when video is paused and changes are made (trial 3 for video preview sync)
- trial 2 for video preview sync
- trial 1 for video preview sync
- refactor for mobile first UI
- add panel before refactor
- Add partial project dialog
- Add import button for more files, for a project, and basic audio wiring
- moving b/w tracks works
- Make preview speed actually go in the right direction
- fix clip snaps, and other minor issues
- Undo redo, opacity, and recent projects wiring
- Add icon
- Better timelines
- Text displays somewhat, mediaplayer doesn't react to few changes inbetween
- android impl + setup extends (like )Uuid
- jvm plays, rest -> placeholders
- save copy


## v0.5.4

- transitions work on desktop only, even text
- multi layer overlay test (jvm works, android partial)
- Fix android saving once again!
- add all the boilerplate rel. stuff
- icon
- Transitions, fill blank space with black bg, and fix project load
- Multi track clipping fix for android
- Fix filters for android
- add error track printing
- File saving logic fix
- android URI handling 1
- fix android crash
- Text rendering, and audio export on jvm
- It exports tracks with filters!
- Add import button back
- Much better timeline sync (although it needs to be paused in between)
- add some logging
- add supported format, auto save wiring, android fixes, and others
- Some more UI changes to wire later
- Export screen wiring (UI only)
- It works when video is paused and changes are made (trial 3 for video preview sync)
- trial 2 for video preview sync
- trial 1 for video preview sync
- refactor for mobile first UI
- add panel before refactor
- Add partial project dialog
- Add import button for more files, for a project, and basic audio wiring
- moving b/w tracks works
- Make preview speed actually go in the right direction
- fix clip snaps, and other minor issues
- Undo redo, opacity, and recent projects wiring
- Add icon
- Better timelines
- Text displays somewhat, mediaplayer doesn't react to few changes inbetween
- android impl + setup extends (like )Uuid
- jvm plays, rest -> placeholders
- save copy


## v0.5.3

- transitions work on desktop only, even text
- multi layer overlay test (jvm works, android partial)
- Fix android saving once again!
- add all the boilerplate rel. stuff
- icon
- Transitions, fill blank space with black bg, and fix project load
- Multi track clipping fix for android
- Fix filters for android
- add error track printing
- File saving logic fix
- android URI handling 1
- fix android crash
- Text rendering, and audio export on jvm
- It exports tracks with filters!
- Add import button back
- Much better timeline sync (although it needs to be paused in between)
- add some logging
- add supported format, auto save wiring, android fixes, and others
- Some more UI changes to wire later
- Export screen wiring (UI only)
- It works when video is paused and changes are made (trial 3 for video preview sync)
- trial 2 for video preview sync
- trial 1 for video preview sync
- refactor for mobile first UI
- add panel before refactor
- Add partial project dialog
- Add import button for more files, for a project, and basic audio wiring
- moving b/w tracks works
- Make preview speed actually go in the right direction
- fix clip snaps, and other minor issues
- Undo redo, opacity, and recent projects wiring
- Add icon
- Better timelines
- Text displays somewhat, mediaplayer doesn't react to few changes inbetween
- android impl + setup extends (like )Uuid
- jvm plays, rest -> placeholders
- save copy


# Changelog

## v0.5.2

- transitions work on desktop only, even text
- multi layer overlay test (jvm works, android partial)
- Fix android saving once again!
- add all the boilerplate rel. stuff
- icon
- Transitions, fill blank space with black bg, and fix project load
- Multi track clipping fix for android
- Fix filters for android
- add error track printing
- File saving logic fix
- android URI handling 1
- fix android crash
- Text rendering, and audio export on jvm
- It exports tracks with filters!
- Add import button back
- Much better timeline sync (although it needs to be paused in between)
- add some logging
- add supported format, auto save wiring, android fixes, and others
- Some more UI changes to wire later
- Export screen wiring (UI only)
- It works when video is paused and changes are made (trial 3 for video preview sync)
- trial 2 for video preview sync
- trial 1 for video preview sync
- refactor for mobile first UI
- add panel before refactor
- Add partial project dialog
- Add import button for more files, for a project, and basic audio wiring
- moving b/w tracks works
- Make preview speed actually go in the right direction
- fix clip snaps, and other minor issues
- Undo redo, opacity, and recent projects wiring
- Add icon
- Better timelines
- Text displays somewhat, mediaplayer doesn't react to few changes inbetween
- android impl + setup extends (like )Uuid
- jvm plays, rest -> placeholders
- save copy

