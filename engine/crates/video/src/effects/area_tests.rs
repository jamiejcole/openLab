// SPDX-License-Identifier: GPL-3.0-or-later

//! The passes of the effects that read a pixel's surroundings, run in Rust ([`reference`])
//! against the kernels they stand for, worked out directly.

use super::area::MAX_REACH;
use super::reference::{Image, run};
use super::{BlendMode, BlurShape, Chain, Effect, Layout, Pass, Slot, Work};

const SHAPES: [BlurShape; 3] = [BlurShape::Box, BlurShape::Disc, BlurShape::Gaussian];

fn chain(effects: &[Effect]) -> Chain {
    Chain::new(effects, BlendMode::Normal)
}

fn blur(shape: BlurShape, radius: f64) -> Effect {
    Effect::Blur { shape, radius }
}

/// The textures for `chain` on a picture of `native` pixels shown at its own size.
fn layout(chain: &Chain, native: (u32, u32)) -> Layout {
    let landed = [f64::from(native.0), f64::from(native.1)];
    Layout::new(chain, native, landed, 16_384)
}

/// What `effects` make of `picture` at its own size, and where the picture is in it.
fn made(effects: &[Effect], picture: &Image) -> (Image, Work) {
    let chain = chain(effects);
    let layout = layout(&chain, picture.size);
    let work = Work::new(&chain, &layout).expect("something to do");
    (run(&work, &layout, picture), work)
}

/// The colour at the picture's place (`x`, `y`), in its own pixels (past its edge too).
fn at((image, work): &(Image, Work), picture: &Image, x: f64, y: f64) -> [f32; 4] {
    let [left, top, w, h] = work.picture.map(f64::from);
    let (pw, ph) = picture.size;
    let place = [
        left + (x + 0.5) * w / f64::from(pw),
        top + (y + 0.5) * h / f64::from(ph),
    ];
    super::reference::smooth(image, place.map(|v| v as f32))
}

fn white(size: (u32, u32)) -> Image {
    Image::of(size, |_, _| [1.0; 4])
}

/// How much of an even or Gaussian kernel of `radius` lies left of `x`.
fn left_of(shape: BlurShape, radius: f64, x: f64) -> f64 {
    let r = radius + 0.5;
    match shape {
        BlurShape::Box => ((x + r) / (2.0 * r)).clamp(0.0, 1.0),
        BlurShape::Disc => {
            let t = (x / r).clamp(-1.0, 1.0);
            0.5 + (t * (1.0 - t * t).sqrt() + t.asin()) / std::f64::consts::PI
        }
        // Pixel by pixel, as it is drawn.
        BlurShape::Gaussian => {
            let n = (4.0 * radius).ceil() as i32;
            let bell = |i: i32| (-f64::from(i * i) / (2.0 * radius * radius)).exp();
            let left: f64 = (-n..=n).filter(|i| f64::from(*i) < x).map(bell).sum();
            left / (-n..=n).map(bell).sum::<f64>()
        }
    }
}

/// The left edge of a wide white picture, blurred: the ramp of the kernel itself, at every radius
/// and so at every number of halvings.
#[test]
fn a_blurred_edge_is_the_kernels_own_ramp_at_every_radius() {
    let picture = white((150, 160));
    let radii = [1.0, 1.9, 2.9, 3.1, 4.1, 7.0, 11.9, 12.1, 16.1, 25.0];
    for shape in SHAPES {
        for radius in radii {
            let made = made(&[blur(shape, radius)], &picture);
            let mut worst = 0.0f64;
            for i in -12..=12 {
                let x = f64::from(i) / 12.0 * 2.5 * radius;
                let x = x.floor();
                let got = f64::from(at(&made, &picture, x, 80.0)[3]);
                let want = left_of(shape, radius, x + 0.5);
                worst = worst.max((got - want).abs());
            }
            assert!(
                worst * 255.0 <= 4.0,
                "{shape:?} {radius}: {}",
                worst * 255.0
            );
        }
    }
}

/// A slowly moved radius never steps: where the number of halvings changes, on both sides of it
/// the picture is the same to the eye. A fine pattern, an edge and a dot, inside and past the edge.
#[test]
fn a_radius_moved_slowly_never_steps() {
    let picture = Image::of((120, 100), |x, y| {
        let on = if (x / 40 + y / 40) % 2 == 0 { 1.0 } else { 0.2 };
        [on, on * 0.5, 0.3, 1.0]
    });
    for shape in SHAPES {
        for edge in [3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0] {
            let (a, b) = (
                made(&[blur(shape, edge * 0.999)], &picture),
                made(&[blur(shape, edge * 1.001)], &picture),
            );
            let mut worst = 0.0f32;
            for (x, y) in (-6..18).flat_map(|x| (-6..16).map(move |y| (x, y))) {
                let (x, y) = (f64::from(x) * 10.0 + 3.0, f64::from(y) * 10.0 + 3.0);
                for (p, q) in at(&a, &picture, x, y).iter().zip(at(&b, &picture, x, y)) {
                    worst = worst.max((p - q).abs());
                }
            }
            assert!(
                worst * 255.0 <= 6.5,
                "{shape:?} at {edge}: {}",
                worst * 255.0
            );
        }
    }
}

/// Nothing at radius 0, and just above it next to nothing: a Fade to 0 ends without a jump.
#[test]
fn an_effect_fading_to_nothing_ends_as_the_plain_picture() {
    let picture = Image::of((40, 30), |x, y| {
        let v = ((x * 7 + y * 13) % 11) as f32 / 10.0;
        [v, 1.0 - v, 0.5, 1.0]
    });
    for shape in SHAPES {
        assert!(chain(&[blur(shape, 0.0)]).is_plain());
        assert!(chain(&[blur(shape, 0.0)]).needs_room());
    }
    let nearly = [
        blur(BlurShape::Box, 0.002),
        blur(BlurShape::Disc, 0.001),
        blur(BlurShape::Gaussian, 0.1),
        Effect::Sharpen {
            amount: 0.001,
            radius: 2.0,
        },
        Effect::Sharpen {
            amount: 1.0,
            radius: 0.1,
        },
        Effect::Bloom {
            intensity: 0.001,
            radius: 5.0,
        },
        Effect::Shadow {
            distance: 9.0,
            angle: 0.0,
            blur: 3.0,
            opacity: 0.001,
        },
    ];
    for effect in nearly {
        let made = made(&[effect], &picture);
        for (x, y) in (0..40).flat_map(|x| (0..30).map(move |y| (x, y))) {
            let got = at(&made, &picture, x.into(), y.into());
            for (g, w) in got.iter().zip(picture.at(x.into(), y.into())) {
                assert!((g - w).abs() * 255.0 <= 2.01, "{effect:?} {x} {y}: {g} {w}");
            }
        }
    }
}

#[test]
fn flat_colour_stays_and_each_effect_gives_its_hand_worked_colours() {
    let near = |got: [f32; 4], want: [f32; 4], what: &str| {
        for (g, w) in got.iter().zip(want) {
            assert!(
                (g - w).abs() * 255.0 <= 1.6,
                "{what}: {got:?}, not {want:?}"
            );
        }
    };
    let colour = [0.6, 0.4, 0.2, 1.0];
    let flat = Image::of((200, 200), |_, _| colour);
    let middle = |effects: &[Effect]| at(&made(effects, &flat), &flat, 100.0, 100.0);
    for shape in SHAPES {
        near(middle(&[blur(shape, 30.0)]), colour, "blur");
    }
    let sharpen = Effect::Sharpen {
        amount: 2.0,
        radius: 20.0,
    };
    near(middle(&[sharpen]), colour, "sharpen");
    // No rim at the picture's own edge, and nothing past it.
    let corner = made(&[sharpen], &flat);
    near(at(&corner, &flat, 0.0, 0.0), colour, "sharpen's corner");
    assert_eq!(corner.1.spill, [0; 4]);
    let bloom = Effect::Bloom {
        intensity: 0.5,
        radius: 10.0,
    };
    // Screened with half of itself: c + c/2 - c x c/2.
    near(middle(&[bloom]), [0.72, 0.52, 0.28, 1.0], "bloom");
    // Half of a dark picture's shadow, 40 to the right and 40 down, past its right edge.
    let small = Image::of((100, 100), |_, _| colour);
    let shadow = made(
        &[Effect::Shadow {
            distance: 40.0 * 2f64.sqrt(),
            angle: -45.0,
            blur: 0.0,
            opacity: 0.5,
        }],
        &small,
    );
    for (x, y, want) in [
        (50.0, 50.0, colour),
        (120.0, 120.0, [0.0, 0.0, 0.0, 0.5]),
        (120.0, 60.0, [0.0, 0.0, 0.0, 0.5]),
        (120.0, 20.0, [0.0; 4]),
        (145.0, 120.0, [0.0; 4]),
        (-10.0, 50.0, [0.0; 4]),
    ] {
        near(at(&shadow, &small, x, y), want, &format!("shadow {x} {y}"));
    }
}

/// Dark beside light: the light side is lifted at the edge and the dark one lowered, by the
/// Gaussian's own share, and the hue stays.
#[test]
fn sharpening_lifts_brightness_alone_at_an_edge() {
    let picture = Image::of((200, 60), |x, _| {
        if x < 100 {
            [0.3, 0.3, 0.3, 1.0]
        } else {
            [0.7, 0.6, 0.5, 1.0]
        }
    });
    let made = made(
        &[Effect::Sharpen {
            amount: 0.5,
            radius: 6.0,
        }],
        &picture,
    );
    let luma = 0.2126 * 0.7 + 0.7152 * 0.6 + 0.0722 * 0.5;
    let share = left_of(BlurShape::Gaussian, 6.0, -2.0);
    let more = 0.5 * share * (luma - 0.3);
    let [r, g, b, _] = at(&made, &picture, 102.0, 30.0).map(f64::from);
    for (got, own) in [(r, 0.7), (g, 0.6), (b, 0.5)] {
        assert!((got - own - more).abs() * 255.0 < 2.0, "{got} {own} {more}");
    }
    let dark = f64::from(at(&made, &picture, 97.0, 30.0)[0]);
    assert!((0.3 - dark - more).abs() * 255.0 < 2.0, "{dark}");
}

/// The list's order holds also when a blur stands between two effects of single pixels.
#[test]
fn a_blur_between_two_other_effects_keeps_its_place() {
    let picture = Image::of((80, 60), |x, _| {
        if x < 40 {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            [1.0; 4]
        }
    });
    let contrast = Effect::Colour {
        brightness: 0.0,
        contrast: 4.0,
        hue: 0.0,
        saturation: 1.0,
    };
    let invert = Effect::Invert { min: 0.5, max: 0.0 };
    let soft = blur(BlurShape::Gaussian, 5.0);
    let run = |effects: &[Effect]| {
        let made = made(effects, &picture);
        let [r, .., a] = at(&made, &picture, 43.0, 30.0);
        made.1.rest.apply([r, r, r, a], [0.5; 2])[0]
    };
    // Three and a half pixels into the light half: the share of it there.
    let share = left_of(BlurShape::Gaussian, 5.0, 4.0) as f32;
    let hard = ((share - 0.5) * 4.0 + 0.5).min(1.0);
    let near = |got: f32, want: f32| assert!((got - want).abs() * 255.0 < 3.0, "{got} {want}");
    near(run(&[invert, soft]), 0.5 - 0.5 * share);
    near(run(&[soft, contrast]), hard);
    near(run(&[invert, soft, contrast]), {
        (((0.5 - 0.5 * share) - 0.5) * 4.0 + 0.5).max(0.0)
    });
    let twice = made(
        &[soft, contrast, blur(BlurShape::Gaussian, 0.0), soft],
        &picture,
    );
    let kinds: Vec<&str> = (twice.1.passes.iter())
        .map(|p| match p {
            Pass::Take { .. } => "take",
            Pass::Ops { .. } => "ops",
            Pass::Area { .. } => "area",
        })
        .collect();
    assert_eq!(
        kinds.iter().filter(|k| **k == "ops").count(),
        1,
        "{kinds:?}"
    );
    assert_eq!(twice.1.rest, chain(&[]).after(0, place_of(&twice.1)));
}

fn place_of(work: &Work) -> [f32; 4] {
    let [x, y, w, h] = work.picture.map(|v| v as f32);
    let (tw, th) = (work.size.0 as f32, work.size.1 as f32);
    [x / tw, y / th, w / tw, h / th]
}

/// A shutter after a blur cuts at the picture's own edges, also what the blur spilt.
#[test]
fn a_shutter_after_a_blur_cuts_by_the_picture() {
    let picture = white((100, 100));
    let shutter = Effect::Shutter {
        shape: super::Shape::Rectangle,
        left: 0.25,
        right: 0.0,
        top: 0.0,
        bottom: 0.0,
        softness: 0.0,
    };
    let soft = blur(BlurShape::Box, 4.0);
    let made = made(&[soft, shutter, soft], &picture);
    let alpha = |x: f64| at(&made, &picture, x, 50.0)[3];
    assert_eq!(alpha(-3.0), 0.0);
    assert!((alpha(24.5) - 0.5).abs() < 0.02, "{}", alpha(24.5));
    assert!(alpha(60.0) > 0.99);
}

/// Whatever the size of a picture, where it lands, its list and its values: the passes draw only
/// into textures there are, never read what they draw ([`run`]), read a bounded number of texels
/// for each pixel of the picture, and what a Fade does needs no other texture.
#[test]
fn the_passes_and_their_textures_are_bounded() {
    let shadow = |v: f64| Effect::Shadow {
        distance: 400.0 * v,
        angle: 30.0,
        blur: 400.0 * v,
        opacity: 1.0,
    };
    let bloom = |v: f64| Effect::Bloom {
        intensity: 1.0,
        radius: 100.0 * v,
    };
    let lists: Vec<Box<dyn Fn(f64) -> Vec<Effect>>> = vec![
        Box::new(|v| vec![blur(BlurShape::Box, 400.0 * v)]),
        Box::new(|v| vec![blur(BlurShape::Disc, 400.0 * v)]),
        Box::new(|v| vec![blur(BlurShape::Gaussian, 400.0 * v)]),
        Box::new(move |v| vec![shadow(v)]),
        Box::new(move |v| vec![bloom(v), shadow(v)]),
        Box::new(|v| vec![blur(BlurShape::Gaussian, 400.0 * v); 8]),
        Box::new(|v| {
            vec![Effect::Sharpen {
                amount: 2.0,
                radius: 100.0 * v,
            }]
        }),
    ];
    let sizes = [
        (1, 1),
        (1, 16_384),
        (300, 40),
        (1921, 1081),
        (3840, 2160),
        (8192, 8192),
    ];
    for native in sizes {
        for list in &lists {
            let layout = layout(&chain(&list(0.0)), native);
            for v in [0.0, 0.001, 0.0033, 0.01, 0.1, 0.5, 1.0] {
                let chain = chain(&list(v));
                assert_eq!(super::area_tests::layout(&chain, native), layout);
                let Some(work) = Work::new(&chain, &layout) else {
                    continue;
                };
                let there: Vec<Slot> = layout.slots().collect();
                let mut texels = 0.0;
                for pass in &work.passes {
                    let (to, part) = match pass {
                        Pass::Take { to, part, .. } => (to, part),
                        Pass::Ops { from, to, part, .. } => {
                            assert!(there.contains(from));
                            (to, part)
                        }
                        Pass::Area {
                            from,
                            with,
                            to,
                            part,
                            bytes,
                        } => {
                            assert!(there.contains(from) && there.contains(with), "{pass:?}");
                            assert!(bytes.reach <= MAX_REACH as f32);
                            let line = 2.0 * f64::from(bytes.reach) + 1.0;
                            let square = bytes.scale < 1.5
                                && [super::area::BLOOM, super::area::SHADOW].contains(&bytes.op);
                            let reads = if square {
                                (line + 1.0) * (line + 1.0)
                            } else if bytes.op == super::area::DISC {
                                line * line
                            } else {
                                line.max(16.0)
                            };
                            texels += reads * f64::from(part[2]) * f64::from(part[3]);
                            (to, part)
                        }
                    };
                    assert!(there.contains(to), "{pass:?} of {there:?}");
                    let (w, h) = layout.size_of(*to);
                    let inside = part[0] + part[2] <= w && part[1] + part[3] <= h;
                    assert!(inside && part[2] > 0 && part[3] > 0, "{pass:?}");
                }
                assert!(there.contains(&work.result));
                let full = f64::from(work.size.0) * f64::from(work.size.1);
                let each = texels / full.max(4096.0) / list(v).len() as f64;
                assert!(each <= 101.0, "{native:?} {v}: {each} texels to a pixel");
            }
            let (w, h) = layout.size_of(Slot::Full(0));
            assert!(w <= native.0 + 1448 && h <= native.1 + 1448, "{w} x {h}");
        }
    }
    // Shown small, it is worked on small; shown large, at its own size.
    let list = chain(&[blur(BlurShape::Box, 3.0)]);
    let side = |landed: f64| {
        let layout = Layout::new(&list, (1920, 1080), [landed, landed * 9.0 / 16.0], 16_384);
        Work::new(&list, &layout).unwrap().picture[2]
    };
    assert_eq!(
        [4000.0, 1920.0, 961.0, 960.0, 480.0].map(side),
        [1920, 1920, 1920, 960, 480]
    );
}

fn shadow(distance: f64, blur: f64) -> Effect {
    Effect::Shadow {
        distance,
        angle: -45.0,
        blur,
        opacity: 1.0,
    }
}

fn bloom(radius: f64) -> Effect {
    Effect::Bloom {
        intensity: 1.0,
        radius,
    }
}

/// Strokes two pixels wide under a shadow or in a glow are the picture's own, however far the one
/// is thrown and however wide the other: only the spill gives way, never the picture.
#[test]
fn a_shadow_or_a_bloom_never_takes_the_pictures_own_detail() {
    let pictures = [(1920, 1080), (3840, 2160), (4096, 4096), (300, 40)];
    let lists = [0.0, 10.0, 61.0, 65.0, 100.0, 246.0, 400.0].map(|v| {
        [
            vec![shadow(v, 0.0)],
            vec![shadow(10.0, v)],
            vec![shadow(v, v)],
            vec![bloom(v.min(100.0))],
            vec![bloom(v.min(100.0)), shadow(v, v)],
        ]
    });
    for native in pictures {
        for list in lists.iter().flatten() {
            let chain = chain(list);
            let layout = layout(&chain, native);
            let [.., w, h] = Work::new(&chain, &layout).unwrap().picture;
            assert_eq!((w, h), native, "{list:?}");
        }
    }
    let strokes = Image::of((120, 60), |x, _| {
        let v = if x / 2 % 2 == 0 { 0.0 } else { 1.0 };
        [v, v, v, 1.0]
    });
    let made = made(&[shadow(400.0, 100.0)], &strokes);
    for x in 0..120 {
        let got = at(&made, &strokes, f64::from(x), 30.0);
        assert_eq!(got, strokes.at(x.into(), 30), "{x}");
    }
}

/// A 24 megapixel photo scaled up is worked on ever larger, up to the most there is room for, and
/// never in one step at half of that; its textures change only now and then on the way.
#[test]
fn a_large_photo_scaled_up_never_loses_its_detail_in_one_step() {
    let native = (6000, 4000);
    let sharpen = Effect::Sharpen {
        amount: 1.0,
        radius: 2.0,
    };
    let lists = [
        (vec![shadow(10.0, 10.0)], 4875),
        (vec![sharpen], 4500),
        (vec![blur(BlurShape::Gaussian, 0.0)], 4875),
    ];
    for (list, most) in lists {
        let chain = chain(&list);
        let (mut width, mut full, mut changes) = (0, (0, 0), 0);
        for step in 300..=1000 {
            let scale = f64::from(step) / 1000.0;
            let landed = [f64::from(native.0) * scale, f64::from(native.1) * scale];
            let layout = Layout::new(&chain, native, landed, 16_384);
            let slots = layout.slots().map(|s| layout.size_of(s));
            let pixels: u64 = slots.map(|(w, h)| u64::from(w) * u64::from(h)).sum();
            assert!(pixels <= (1 << 26) - 2 * 3840 * 2160, "{list:?} {scale}");
            let work = Work::new(&Chain::new(&[shadow(1.0, 1.0)], BlendMode::Normal), &layout);
            let [_, _, now, _] = work.unwrap().picture;
            assert!(now >= width, "{list:?} at {scale}: {width}, then {now}");
            // As it is shown, or the largest.
            let shown = (landed[0].round() as u32).min(most);
            assert!(now >= shown, "{list:?} at {scale}: {now}, not {shown}");
            changes += u32::from(layout.size_of(Slot::Full(0)) != full);
            (width, full) = (now, layout.size_of(Slot::Full(0)));
        }
        assert_eq!(width, most, "{list:?}");
        assert!(changes <= 13, "{list:?}: {changes}");
    }
}

/// No texture is wider or higher than the graphics card takes, however long a picture is.
#[test]
fn no_texture_is_wider_than_the_card_takes() {
    for limit in [8192, 16_384] {
        for native in [
            (limit, 64),
            (64, limit),
            (limit - 3, 64),
            (4096, 4096),
            (1, 1),
        ] {
            for list in [
                vec![blur(BlurShape::Gaussian, 0.0)],
                vec![shadow(400.0, 400.0)],
            ] {
                let landed = [f64::from(native.0), f64::from(native.1)];
                let layout = Layout::new(&chain(&list), native, landed, limit);
                for slot in layout.slots() {
                    let (w, h) = layout.size_of(slot);
                    assert!(w <= limit && h <= limit, "{native:?} {slot:?}: {w} x {h}");
                }
                let blurred = vec![blur(BlurShape::Gaussian, 30.0)];
                let work = Work::new(&chain(&blurred), &layout).unwrap();
                let [x, y, w, h] = work.picture;
                assert!(x + w <= work.size.0 && y + h <= work.size.1);
            }
        }
    }
}

/// A radius moved slowly under a glow or a shadow steps no more than a blur's.
#[test]
fn a_glow_and_a_shadow_moved_slowly_never_step() {
    let picture = Image::of((90, 80), |x, y| {
        let on = if (x / 30 + y / 30) % 2 == 0 { 0.8 } else { 0.1 };
        [on, on * 0.5, 0.05, 1.0]
    });
    for edge in [1.33, 2.66, 3.0, 6.0, 12.0, 24.0] {
        for effect in [|r| bloom(r), |r| shadow(9.3, r)] {
            let (a, b) = (
                made(&[effect(edge * 0.999)], &picture),
                made(&[effect(edge * 1.001)], &picture),
            );
            let mut worst = 0.0f32;
            for (x, y) in (-9..36).flat_map(|x| (-9..32).map(move |y| (x, y))) {
                let (x, y) = (f64::from(x) * 3.0, f64::from(y) * 3.0);
                for (p, q) in at(&a, &picture, x, y).iter().zip(at(&b, &picture, x, y)) {
                    worst = worst.max((p - q).abs());
                }
            }
            let what = effect(edge);
            // At the first halving a hard edge is a little softer.
            let most = if edge < 2.0 { 10.5 } else { 6.5 };
            assert!(worst * 255.0 <= most, "{what:?}: {}", worst * 255.0);
        }
    }
}
