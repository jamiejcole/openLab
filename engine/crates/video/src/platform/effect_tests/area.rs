// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects that read a pixel's surroundings (blur, sharpen, bloom, shadow) as they are drawn:
//! their passes and textures on a device that only counts, and this machine's pixels against the
//! passes run in Rust (`effects::reference`).

use super::*;
use crate::effects::reference::{Image, run};
use crate::effects::{BlurShape, Layout, Slot, Work};

fn blur(radius: f64) -> Effect {
    Effect::Blur {
        shape: BlurShape::Gaussian,
        radius,
    }
}

fn shadow() -> Effect {
    Effect::Shadow {
        distance: 20.0,
        angle: -45.0,
        blur: 4.0,
        opacity: 0.75,
    }
}

fn list(effects: &[Effect]) -> Chain {
    Chain::new(effects, BlendMode::Normal)
}

/// The size of every picture of [`Counted`].
const SIZE: (u32, u32) = (320, 180);

/// Displays of one stage each on a device that only counts, all of them showing the same pictures.
struct Counted {
    painter: Painter<Counting>,
    /// Targets, by size.
    on: Vec<(u32, u32)>,
}

impl Counted {
    fn new(most: usize, on: &[(u32, u32)]) -> Self {
        Self {
            painter: Counting::painter(most),
            on: on.to_vec(),
        }
    }

    fn layer(&self, cues: &[(u64, Chain)]) -> Layer {
        let solid: Vec<Cue> = (cues.iter())
            .map(|(_, look)| Cue::solid([255; 4], *look))
            .collect();
        let mut layer = layer(SIZE, 0, &solid);
        for (cue, (picture, _)) in layer.cues.iter_mut().zip(cues) {
            cue.picture = *picture;
        }
        layer
    }

    /// A frame of `cues` on every target: each plan, given to the card at once.
    fn frame(&mut self, cues: &[(u64, Chain)]) -> Vec<Plan<Rc<u32>>> {
        let layer = self.layer(cues);
        self.frame_of(&[layer])
    }

    fn frame_of(&mut self, layers: &[Layer]) -> Vec<Plan<Rc<u32>>> {
        let shown: Vec<OnShow<'_>> = (self.on.iter().enumerate())
            .map(|(at, size)| (target_key(at), *size, layers))
            .collect();
        let mut pictures = given(|c, _| {
            let texture = Rc::new(1000 + c.picture as u32);
            Ok(Some((texture, SIZE, Colour::Premultiplied)))
        });
        self.painter.prepare(&shown, true, &mut pictures);
        let plan = |(at, size): (usize, &(u32, u32))| {
            self.painter.draw_on(at);
            let plan = (self.painter).plan(*size, layers, &[], true, &mut pictures);
            self.painter.sent(Weak::new());
            plan.unwrap()
        };
        self.on.iter().enumerate().map(plan).collect()
    }

    fn targets(&self) -> u32 {
        self.painter.device().targets.get()
    }

    /// The textures held now.
    fn held(&self) -> usize {
        self.painter.device().free();
        self.painter.device().held.borrow().len()
    }

    fn told(&mut self) -> usize {
        self.painter.effects_events::<()>(None).len()
    }
}

fn all_words(plan: &Plan<Rc<u32>>) -> Vec<&'static str> {
    let passes = plan.passes.iter().flat_map(|p| words(&p.1));
    passes.chain(words(&plan.items)).collect()
}

/// The passes run once in a frame, however many outputs show the picture, and again in the next
/// one; all of the outputs draw from the same texture. A draw that did not reach the card has run
/// none of them.
#[test]
fn a_pictures_passes_run_once_a_frame_for_all_outputs() {
    let mut show = Counted::new(usize::MAX, &[(1920, 1080), (1280, 720), (640, 360)]);
    let cues = [(7, list(&[invert(), blur(2.0), invert()]))];
    for frame in 0..3 {
        let plans = show.frame(&cues);
        assert_eq!(
            all_words(&plans[0]),
            ["effects", "area", "area", "quad", "effects"],
            "frame {frame}"
        );
        for plan in &plans[1..] {
            assert_eq!(all_words(plan), ["quad", "effects"], "frame {frame}");
        }
        let drawn_from: Vec<u32> = (plans.iter())
            .map(|p| match &p.items[1] {
                Item::Look { texture, .. } => **texture,
                _ => panic!("no look"),
            })
            .collect();
        assert!(drawn_from.iter().all(|t| *t == drawn_from[0]));
    }
    let made = show.targets();
    let layers = [show.layer(&cues)];
    let mut pictures = given(|_, _| Ok(Some((Rc::new(1), SIZE, Colour::Premultiplied))));
    let shown = [
        (target_key(0), (1920, 1080), &layers[..]),
        (target_key(1), (1280, 720), &layers[..]),
    ];
    show.painter.prepare(&shown, true, &mut pictures);
    for (at, size) in [(0, (1920, 1080)), (1, (1280, 720))] {
        show.painter.draw_on(at);
        let plan = (show.painter).plan(size, &layers, &[], true, &mut pictures);
        assert_eq!(plan.unwrap().passes.len(), 3, "never sent");
    }
    assert_eq!(show.targets(), made, "no texture more");
}

/// At radius 0 the picture is drawn by the plain draw, exactly as one without the effect; a Fade
/// from there to the greatest radius and back makes no texture that was not there from the start,
/// and they all go with the cue.
#[test]
fn a_blur_at_nothing_is_the_plain_draw_and_a_fade_of_it_makes_no_texture() {
    let on = [(1920, 1080), (640, 360)];
    let (mut show, mut bare) = (Counted::new(usize::MAX, &on), Counted::new(usize::MAX, &on));
    let say = |show: &mut Counted, look| -> Vec<Vec<String>> {
        let plans = show.frame(&[(7, look)]);
        let items = |p: &Plan<Rc<u32>>| {
            let mut all = quads(&show.painter, p);
            // The textures kept are the difference.
            all.pop();
            all
        };
        plans.iter().map(items).collect()
    };
    let plain = say(&mut bare, plain());
    assert_eq!(say(&mut show, list(&[blur(0.0)])), plain);
    let there = show.targets();
    assert!(there > 0, "kept from the start");
    for step in (0..=40).chain((0..40).rev()) {
        show.frame(&[(7, list(&[blur(f64::from(step) * 10.0)]))]);
        assert_eq!(show.targets(), there, "step {step}");
    }
    assert_eq!(say(&mut show, list(&[blur(0.0)])), plain);
    show.frame(&[]);
    assert_eq!(show.held(), 0);
    assert_eq!(show.told(), 0);
}

/// No memory for the passes: the cue is drawn with its other effects and told once, the blend
/// modes and the pictures beside it as they are; with room again, the effect is back.
#[test]
fn without_memory_for_its_passes_a_cue_is_drawn_without_that_effect_alone() {
    let both = list(&[invert(), blur(9.0)]);
    let needs = {
        let mut show = Counted::new(usize::MAX, &[(1920, 1080)]);
        show.frame(&[(1, both)]);
        show.held()
    };
    let mut show = Counted::new(needs - 1, &[(1920, 1080)]);
    for frame in 0..3 {
        let plans = show.frame(&[(1, both), (2, plain())]);
        assert_eq!(all_words(&plans[0]), ["quad", "effects", "quad"], "{frame}");
        assert_eq!(show.told(), usize::from(frame == 0));
        assert_eq!(show.held(), 0, "none kept that is not used");
    }
    show.painter.device().most.set(needs);
    // Something was let go: it is tried again.
    show.frame(&[]);
    let plans = show.frame(&[(1, both)]);
    assert!(all_words(&plans[0]).contains(&"area"));
    // Two of them, and room for one: the first started stays, the other is told.
    let plans = show.frame(&[(1, both), (3, both)]);
    let drawn = words(&plans[0].items);
    assert_eq!(
        drawn,
        ["quad", "quad", "effects"],
        "blurred, then inverted alone"
    );
    assert_eq!(show.told(), 1);
}

/// Many large pictures with effects: their textures stay within the bound that blends have, the
/// first ones drawn whole and the last told.
#[test]
fn the_textures_of_many_pictures_passes_are_bounded() {
    let mut show = Counted::new(usize::MAX, &[(1920, 1080)]);
    let cues: Vec<(u64, Chain)> = (0..200).map(|n| (n, list(&[shadow()]))).collect();
    let plans = show.frame(&cues);
    let kept: u64 = (show.painter.warp_targets.iter())
        .map(|k| u64::from(k.size.0) * u64::from(k.size.1))
        .sum();
    assert!(kept <= 1 << 26, "{kept} pixels");
    let worked = plans[0].passes.iter().filter(|(_, i)| words(i) == ["quad"]);
    let worked = worked.count();
    assert!((8..200).contains(&worked), "{worked}");
    assert_eq!(show.told(), 200 - worked);
}

/// Auditions give way: their passes' textures go before an effect of the show's goes without.
#[test]
fn an_auditions_passes_give_way_to_the_shows() {
    let look = list(&[blur(9.0)]);
    let mut show = Counted::new(usize::MAX, &[(1920, 1080)]);
    let audition = |show: &Counted| auditioned(on_stage(9, show.layer(&[(50, look)])));
    let layers = [audition(&show)];
    show.frame_of(&layers);
    let needs = show.held();
    let mut show = Counted::new(needs, &[(1920, 1080)]);
    let theirs = show.frame_of(&layers);
    assert!(all_words(&theirs[0]).contains(&"area"));
    let ours = show.layer(&[(1, look)]);
    let plans = show.frame_of(&[ours, audition(&show)]);
    // Its own passes, drawn from in the first layer: black, then the picture.
    assert_eq!(words(&plans[0].items[..2]), ["quad", "quad"]);
    let kept: Vec<Option<u64>> = (show.painter.warp_targets.iter()).map(|k| k.of).collect();
    assert!(kept.iter().all(|of| *of == Some(1)), "{kept:?}");
}

/// A picture of 48 x 36 with colours, an edge see-through and a hole.
fn picture() -> ((u32, u32), Vec<Px>) {
    let size = (48, 36);
    let px = (0..size.1)
        .flat_map(|y| (0..size.0).map(move |x| (x, y)))
        .map(|(x, y)| {
            let [r, g, b] = COLOURS[((x / 8 + (y / 6) * 5) % 12) as usize];
            let a = match (x, y) {
                (20..26, 12..20) => 0u8,
                (40.., _) => 128,
                _ => 255,
            };
            let [r, g, b] = [r, g, b].map(|v| byte(f32::from(v) * f32::from(a) / 65025.0));
            [r, g, b, a]
        })
        .collect();
    (size, px)
}

/// What the maths makes of `look` on a picture put down pixel for pixel at (`left`, `top`) of a
/// stage of `size` over `below`.
fn expected(
    size: (u32, u32),
    below: Px,
    (native, px): &((u32, u32), Vec<Px>),
    look: &Chain,
    (left, top): (i64, i64),
) -> Vec<Px> {
    let image = Image::of(*native, |x, y| unit(px[(y * native.0 + x) as usize]));
    let landed = [f64::from(native.0), f64::from(native.1)];
    let layout = Layout::new(look, *native, landed, 16_384);
    let work = Work::new(look, &layout).unwrap();
    let made = run(&work, &layout, &image);
    let [x0, y0, w, h] = work.picture;
    assert_eq!((w, h), *native, "not halved");
    let [left_by, top_by, right_by, bottom_by] = work.spill.map(i64::from);
    (0..i64::from(size.1))
        .flat_map(|y| (0..i64::from(size.0)).map(move |x| (x - left, y - top)))
        .map(|(x, y)| {
            let inside = (-left_by..i64::from(w) + right_by).contains(&x)
                && (-top_by..i64::from(h) + bottom_by).contains(&y);
            if !inside {
                return below;
            }
            let uv = [(x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32];
            let from = made.at(x + i64::from(x0), y + i64::from(y0));
            let c = work.rest.as_if_whole().apply(from, uv);
            let [r, g, b, _] = unit(below);
            let [r, g, b] = BlendMode::Normal.composite([r, g, b], c, 1.0).map(byte);
            [r, g, b, 255]
        })
        .collect()
}

/// The picture's own pixels in the middle of its stage.
fn own_size() -> VideoGeometry {
    VideoGeometry {
        fill_stage: false,
        ..stretched()
    }
}

/// How far each pixel may be off: 2, and on the picture, where Sharpen divides its blur by the
/// blur's alpha, what two thirds of a level make there. A card may round the blur's bytes the other
/// way, and a wide blur of a small picture has little alpha.
fn allowed(size: (u32, u32), (native, px): &((u32, u32), Vec<Px>), effects: &[Effect]) -> Vec<u8> {
    let mut by = vec![2; size.0 as usize * size.1 as usize];
    let &[Effect::Sharpen { amount, radius }] = effects else {
        return by;
    };
    let near: Vec<f64> = (0..1 + 4 * radius.ceil() as u32)
        .map(|d| (-f64::from(d * d) / (2.0 * radius * radius)).exp())
        .collect();
    let all = 2.0 * near.iter().sum::<f64>() - 1.0;
    let weight = |a: u32, b: u32| near.get(a.abs_diff(b) as usize).map_or(0.0, |w| w / all);
    let places = || (0..native.1).flat_map(|y| (0..native.0).map(move |x| (x, y)));
    for (x, y) in places() {
        let alpha: f64 = (places().zip(px))
            .map(|((i, j), [.., a])| f64::from(*a) * weight(x, i) * weight(y, j))
            .sum();
        let more = (amount * 0.65 * 255.0 / alpha.max(1.0)).ceil();
        by[((y + 36) * size.0 + x + 48) as usize] += more as u8;
    }
    by
}

/// Every one of these effects, small and wide, alone and between others, on a picture partly
/// see-through, is what the passes give in Rust, over what is below and past the picture's edges.
#[test]
fn every_effect_of_a_pixels_surroundings_is_drawn_as_the_maths_has_it() {
    let mut gpu = gpu();
    let (size, below) = ((144, 108), [20, 120, 220, 255]);
    let mut lists: Vec<Vec<Effect>> = Vec::new();
    for shape in [BlurShape::Box, BlurShape::Disc, BlurShape::Gaussian] {
        for radius in [0.4, 2.5, 5.0, 11.0, 26.0] {
            lists.push(vec![Effect::Blur { shape, radius }]);
        }
    }
    for radius in [0.5, 2.5, 9.0, 40.0] {
        lists.push(vec![Effect::Sharpen {
            amount: 1.5,
            radius,
        }]);
        lists.push(vec![Effect::Bloom {
            intensity: 0.6,
            radius,
        }]);
    }
    for (distance, angle, blur) in [
        (0.0, 0.0, 3.0),
        (10.0, -45.0, 0.0),
        (12.3, 100.0, 2.2),
        (30.0, 200.0, 8.0),
    ] {
        lists.push(vec![Effect::Shadow {
            distance,
            angle,
            blur,
            opacity: 0.8,
        }]);
    }
    let shutter = Effect::Shutter {
        shape: Shape::Rectangle,
        left: 0.3,
        right: 0.1,
        top: 0.0,
        bottom: 0.0,
        softness: 0.1,
    };
    lists.push(vec![invert(), blur(3.0), Effect::Gamma { power: 2.0 }]);
    lists.push(vec![blur(3.0), shutter, shadow(), invert()]);
    lists.push(vec![shutter, blur(4.0), shutter]);
    let picture = picture();
    for effects in lists {
        let look = list(&effects);
        let cue = Cue::new(picture.0, picture.1.clone(), look).at(own_size());
        let got = drawn(&mut gpu, size, &[Cue::solid(below, plain()), cue]);
        let want = expected(size, below, &picture, &look, (48, 36));
        let by = allowed(size, &picture, &effects);
        assert_within(&got, &want, |i| by[i], &format!("{effects:?}"));
    }
}

/// QLab's order: the effects, then the crop, then the scale. A blur spills past the edges of a
/// whole picture; with one side cropped, what it spilt is cut on all four.
#[test]
fn a_crop_of_one_side_cuts_a_blurs_spill_on_all_four() {
    let mut gpu = gpu();
    let stage = (160, 120);
    let cue = |left: f64, scale: f64| {
        let geometry = VideoGeometry {
            crop: Crop {
                left,
                ..Crop::default()
            },
            scale: Pair { x: scale, y: scale },
            ..own_size()
        };
        Cue::new((40, 40), vec![[255; 4]; 1600], list(&[blur(4.0)])).at(geometry)
    };
    // A little outside and inside of the middle of each edge: left, right, top, bottom.
    let mut read = |cue: Cue, left: f64, half: f64| {
        let (cx, cy, by) = (80.0, 60.0, 3.0);
        let points = [
            [cx - half + left - by, cy],
            [cx + half + by, cy],
            [cx, cy - half - by],
            [cx, cy + half + by],
            [cx - half + left + by, cy],
            [cx + half - by, cy],
        ]
        .map(|[x, y]: [f64; 2]| [(x / 160.0) as f32, (y / 120.0) as f32]);
        let layers = [layer(stage, 0, std::slice::from_ref(&cue))];
        draw(&mut gpu, stage, &layers, &[cue], &points)
            .iter()
            .map(|[r, ..]| *r)
            .collect::<Vec<u8>>()
    };
    let whole = read(cue(0.0, 1.0), 0.0, 20.0);
    for (outside, inside) in whole[..4].iter().zip([whole[4], whole[5]].iter().cycle()) {
        assert!((30..100).contains(outside), "{whole:?}");
        // The two sides of an edge share the picture's white.
        assert!((i32::from(*outside) + i32::from(*inside) - 255).abs() <= 25);
    }
    let cropped = read(cue(8.0, 1.0), 8.0, 20.0);
    assert_eq!(cropped[..4], [0; 4]);
    assert!(
        cropped[4] > 230,
        "8 pixels in, the crop's edge is hard: {cropped:?}"
    );
    assert!(
        (155..230).contains(&cropped[5]),
        "blurred, not cut: {cropped:?}"
    );
    // Twice as large: the blur is scaled with the picture.
    let twice = read(cue(0.0, 2.0), 0.0, 40.0);
    assert!(twice[0] > whole[0] + 20, "{twice:?} {whole:?}");
}

/// Turned and tilted, the spill lies in the picture's own plane: at each corner it goes on from
/// the picture as its own edges do.
#[test]
fn a_turned_pictures_spill_goes_on_in_its_plane() {
    let mut gpu = gpu();
    let stage = (160, 120);
    let turned = VideoGeometry {
        orientation: Orientation::about([0.0, 1.0, 0.0], 40.0)
            .then(Orientation::about([0.0, 0.0, 1.0], 30.0)),
        // The two have their corners elsewhere, so an edge between two texels would be too.
        smooth: true,
        ..own_size()
    };
    let small = Cue::new((40, 40), vec![[255; 4]; 1600], list(&[blur(3.0)])).at(turned);
    // The same with its edge in the picture: 40 white pixels in 80 clear ones.
    let px = (0..6400)
        .map(|i| (i % 80, i / 80))
        .map(|(x, y)| {
            let on = (20..60).contains(&x) && (20..60).contains(&y);
            if on { [255; 4] } else { [0; 4] }
        })
        .collect();
    let padded = Cue::new((80, 80), px, list(&[blur(3.0)])).at(turned);
    let got = drawn(&mut gpu, stage, &[small]);
    let want = drawn(&mut gpu, stage, &[padded]);
    // Bilinear reads at slightly different places of a slope.
    assert_near(&got, &want, 6, "turned");
    let lit = got.iter().filter(|p| p[0] > 200).count();
    assert!(lit > 600, "{lit}");
}

/// Checklist 19 of the video effects, on the drawing itself: a blur raised from 0 softens with no
/// step, back at 0 is exactly the plain picture, and is the same on two displays and a monitor.
#[test]
fn checklist_19_a_blur_raised_from_0_and_back_is_even_and_the_same_on_every_output() {
    let mut gpu = gpu();
    let stage = (320, 180);
    let half: Vec<Px> = (0..320 * 180)
        .map(|i| {
            if i % 320 < 160 {
                [0, 0, 0, 255]
            } else {
                [255; 4]
            }
        })
        .collect();
    let mut read = |radius: f64, target: (u32, u32)| {
        let cue = Cue::new(stage, half.clone(), list(&[blur(radius)])).at(own_size());
        let points: Vec<[f32; 2]> = (0..40).map(|i| [(i as f32 + 0.5) / 40.0, 0.5]).collect();
        let layers = [layer(stage, 0, std::slice::from_ref(&cue))];
        draw(&mut gpu, target, &layers, &[cue], &points)
    };
    let mut before = read(0.0, stage);
    let sharp = before.clone();
    let mut radius = 0.0;
    while radius < 60.0 {
        radius += 0.05 + radius * 0.02;
        let now = read(radius, stage);
        // Each step moves an even ramp by so much at most.
        assert_near(&now, &before, 9, &format!("raised to {radius}"));
        before = now;
    }
    assert_eq!(read(0.0, stage), sharp);
    for radius in [2.0, 12.0, 45.0] {
        let one = read(radius, stage);
        for target in [(640, 360), (960, 540), (160, 90)] {
            let other = read(radius, target);
            assert_near(&other, &one, 12, &format!("{radius} on {target:?}"));
        }
    }
}

/// A blurred cue with a blend mode combines what it spilt too, and one at opacity 0 runs no pass.
#[test]
fn a_blurred_cue_blends_and_an_unseen_one_costs_nothing() {
    let mut gpu = gpu();
    let below = [200, 100, 50, 255];
    let look = Chain::new(&[blur(4.0)], BlendMode::Difference);
    let cue = Cue::new((40, 40), vec![[255; 4]; 1600], look).at(own_size());
    let got = drawn(&mut gpu, (120, 80), &[Cue::solid(below, plain()), cue]);
    let middle = got[40 * 120 + 60];
    assert!(middle[0].abs_diff(55) <= 2, "{middle:?}");
    // 3 pixels past the right edge, at x 80: some of it.
    let past = got[40 * 120 + 83][0];
    assert!((90..199).contains(&past), "{past}");
    let mut show = Counted::new(usize::MAX, &[(1920, 1080)]);
    let mut layer = show.layer(&[(1, list(&[blur(4.0)]))]);
    layer.cues[0].opacity = 0.0;
    let plans = show.frame_of(&[layer]);
    assert_eq!(all_words(&plans[0]), ["quad"]);
    assert!(plans[0].passes.is_empty());
    assert!(matches!(
        Layout::new(&look, SIZE, [1.0; 2], 16_384).slots().next(),
        Some(Slot::Full(0))
    ));
}

/// A 4K picture with a shadow, playing over another that blends, is normal use: both are drawn
/// whole, on a full HD display and on a 4K one, and so is the shadow of a 4096 x 4096 picture.
#[test]
fn a_4k_shadow_leaves_room_for_a_blended_cue() {
    for picture in [(3840, 2160), (4096, 4096)] {
        for display in [(1920, 1080), (3840, 2160)] {
            let mut painter = Counting::painter(usize::MAX);
            let stage = display;
            let cues = [
                Cue::solid([255; 4], mode(BlendMode::Multiply)),
                Cue::solid([255; 4], list(&[shadow()])).at(own_size()),
            ];
            let layers = [layer(stage, 0, &cues)];
            let mut pictures = given(|c, _| {
                let size = if c.picture == 1 { picture } else { (1, 1) };
                Ok(Some((Rc::new(1), size, Colour::Premultiplied)))
            });
            painter.prepare(&[(target_key(0), display, &layers)], true, &mut pictures);
            painter.draw_on(0);
            let plan = (painter.plan(display, &layers, &[], true, &mut pictures)).unwrap();
            let words = all_words(&plan);
            let what = format!("{picture:?} on {display:?}: {words:?}");
            assert!(words.contains(&"area"), "{what}");
            assert!(words.contains(&"blend"), "{what}");
            assert!(painter.effects_events::<()>(None).is_empty(), "{what}");
            let kept = painter.warp_targets.iter().filter(|k| k.of.is_some());
            let pixels: u64 = kept
                .map(|k| u64::from(k.size.0) * u64::from(k.size.1))
                .sum();
            // The bound of all such textures and those for blending is 1 << 26.
            let most = if picture.0 == 3840 { 34 } else { 51 };
            assert!(pixels <= most * 1_000_000, "{what}: {pixels}");
        }
    }
}

/// A picture as long as the card's widest texture, blurred: nothing wider is asked for
/// ([`Counting`] says so), on a card that takes less too.
#[test]
fn a_banner_as_long_as_the_cards_widest_texture_is_blurred_within_it() {
    let mut painter = Counting::painter(usize::MAX);
    for widest in [16_384, 8192] {
        painter.device().widest.set(widest);
        let cues = [Cue::solid([255; 4], list(&[blur(5.0)])).at(own_size())];
        let layers = [layer((1920, 1080), 0, &cues)];
        let size = (widest, 64);
        let mut pictures = given(|_, _| Ok(Some((Rc::new(1), size, Colour::Premultiplied))));
        let shown = [(target_key(0), (1920, 1080), &layers[..])];
        painter.prepare(&shown, true, &mut pictures);
        painter.draw_on(0);
        let plan = painter.plan((1920, 1080), &layers, &[], true, &mut pictures);
        assert!(all_words(&plan.unwrap()).contains(&"area"));
    }
}

/// This machine's card says what it takes, and what is wider is refused, never asked of it. A
/// plain picture as wide as one may be has its texture.
#[test]
fn a_texture_wider_than_the_card_takes_is_refused() {
    let gpu = gpu();
    let device = gpu.device();
    let widest = device.widest();
    assert!(widest >= 8192);
    assert!(device.target((widest, 1)).is_ok());
    let most = openlab_core::video_probe::MAX_VIDEO_PIXELS as usize;
    assert!(device.empty(most, 1, TextureFormat::Bgra).is_ok());
    for size in [(widest + 1, 1), (1, widest + 1), (0, 1)] {
        assert!(device.target(size).is_err(), "{size:?}");
        let (w, h) = (size.0 as usize, size.1 as usize);
        assert!(device.empty(w, h, TextureFormat::Bgra).is_err(), "{size:?}");
    }
}

/// A photo of 24 million pixels with a shadow, or sharpened, on a 4K display is worked on at the
/// size it is shown, texel for pixel: its effect is drawn and the cue beside it keeps its blend. Only one
/// shown larger than there is room for is halved. As its scale is faded its textures stay the
/// same but for a few steps.
#[test]
fn a_photo_larger_than_its_stage_is_worked_on_as_it_is_shown_beside_a_blend() {
    let stage = (3840, 2160);
    let sharpen = Effect::Sharpen {
        amount: 1.0,
        radius: 2.0,
    };
    // The most of it that there is room for.
    for (effect, most) in [
        (shadow(), (4875, 3250)),
        (sharpen, (4500, 3000)),
        (blur(6.0), (4875, 3250)),
    ] {
        let mut painter = Counting::painter(usize::MAX);
        let mut draw = |geometry: VideoGeometry| {
            let cues = [
                Cue::solid([255; 4], mode(BlendMode::Multiply)),
                Cue::solid([255; 4], list(&[effect])).at(geometry),
            ];
            let layers = [layer(stage, 0, &cues)];
            let mut pictures = given(|c, _| {
                let size = if c.picture == 1 { (6000, 4000) } else { (1, 1) };
                Ok(Some((Rc::new(1), size, Colour::Premultiplied)))
            });
            painter.prepare(&[(target_key(0), stage, &layers)], true, &mut pictures);
            painter.draw_on(0);
            let plan = (painter.plan(stage, &layers, &[], true, &mut pictures)).unwrap();
            let words = all_words(&plan);
            assert!(
                words.contains(&"area") && words.contains(&"blend"),
                "{words:?}"
            );
            assert!(painter.effects_events::<()>(None).is_empty());
            // The first pass draws the picture itself.
            let Item::Quad(_, _, clip) = &plan.passes[0].1[0] else {
                panic!("{words:?}")
            };
            ((clip.width, clip.height), painter.device().targets.get())
        };
        let fit = VideoGeometry {
            fill_style: FillStyle::Fit,
            ..stretched()
        };
        assert_eq!(draw(fit).0, (3240, 2160), "{effect:?}");
        // At its own size it reaches far past the stage.
        assert_eq!(draw(own_size()).0, most, "{effect:?}");
        let scaled = |scale: f64| VideoGeometry {
            scale: Pair { x: scale, y: scale },
            ..own_size()
        };
        let mut made = draw(scaled(0.45)).1;
        let mut changes = 0;
        for step in 0..=100 {
            let now = draw(scaled(0.45 + f64::from(step) * 0.0015)).1;
            changes += u32::from(now != made);
            made = now;
        }
        assert!(changes <= 4, "{effect:?}: {changes}");
    }
}
