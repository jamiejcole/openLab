# Video effects and blend modes

The model, maths, ranges, packing and shader of video effects and blend modes. Nothing draws with them yet: the engine sends them (below), but the stage host ignores `look` and `effect_ramp` and its `hello` says that it draws none, so every such cue plays plain with a notice.
- Model: `picture_effects` and `blend_mode` on Video and Text cues (core `picture.rs`), `picture_effects` on a Fade with a tick per number (`Effect::ticked`). One catalogue, core's `effects/catalogue.rs`; `effects/catalogue_tests.rs` here holds its names, order and ranges to `effects::ranges` and `BlendMode`.
- A list holds one medium's effects: `Effects::repair` removes the others. The stage host gets `Effects::drawable` alone.
- One source for the shader: `shaders/effects.wgsl`; the same maths in Rust is the reference the tests trust (`Chain::apply`, `BlendMode::composite`). Change both together.
- `shaders/generated/` holds `naga`'s Metal and Direct3D (shader model 5.0) texts; a test fails when they are stale (`OPENLAB_WRITE_SHADERS=1` rewrites them). `naga` is a dev-dependency only.
- Parameters are fitted to `effects::ranges` in `Effect::op` alone. An effect at its neutral values becomes no operation; `Chain::is_plain` means the plain draw is to be used, which is what keeps it bit for bit.
- At most 8 operations: affine colour (colour, exposure, tint, invert, temperature), power (gamma), key, shutter. Arithmetic is on stored values, on straight colour, clamped after each.
- A mode other than Normal is blended in the shader with a copy of what is below, then drawn with the usual premultiplied "over": `below + (B - below) x alpha x opacity`. The backdrop is taken as opaque, so what draws it must be too.
- The shader reads single texels and filters them itself (`naga`'s Direct3D samplers need more than shader model 5.0).
## The engine side (`engine/src/stage.rs`, `control/pictures/effects.rs`, `control/pictures.rs`)
- A picture's `look` is part of its `load`: `Effects::drawable` and the blend mode (`drawn_look`). `follow_picture_geometry` compares and sends it with the geometry after every edit, for loaded, playing, held-back and preview pictures; a picture opened ahead is put right as its run takes it. The cue engine's `SetEffects` and `SwitchEffect` of a picture therefore send nothing.
- Whether they go out is decided in the supervisor alone (`Supervisor::picture`), as only it knows which stage host a line is written to: one whose `hello` lacks `effects` gets the same messages with no look and no `effect_ramp`. The control thread always sends all.
- Values a Fade moves are one path with the geometry's (`Live::ramps` by `LevelParam`: `ramp_picture`, `seed_picture_ramps`, `Live::messages`), so a restart, a late load, a seek and a device move keep them. They go by the medium of the effect's kind, never by id. A switch or choice has no ramp: the look has it.
- A changed list (ids and kinds in order) ends the picture's effect ramps on the stage host. The engine sends those the cue engine still holds again right after that `geometry`, whose look has their numbers as they are then: the cue engine's own ramps are dated a block ahead, and a frame drawn between two lines would else show the cue's own values. A number edited together with the list is the edit's.
- Effects off for good (`Supervisor::ended`): a crash before the stage host said what became of building them (with a seen look sent to it, opened ahead too, or no picture at all: with only plain pictures the suspects' rule holds as ever), or a second crash or hang within the restart window when the later one had played a picture with a seen look. `Stopped { effects_off }`: no picture is a suspect for that crash. They stay off until the engine is started again (Q1753).
- `effects_status` is kept (`StageEffects`, `Live::plain`) and told by `tell_effects_not_drawn` each tick: once a run for each reason, an overload once for all the pictures it hits and every GO until they are drawn again or the show is opened again; codes `video_effects_unavailable`, `_off`, `_overloaded`, `_failed`. Changes for the whole stage host have a log line within the report budget. No start waits for any of it.
- The apps' tabs: skill `mac-app`, `references/effects.md`.
- Tests: engine `tests/control/video_effects.rs` (a shell stand-in for the stage host, its link read back; runs on Linux).

## Not proven
- By the maths tests: that the shader computes what the Rust does, and that either system's compiler takes the generated text.
