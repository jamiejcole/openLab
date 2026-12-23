# Video effects and blend modes

The model, maths, ranges, packing and shader of video effects and blend modes. Nothing draws with them yet: the cue fields, commands and link messages exist, but the engine sends no look and `hello` with `effects` on, the stage host ignores `look`, `effect_ramp` and `effects`, and the binary drops the actions the cue engine produces for Fades and edits of picture effects (skill `cue-engine`, `references/effects.md`).
- Model: `picture_effects` and `blend_mode` on Video and Text cues (core `picture.rs`), `picture_effects` on a Fade with a tick per number (`Effect::ticked`). One catalogue, core's `effects/catalogue.rs`; `effects/catalogue_tests.rs` here holds its names, order and ranges to `effects::ranges` and `BlendMode`.
- A list holds one medium's effects: `Effects::repair` removes the others. The stage host gets `Effects::drawable` alone.
- One source for the shader: `shaders/effects.wgsl`; the same maths in Rust is the reference the tests trust (`Chain::apply`, `BlendMode::composite`). Change both together.
- `shaders/generated/` holds `naga`'s Metal and Direct3D (shader model 5.0) texts; a test fails when they are stale (`OPENLAB_WRITE_SHADERS=1` rewrites them). `naga` is a dev-dependency only.
- Parameters are fitted to `effects::ranges` in `Effect::op` alone. An effect at its neutral values becomes no operation; `Chain::is_plain` means the plain draw is to be used, which is what keeps it bit for bit.
- At most 8 operations: affine colour (colour, exposure, tint, invert, temperature), power (gamma), key, shutter. Arithmetic is on stored values, on straight colour, clamped after each.
- A mode other than Normal is blended in the shader with a copy of what is below, then drawn with the usual premultiplied "over": `below + (B - below) x alpha x opacity`. The backdrop is taken as opaque, so what draws it must be too.
- The shader reads single texels and filters them itself (`naga`'s Direct3D samplers need more than shader model 5.0).
- Not proven by these tests: that the shader computes what the Rust does, and that either system's compiler takes the generated text.
