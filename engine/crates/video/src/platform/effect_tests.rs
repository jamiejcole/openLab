// SPDX-License-Identifier: GPL-3.0-or-later

//! Effects and blend modes as they are drawn: what `Painter::plan` makes of them on a graphics
//! device that only counts, and what this machine's GPU draws, read back and held against the
//! maths in Rust (`effects`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use openlab_core::{Crop, FillStyle, Orientation, Pair, RouteScaling, StageId, VideoGeometry};

use super::native::{Gpu, Texture};
use super::paint::{Colour, Graphics, Item, OnShow, Painter, Plan, TextureFormat};
use super::pictures::{self, Shown, given};
use crate::effects::{BlendMode, Chain, Effect, Range, Screen, Shape, TintMode, ranges as r};
use crate::host::{CuePicture, Layer, LayerBlend, Picture, PictureEvent, Placement};
use crate::load::target_key;

mod area;

/// Premultiplied RGBA.
type Px = [u8; 4];

/// Every pixel's centre of a target of `size`, row by row.
fn centres((w, h): (u32, u32)) -> Vec<[f32; 2]> {
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| [(x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32])
        .collect()
}

fn unit(px: Px) -> [f32; 4] {
    px.map(|v| f32::from(v) / 255.0)
}

fn byte(v: f32) -> u8 {
    (v * 255.0).round() as u8
}

/// The picture spread over the whole stage, pixel edges kept.
fn stretched() -> VideoGeometry {
    VideoGeometry {
        fill_style: FillStyle::Stretch,
        smooth: false,
        ..VideoGeometry::default()
    }
}

/// One cue: its picture's size and pixels, where it sits, its chain and its fades' opacity.
#[derive(Clone)]
struct Cue {
    size: (u32, u32),
    px: Vec<Px>,
    geometry: VideoGeometry,
    look: Chain,
    opacity: f32,
    colour: Colour,
}

impl Cue {
    fn new(size: (u32, u32), px: Vec<Px>, look: Chain) -> Self {
        Self {
            size,
            px,
            geometry: stretched(),
            look,
            opacity: 1.0,
            colour: Colour::Premultiplied,
        }
    }

    fn solid(px: Px, look: Chain) -> Self {
        Self::new((1, 1), vec![px], look)
    }

    fn at(mut self, geometry: VideoGeometry) -> Self {
        self.geometry = geometry;
        self
    }

    fn faded(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self
    }
}

fn plain() -> Chain {
    Chain::default()
}

fn mode(mode: BlendMode) -> Chain {
    Chain::new(&[], mode)
}

/// A layer of a stage of `stage` pixels, filling its target, with pictures `first..` for `cues`.
fn layer(stage: (u32, u32), first: u64, cues: &[Cue]) -> Layer {
    Layer {
        guest: false,
        stage: StageId(uuid::Uuid::nil()),
        width: stage.0,
        height: stage.1,
        picture: Picture::Black,
        cues: (cues.iter().zip(first..))
            .map(|(c, picture)| CuePicture {
                picture,
                position: 0.0,
                left: f64::INFINITY,
                speed: 1.0,
                next: None,
                held: true,
                last: false,
                pass: 0,
                opacity: c.opacity,
                at_refresh: false,
                geometry: c.geometry,
                look: c.look,
                guest: false,
            })
            .collect(),
        place: Placement::whole(stage.0, stage.1),
        grid: None,
        blend: None,
        mask: None,
        warp: None,
    }
}

/// A graphics device that draws nothing: a texture is its number, those a pass draws into
/// counted, or refused while `most` textures are still held: those, and with `all` every other
/// (masks, pictures) too. With `by_size` it is `most` pixels.
#[derive(Clone)]
struct Counting(Rc<Counts>);

struct Counts {
    made: Cell<u32>,
    targets: Cell<u32>,
    /// Textures asked for and refused.
    refused: Cell<u32>,
    most: Cell<usize>,
    all: Cell<bool>,
    by_size: Cell<bool>,
    /// The most pixels a side of a texture has.
    widest: Cell<u32>,
    /// What is let go is held until [`Graphics::free`].
    put_off: Cell<bool>,
    held: RefCell<Vec<(Weak<u32>, usize)>>,
}

impl std::ops::Deref for Counting {
    type Target = Counts;
    fn deref(&self) -> &Counts {
        &self.0
    }
}

impl Counting {
    fn painter(most: usize) -> Painter<Self> {
        Painter::new(Self(Rc::new(Counts {
            made: Cell::new(0),
            targets: Cell::new(0),
            refused: Cell::new(0),
            most: Cell::new(most),
            all: Cell::new(false),
            by_size: Cell::new(false),
            widest: Cell::new(16_384),
            put_off: Cell::new(false),
            held: RefCell::default(),
        })))
        .unwrap()
    }

    /// A painter on which every texture made from now on counts.
    fn painter_of_all(most: usize) -> Painter<Self> {
        let painter = Self::painter(most);
        painter.device().all.set(true);
        painter
    }

    fn next(&self) -> Rc<u32> {
        self.made.set(self.made.get() + 1);
        Rc::new(self.made.get())
    }

    fn counted(&self, pixels: usize) -> Result<Rc<u32>, String> {
        if !self.put_off.get() {
            self.free();
        }
        let mut held = self.held.borrow_mut();
        let more = if self.by_size.get() { pixels } else { 1 };
        if held.iter().map(|(_, n)| n).sum::<usize>() + more > self.most.get() {
            self.refused.set(self.refused.get() + 1);
            return Err("no memory".into());
        }
        let texture = self.next();
        held.push((Rc::downgrade(&texture), more));
        Ok(texture)
    }

    fn other(&self, pixels: usize) -> Result<Rc<u32>, String> {
        if self.all.get() {
            self.counted(pixels)
        } else {
            Ok(self.next())
        }
    }
}

impl Graphics for Counting {
    type Texture = Rc<u32>;
    /// A [`Flight`]'s.
    type Fence = Weak<()>;
    fn done(fence: &Weak<()>) -> bool {
        fence.strong_count() == 0
    }
    fn empty(&self, w: usize, h: usize, _: TextureFormat) -> Result<Rc<u32>, String> {
        self.other(w * h)
    }
    fn format(_: &Rc<u32>) -> TextureFormat {
        TextureFormat::Bgra
    }
    fn replace(&self, _: &Rc<u32>, _: (u32, u32), _: &mut [u8], _: usize) -> Result<(), String> {
        Ok(())
    }
    fn grey(&self, w: usize, h: usize, _: &[u8]) -> Result<Rc<u32>, String> {
        self.other(w * h)
    }
    fn free(&self) {
        (self.held.borrow_mut()).retain(|(t, _)| t.strong_count() > 0);
    }
    fn widest(&self) -> u32 {
        self.widest.get()
    }
    fn target(&self, (w, h): (u32, u32)) -> Result<Rc<u32>, String> {
        assert!(w.max(h) <= self.widest.get(), "{w} x {h}");
        let texture = self.counted(w as usize * h as usize)?;
        self.targets.set(self.targets.get() + 1);
        Ok(texture)
    }
    fn label(_: &str, _: u32, _: [u8; 3]) -> Result<((u32, u32), Vec<u8>), String> {
        Err("no text".into())
    }
}

/// The plan of `layers`, the only ones on show, each cue's picture one of 4 x 4 pixels.
fn try_planned(
    painter: &mut Painter<Counting>,
    size: (u32, u32),
    layers: &[Layer],
    effects: bool,
) -> Result<Plan<Rc<u32>>, String> {
    let mut pictures = given(|c, _| {
        let texture = Rc::new(1000 + c.picture as u32);
        Ok(Some((texture, (4, 4), Colour::Premultiplied)))
    });
    painter.prepare(&[(target_key(0), size, layers)], effects, &mut pictures);
    painter.draw_on(0);
    painter.plan(size, layers, &[], effects, &mut pictures)
}

/// Nothing is on show for a moment.
fn cleared(painter: &mut Painter<Counting>) {
    painter.prepare(&[], true, &mut given(|_, _| Ok(None)));
}

fn planned(
    painter: &mut Painter<Counting>,
    size: (u32, u32),
    layers: &[Layer],
    effects: bool,
) -> Plan<Rc<u32>> {
    try_planned(painter, size, layers, effects).unwrap()
}

/// A plan on its way through the graphics card, which holds its textures until it is dropped.
type Flight = (Rc<()>, Plan<Rc<u32>>);

fn sent(painter: &mut Painter<Counting>, plan: Plan<Rc<u32>>) -> Flight {
    let draw = Rc::new(());
    painter.sent(Rc::downgrade(&draw));
    (draw, plan)
}

/// What a list of items is, in a word each.
fn words(items: &[Item<Rc<u32>>]) -> Vec<&'static str> {
    (items.iter())
        .map(|i| match i {
            Item::Quad(..) => "quad",
            Item::Copy { .. } => "copy",
            Item::Look { chain, .. } if chain.blends() => "blend",
            Item::Look { .. } => "effects",
            Item::Mesh { .. } => "mesh",
            Item::Area { .. } => "area",
        })
        .collect()
}

fn invert() -> Effect {
    Effect::Invert { min: 1.0, max: 0.0 }
}

/// Without effects and with every cue Normal, the same quads go straight to the target, with no
/// pass or texture more, whether or not what draws effects is there; a neutral effect counts
/// as none.
#[test]
fn a_show_without_effects_is_drawn_by_the_plain_draw_alone() {
    let neutral = Chain::new(&[Effect::Exposure { stops: 0.0 }], BlendMode::Normal);
    let cues = [
        Cue::solid([255; 4], plain()),
        Cue::solid([128; 4], neutral).faded(0.3),
        Cue::solid([9, 9, 9, 255], plain()).faded(0.0),
    ];
    let layers = [layer((64, 36), 0, &cues), masked(layer((64, 36), 0, &cues))];
    let quads = |effects: bool| {
        let mut painter = Counting::painter(usize::MAX);
        let plan = planned(&mut painter, (64, 36), &layers, effects);
        assert_eq!(words(&plan.items), ["quad", "quad", "quad", "quad", "mesh"]);
        assert_eq!(plan.passes.len(), 1, "the mask's own");
        assert_eq!(painter.device().targets.get(), 1);
        let all = plan
            .items
            .into_iter()
            .chain(plan.passes.into_iter().flat_map(|p| p.1));
        all.filter_map(|i| match i {
            Item::Quad(q, t, clip) => Some((q, t, clip)),
            _ => None,
        })
        .collect::<Vec<_>>()
    };
    let with = quads(true);
    assert_eq!(with, quads(false));
    assert_eq!(with.len(), 8);
}

/// The stage's black comes first; what is below is copied after the cues drawn before and just
/// before each cue that blends, several in one frame; effects alone need no copy. The whole of
/// it is drawn where the region lands, pixel for pixel, then put there.
#[test]
fn what_is_below_is_copied_before_every_cue_that_blends() {
    let half = VideoGeometry {
        fill_stage: false,
        scale: Pair { x: 8.0, y: 4.0 },
        translation: Pair { x: 16.0, y: 0.0 },
        ..stretched()
    };
    let cues = [
        Cue::solid([255; 4], plain()),
        Cue::solid([255; 4], mode(BlendMode::Multiply)),
        Cue::solid([255; 4], Chain::new(&[invert()], BlendMode::Normal)),
        Cue::solid([255; 4], mode(BlendMode::Screen)).at(half),
        Cue::solid([255; 4], mode(BlendMode::Add)).faded(0.0),
    ];
    let mut painter = Counting::painter(usize::MAX);
    let plan = planned(&mut painter, (64, 36), &[layer((64, 36), 0, &cues)], true);
    assert_eq!(words(&plan.items), ["quad"]);
    assert!(matches!(&plan.items[0], Item::Quad(_, t, clip)
        if *t == plan.passes[0].0 && (clip.width, clip.height) == (64, 36)));
    let [(_, inside)] = &plan.passes[..] else {
        panic!("{} passes", plan.passes.len());
    };
    assert_eq!(
        words(inside),
        ["quad", "quad", "copy", "blend", "effects", "copy", "blend"]
    );
    assert_eq!(
        painter.device().targets.get(),
        2,
        "one to draw in, one to copy to"
    );
    // The second copy is where that picture lands (32 x 16 at the right middle) and little more.
    let Item::Copy { from, .. } = &inside[5] else {
        panic!()
    };
    let (right, bottom) = (from.x + from.width, from.y + from.height);
    assert!((30..=32).contains(&from.x) && right == 64, "{from:?}");
    assert!(
        (8..=10).contains(&from.y) && (26..=28).contains(&bottom),
        "{from:?}"
    );
    // The next frame makes no texture more.
    planned(&mut painter, (64, 36), &[layer((64, 36), 0, &cues)], true);
    assert_eq!(painter.device().targets.get(), 2);
    // With nothing built to draw them: all plain, straight onto the target.
    let plan = planned(&mut painter, (64, 36), &[layer((64, 36), 0, &cues)], false);
    assert!(plan.passes.is_empty());
    assert_eq!(words(&plan.items), ["quad"; 6]);
}

fn masked(mut layer: Layer) -> Layer {
    layer.mask = Some(crate::mask::Mask {
        width: 1,
        height: 1,
        pixels: vec![255].into(),
        generation: 1,
    });
    layer
}

fn edges(mut layer: Layer) -> Layer {
    layer.blend = Some(LayerBlend {
        rects: Vec::new(),
        own: 0,
        gamma: 1.0,
    });
    layer
}

fn warped(mut layer: Layer) -> Layer {
    let corner = |u: f64, v: f64| openlab_core::WarpVertex {
        uv: [u, v],
        at: [u * 0.9, v],
        q: 1.0,
    };
    let corners = [corner(0.0, 0.0), corner(1.0, 0.0), corner(0.0, 1.0)];
    layer.warp = Some(corners.to_vec().into());
    layer
}

fn on_stage(stage: u128, mut layer: Layer) -> Layer {
    layer.stage = StageId(uuid::Uuid::from_u128(stage));
    layer
}

/// Every quad of a plan and where it is cut, the passes' first, with the sizes of what the
/// passes draw into.
fn quads(painter: &Painter<Counting>, plan: &Plan<Rc<u32>>) -> Vec<String> {
    let sizes: Vec<_> = (painter.warp_targets.iter()).map(|k| k.size).collect();
    let inside = plan.passes.iter().flat_map(|p| &p.1);
    (inside.chain(&plan.items))
        .map(|i| match i {
            Item::Quad(q, _, clip) => format!("{q:?} {clip:?}"),
            Item::Look { quad, clip, .. } => format!("effects {quad:?} {clip:?}"),
            Item::Mesh { corners, clip, .. } => format!("{corners:?} {clip:?}"),
            Item::Copy { from, .. } => format!("copy {from:?}"),
            Item::Area { bytes, clip, .. } => format!("{bytes:?} {clip:?}"),
        })
        .chain([format!("{sizes:?}")])
        .collect()
}

/// No memory for the textures a blend needs, whatever else its layer has a texture of its own
/// for, and beside a layer that needs one: the cue is drawn as Normal with its effects, exactly
/// as one with no blend mode is, its picture is told once, and the display fails only where it
/// would without blend modes. Once a picture has gone and left memory it blends again.
#[test]
fn a_blend_without_textures_to_blend_with_is_drawn_as_normal_and_told_once() {
    let cues = |blend: bool| {
        let of = |m| if blend { m } else { BlendMode::Normal };
        [
            Cue::solid([255; 4], plain()),
            Cue::solid([255; 4], mode(of(BlendMode::Multiply))),
            Cue::solid([255; 4], Chain::new(&[invert()], of(BlendMode::Add))),
        ]
    };
    type Make<'a> = &'a dyn Fn(Layer) -> Vec<Layer>;
    let kinds: [(&str, Make<'_>); 5] = [
        ("masked", &|l| vec![masked(l)]),
        ("whole", &|l| vec![l]),
        ("edge blended", &|l| vec![edges(l)]),
        ("warped", &|l| vec![warped(l)]),
        ("beside a masked one", &|l| {
            let other = layer((l.width, l.height), 50, &[Cue::solid([9; 4], plain())]);
            vec![l, masked(on_stage(1, other))]
        }),
    ];
    for size in [(1920, 1080), (7680, 4320)] {
        for (kind, make) in &kinds {
            let asked = make(layer(size, 5, &cues(true)));
            let as_normal = make(layer(size, 5, &cues(false)));
            // One more where they are drawn smaller to blend: what they are drawn in without is kept.
            let mut free = Counting::painter(usize::MAX);
            planned(&mut free, size, &asked, true);
            let needs = &(free.device().targets.get() as usize);
            for most in 0..=*needs {
                let what = format!("{kind} at {size:?}, {most} textures");
                let mut normal = Counting::painter(most);
                let want = try_planned(&mut normal, size, &as_normal, true);
                let mut painter = Counting::painter(most);
                let mut told = Vec::new();
                for frame in 0..3 {
                    let got = try_planned(&mut painter, size, &asked, true);
                    assert_eq!(got.is_ok(), want.is_ok(), "{what}, frame {frame}");
                    if let (Ok(got), Ok(want)) = (&got, &want) {
                        let same = quads(&painter, got) == quads(&normal, want);
                        assert_eq!(same, most < *needs, "{what}, frame {frame}");
                    }
                    let events = painter.effects_events::<()>(None);
                    told.extend(events.iter().map(|(p, b)| (*p, b.is_err())));
                }
                let both = vec![(Some(6), true), (Some(7), true)];
                let none = Vec::new();
                // A display that fails anyway tells no more.
                let less = most < *needs && want.is_ok();
                assert_eq!(told, if less { both } else { none }, "{what}");

                painter.device().most.set(usize::MAX);
                cleared(&mut painter);
                let again = planned(&mut painter, size, &asked, true);
                assert_eq!(blended(&again), 2, "{what}");
                assert!(painter.effects_events::<()>(None).is_empty(), "{what}");
            }
        }
    }
}

/// How many cues of a plan are blended.
fn blended(plan: &Plan<Rc<u32>>) -> usize {
    let inside = plan.passes.iter().flat_map(|p| words(&p.1));
    inside.filter(|w| *w == "blend").count()
}

/// Every way to put two or three stages on a display, each whole, masked, edge blended or warped,
/// and with a cue that blends or not; with at least one that does.
fn stage_orders(size: (u32, u32)) -> Vec<Vec<(usize, bool)>> {
    let one: Vec<(usize, bool)> = (0..4).flat_map(|k| [(k, false), (k, true)]).collect();
    let mut all: Vec<Vec<(usize, bool)>> = Vec::new();
    for a in &one {
        for b in &one {
            all.push(vec![*a, *b]);
            // Three at the size where they are drawn smaller than they land.
            if size.0 > 1920 {
                all.extend(one.iter().map(|c| vec![*a, *b, *c]));
            }
        }
    }
    all.retain(|stages| stages.iter().any(|(_, blends)| *blends));
    all
}

fn stages_of(size: (u32, u32), stages: &[(usize, bool)], blend: bool) -> Vec<Layer> {
    (stages.iter().zip(1..))
        .map(|(&(kind, blends), n)| {
            let look = if blend && blends {
                mode(BlendMode::Multiply)
            } else {
                plain()
            };
            let l = on_stage(n, layer(size, 10 * n as u64, &[Cue::solid([9; 4], look)]));
            match kind {
                0 => l,
                1 => masked(l),
                2 => edges(l),
                _ => warped(l),
            }
        })
        .collect()
}

/// With room for few textures, masks counted, in every order of the stages: whatever is drawn
/// when no cue blends is drawn when some do, at every frame, also after frames without, when the
/// kept textures are of other sizes; and where there is room for all the blends need they are
/// blended at once. Without it nothing more is asked for, frame after frame.
#[test]
fn whatever_is_drawn_without_blend_modes_is_drawn_with_them() {
    for size in [(1920, 1080), (7680, 4320)] {
        for stages in stage_orders(size) {
            let asked = stages_of(size, &stages, true);
            let as_normal = stages_of(size, &stages, false);
            let blends = stages.iter().filter(|(_, blends)| *blends).count();
            let mut free = Counting::painter_of_all(usize::MAX);
            planned(&mut free, size, &asked, true);
            let needs = free.device().held.borrow().len();
            for most in 1..=6 {
                let mut normal = Counting::painter_of_all(most);
                let draws = try_planned(&mut normal, size, &as_normal, true).is_ok();
                for before in [0, 2] {
                    let what =
                        format!("{stages:?} at {size:?}, {most} of {needs}, {before} before");
                    let mut painter = Counting::painter_of_all(most);
                    for _ in 0..before {
                        let got = try_planned(&mut painter, size, &as_normal, true);
                        assert_eq!(got.is_ok(), draws, "{what}");
                    }
                    for frame in 0..5 {
                        let refused = painter.device().refused.get();
                        let got = try_planned(&mut painter, size, &asked, true);
                        assert_eq!(got.is_ok(), draws, "{what}, frame {frame}");
                        let again = frame > 1 && painter.device().refused.get() > refused;
                        assert!(!draws || !again, "{what}, frame {frame}: asked again");
                        if needs <= most && before == 0 {
                            assert_eq!(blended(&got.unwrap()), blends, "{what}, frame {frame}");
                        }
                    }
                }
            }
        }
    }
}

/// A texture there is no room for while the last frame is still being drawn costs the layers
/// beside it none of theirs: a stage's mask is changed while the frame with the old one is.
#[test]
fn a_texture_missing_for_a_frame_leaves_the_others_kept() {
    let size = (1920, 1080);
    let mut layers = stages_of(size, &[(1, false); 3], false);
    let mut painter = Counting::painter_of_all(6);
    let plan = planned(&mut painter, size, &layers, true);
    let in_flight = sent(&mut painter, plan);
    if let Some(mask) = &mut layers[0].mask {
        mask.generation = 2;
    }
    for _ in 0..3 {
        assert!(try_planned(&mut painter, size, &layers, true).is_err());
        assert!(painter.may_fit_next());
    }
    drop(in_flight);
    planned(&mut painter, size, &layers, true);
    assert_eq!(painter.device().targets.get(), 3, "none made again");
}

/// What comes to a display that draws a stage already.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Comes {
    Picture,
    Mask,
    Warp,
    Edges,
    Blend,
}

/// What one display did in one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Did {
    Drew,
    Skipped,
    Failed,
}

/// Displays drawn frame by frame on one graphics card by one painter, as the stage host draws
/// them.
struct Room {
    painter: Painter<Counting>,
    /// The pictures up, by number.
    pictures: HashMap<u64, pictures::Picture<Counting>>,
    /// A side of those not of one pixel.
    sides: HashMap<u64, u32>,
    /// The displays are as large as a blend may be, no two of one size.
    wide: bool,
    /// Pictures that were over for want of a texture.
    broken: Vec<u64>,
    /// Frames the card is busy with, each with the frame it is done in.
    flying: Vec<(usize, Flight)>,
}

/// How a run goes.
#[derive(Clone, Copy, Debug)]
struct Run<'a> {
    /// Whether each display's cue blends.
    blends: &'a [bool],
    /// The displays in the order they are drawn.
    order: &'a [usize],
    comes: Comes,
    /// To which display.
    to: usize,
    most: usize,
    /// Frames a draw is held for after its own; `0`: done before the next draw.
    held: usize,
}

const COMES_AT: usize = 4;

impl Room {
    fn new(most: usize) -> Self {
        Self {
            painter: Counting::painter_of_all(most),
            pictures: HashMap::new(),
            sides: HashMap::new(),
            wide: false,
            broken: Vec::new(),
            flying: Vec::new(),
        }
    }

    /// What `display` shows in `frame`: its own size, a stage of its own, and from `COMES_AT` on
    /// what comes to it.
    fn layers(&self, run: Run<'_>, blend: bool, display: usize, frame: usize) -> Vec<Layer> {
        let size = Self::size(display);
        let look = |on: bool| if on { mode(BlendMode::Add) } else { plain() };
        let of = |n: usize, look| {
            let l = layer(size, n as u64, &[Cue::solid([9; 4], look)]);
            on_stage(n as u128, l)
        };
        let mut layers = vec![of(display, look(blend && run.blends[display]))];
        if frame >= COMES_AT && display == run.to {
            let on = |f: fn(Layer) -> Layer| f(of(10 + display, plain()));
            layers.push(match run.comes {
                Comes::Picture => on(|l| l),
                Comes::Mask => on(masked),
                Comes::Warp => on(warped),
                Comes::Edges => on(edges),
                Comes::Blend => of(10 + display, look(blend)),
            });
        }
        for l in &mut layers {
            l.cues.retain(|c| !self.broken.contains(&c.picture));
        }
        layers
    }

    fn size_of(&self, display: usize) -> (u32, u32) {
        if self.wide {
            (8192, 4096 - 2 * display as u32)
        } else {
            Self::size(display)
        }
    }

    fn size(display: usize) -> (u32, u32) {
        [(1920, 1080), (1280, 720), (1024, 768)][display]
    }

    /// Tells the painter of all that is on show, the pictures new there opened.
    fn show(&mut self, shown: &[(usize, Vec<Layer>)]) {
        for cue in shown.iter().flat_map(|(_, l)| l).flat_map(|l| &l.cues) {
            if !self.pictures.contains_key(&cue.picture) && !self.broken.contains(&cue.picture) {
                let side = self.sides.get(&cue.picture).copied().unwrap_or(1);
                let pixels = vec![9; (side * side * 4) as usize];
                let up = pictures::Picture::drawn((side, side), pixels).of_guest(cue.guest);
                self.pictures.insert(cue.picture, up);
            }
        }
        let on: Vec<OnShow<'_>> = (shown.iter())
            .map(|(d, layers)| (target_key(d), self.size_of(*d), layers.as_slice()))
            .collect();
        let device = self.painter.device().clone();
        let mut failed = Vec::new();
        let mut pictures = Shown::new(&device, &mut self.pictures, &mut failed, 0.0, false);
        self.painter.prepare(&on, true, &mut pictures);
        self.over(failed);
    }

    fn over(&mut self, failed: Vec<PictureEvent>) {
        (self.broken).extend(failed.iter().map(|e| match e {
            PictureEvent::Failed(picture, _) => *picture,
            e => panic!("{e:?}"),
        }));
    }

    /// Draws `layers` on `display`, all that was shown.
    fn plan(&mut self, display: usize, layers: &[Layer]) -> (Did, Option<Plan<Rc<u32>>>) {
        let size = self.size_of(display);
        self.painter.draw_on(display);
        let device = self.painter.device().clone();
        let mut failed = Vec::new();
        let mut shown = Shown::new(&device, &mut self.pictures, &mut failed, 0.0, false);
        let got = (self.painter).plan(size, layers, &[], true, &mut shown);
        self.over(failed);
        match got {
            Ok(plan) => (Did::Drew, Some(plan)),
            Err(_) if self.painter.may_fit_next() => (Did::Skipped, None),
            Err(_) => (Did::Failed, None),
        }
    }

    /// [`Self::plan`] of the only display on show.
    fn draw(&mut self, display: usize, layers: &[Layer]) -> (Did, Option<Plan<Rc<u32>>>) {
        self.show(&[(display, layers.to_vec())]);
        self.plan(display, layers)
    }

    /// The picture is over.
    fn gone(&mut self, picture: u64) {
        self.pictures.remove(&picture);
    }

    /// Draws all that is on show in `frame`, each display's draw held for `held` frames after its
    /// own: what each did, and how many cues it blended.
    fn frame(&mut self, frame: usize, held: usize, shown: &[(usize, Vec<Layer>)]) -> Vec<Did> {
        self.frame_blended(frame, held, shown)
            .into_iter()
            .map(|(did, _)| did)
            .collect()
    }

    fn frame_blended(
        &mut self,
        frame: usize,
        held: usize,
        shown: &[(usize, Vec<Layer>)],
    ) -> Vec<(Did, usize)> {
        self.flying.retain(|(done, _)| *done > frame);
        self.show(shown);
        (shown.iter())
            .map(|(display, layers)| {
                self.flying.retain(|(done, _)| *done > frame);
                let (did, plan) = self.plan(*display, layers);
                let blends = plan.as_ref().map_or(0, blended);
                if let Some(plan) = plan {
                    let flight = sent(&mut self.painter, plan);
                    self.flying.push((frame + held, flight));
                }
                (did, blends)
            })
            .collect()
    }

    /// `frames` frames of `run`, with its blend modes or without: what each display did in each.
    fn run(&mut self, run: Run<'_>, blend: bool, frames: usize) -> Vec<Vec<Did>> {
        let mut all = Vec::new();
        for frame in 0..frames {
            let mut did = vec![Did::Drew; run.blends.len()];
            let shown: Vec<(usize, Vec<Layer>)> = (run.order.iter())
                .map(|&d| (d, self.layers(run, blend, d, frame)))
                .collect();
            self.flying
                .retain(|(done, _)| run.held > 0 && *done > frame);
            self.show(&shown);
            for (display, layers) in &shown {
                self.flying
                    .retain(|(done, _)| run.held > 0 && *done > frame);
                let (what, plan) = self.plan(*display, layers);
                did[*display] = what;
                if what == Did::Skipped && run.held > 1 {
                    // Asked for again at once, nothing done meanwhile.
                    self.show(&shown);
                    assert_eq!(self.plan(*display, layers).0, Did::Skipped, "{run:?}");
                }
                if let Some(plan) = plan {
                    let flight = sent(&mut self.painter, plan);
                    self.flying.push((frame + run.held, flight));
                }
            }
            all.push(did);
        }
        all
    }
}

/// Every order of `n` displays.
fn orders(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![Vec::new()];
    }
    (orders(n - 1).iter())
        .flat_map(|o| {
            (0..n).map(move |at| {
                let mut o = o.clone();
                o.insert(at, n - 1);
                o
            })
        })
        .collect()
}

/// With the same memory, whatever two or three displays draw without blend modes they draw with
/// them, frame for frame, apart from a few frames skipped at a change: in every order, whichever
/// of them blend, whatever comes to whichever of them, and while the graphics card is slow to
/// be done with a frame. No picture is broken and no display failed that would not be anyway,
/// and nothing is made or asked for again at every frame.
#[test]
fn displays_draw_with_blend_modes_what_they_draw_without() {
    let frames = 16;
    for n in [2, 3] {
        let looks: Vec<Vec<bool>> = (1..1 << n)
            .map(|bits| (0..n).map(|d| bits & (1 << d) != 0).collect())
            .collect();
        for (blends, order) in
            (looks.iter()).flat_map(|b| orders(n).into_iter().map(move |o| (b, o)))
        {
            use Comes::{Blend, Edges, Mask, Picture, Warp};
            for comes in [Picture, Mask, Warp, Edges, Blend] {
                for (to, most, held) in (0..n)
                    .flat_map(|to| (n..=3 * n + 2).map(move |m| (to, m)))
                    .flat_map(|(to, m)| [0, 1, 2].map(|held| (to, m, held)))
                {
                    let run = Run {
                        blends,
                        order: &order,
                        comes,
                        to,
                        most,
                        held,
                    };
                    let (mut without, mut with) = (Room::new(most), Room::new(most));
                    let want = without.run(run, false, frames);
                    let got = with.run(run, true, frames);
                    assert_eq!(with.broken, without.broken, "{run:?}");
                    for d in 0..n {
                        let lost: Vec<usize> = (0..frames)
                            .filter(|f| want[*f][d] == Did::Drew && got[*f][d] != Did::Drew)
                            .collect();
                        assert!(lost.len() <= 2 * held + 1, "{run:?}: {d} lost {lost:?}");
                        let late = lost.iter().any(|f| *f > COMES_AT + 2 * held + 1);
                        assert!(!late, "{run:?}: {d} lost {lost:?}");
                        let failed = |did: &[Vec<Did>]| did.iter().any(|f| f[d] == Did::Failed);
                        assert!(!failed(&got) || failed(&want), "{run:?}: {d} failed");
                    }
                }
            }
        }
    }
}

/// Over a long run with too little room for a blend, it is tried only at a change, and every
/// texture made once: nothing is made or asked for at each frame.
#[test]
fn a_blend_with_no_room_makes_and_asks_for_nothing_at_every_frame() {
    for blends in [[true, false], [false, true], [true, true]] {
        for order in orders(2) {
            for (comes, to) in [Comes::Mask, Comes::Picture, Comes::Blend]
                .into_iter()
                .flat_map(|c| [(c, 0), (c, 1)])
            {
                for most in 4..=8 {
                    let run = Run {
                        blends: &blends,
                        order: &order,
                        comes,
                        to,
                        most,
                        held: 1,
                    };
                    let mut room = Room::new(most);
                    let did = room.run(run, true, 600);
                    let device = room.painter.device();
                    let (made, refused) = (device.targets.get(), device.refused.get());
                    assert!(made <= 12 && refused <= 12, "{run:?}: {made}, {refused}");
                    let missed = did.iter().flatten().filter(|d| **d != Did::Drew).count();
                    assert!(missed <= 4, "{run:?}: {missed} frames missed");
                }
            }
        }
    }
}

/// A display's mask or new picture takes the room of another display's blend, which gives it up
/// for good: whichever is drawn first, neither skips on and on, and the textures are not made
/// again at every frame.
#[test]
fn a_display_gets_the_room_of_another_displays_blend_and_keeps_it() {
    for comes in [Comes::Mask, Comes::Picture] {
        for order in [[1, 0], [0, 1]] {
            let run = Run {
                blends: &[false, true],
                order: &order,
                comes,
                to: 0,
                // Both displays' pictures, and the blend's two textures or what replaces them.
                most: if comes == Comes::Mask { 5 } else { 4 },
                held: 1,
            };
            let mut room = Room::new(run.most);
            let did = room.run(run, true, 600);
            let missed = did.iter().flatten().filter(|d| **d != Did::Drew).count();
            assert!(missed <= 4, "{run:?}: {missed} frames missed");
            assert!(room.broken.is_empty(), "{run:?}");
            let made = room.painter.device().targets.get();
            assert!(made <= 3, "{run:?}: {made} made");
        }
    }
}

/// A display is drawn again soon after a frame it skipped, the graphics card not yet done with
/// the last one it drew: it skips again, for as long as that takes, and neither the new picture
/// nor the display is given up. With nothing under way it is, as with no blend mode.
#[test]
fn a_redraw_soon_after_a_skip_skips_until_the_last_frame_is_done() {
    let size = (1920, 1080);
    for by_picture in [true, false] {
        for slow in [1, 2, 3, 20] {
            let up = layer(size, 5, &[Cue::solid([9; 4], mode(BlendMode::Add))]);
            let beside = on_stage(1, layer(size, 0, &[Cue::solid([9; 4], plain())]));
            let beside = if by_picture { beside } else { masked(beside) };
            // The two pictures', and the blend's two or the mask and what it is drawn in.
            let mut room = Room::new(4);
            let (_, plan) = room.draw(0, std::slice::from_ref(&up));
            let plan = plan.unwrap();
            assert_eq!(blended(&plan), 1);
            let flight = sent(&mut room.painter, plan);
            // No room beside the blend.
            room.painter
                .device()
                .most
                .set(if by_picture { 3 } else { 4 });
            let layers = [up, beside];
            for draw in 1..slow {
                let did = room.draw(0, &layers).0;
                assert_eq!(did, Did::Skipped, "{by_picture}, {slow}: draw {draw}");
            }
            drop(flight);
            assert_eq!(room.draw(0, &layers).0, Did::Drew, "{by_picture}, {slow}");
            assert!(room.broken.is_empty(), "{by_picture}, {slow}");

            // Less than it needs whatever the modes, with nothing under way.
            room.painter.device().most.set(0);
            let mut more = layers.to_vec();
            more.push(masked(on_stage(2, layer(size, 7, &[]))));
            assert_eq!(room.draw(0, &more).0, Did::Failed);
        }
    }
}

/// A display with no room for its masked stage has failed; a cue on another display ends, which
/// blends again and takes the room that leaves: the failed display gets it, after no more than
/// the draws that hold it, and no picture is broken for the blend.
#[test]
fn a_failed_display_comes_back_when_a_blend_took_the_room_it_needs() {
    for blend in [false, true] {
        let mut room = Room::new(4_000_000);
        room.painter.device().by_size.set(true);
        room.sides = [(1, 100), (2, 1400), (3, 600)].into();
        let look = if blend { mode(BlendMode::Add) } else { plain() };
        let both = [Cue::solid([9; 4], look), Cue::solid([9; 4], plain())];
        let up = |cues| (1, vec![layer(Room::size(1), 1, cues)]);
        let beside = layer(Room::size(0), 3, &[Cue::solid([9; 4], plain())]);
        let beside = (0, vec![masked(on_stage(1, beside))]);
        for frame in 0..3 {
            assert_eq!(room.frame(frame, 1, &[up(&both)]), [Did::Drew]);
        }
        let shown = [up(&both), beside.clone()];
        let did: Vec<_> = (3..8).map(|f| room.frame(f, 1, &shown)).collect();
        assert_eq!(did[4], [Did::Drew, Did::Failed], "{blend}");
        room.gone(2);
        let shown = [up(&both[..1]), beside];
        let did: Vec<_> = (8..13).map(|f| room.frame(f, 1, &shown)).collect();
        assert!(did.iter().all(|d| d[0] == Did::Drew), "{blend}: {did:?}");
        let missed = did.iter().filter(|d| d[1] != Did::Drew).count();
        assert!(missed <= usize::from(blend), "{blend}: {did:?}");
        assert!(did.iter().all(|d| d[1] != Did::Failed), "{blend}: {did:?}");
        assert!(room.broken.is_empty(), "{blend}");
    }
}

/// Two displays of different sizes blend with room for one, a third picture beside them: once the
/// second blend has started it is the first display's that is drawn, whichever ran before, and
/// neither comes or goes again until there is room, also when a picture has gone that leaves too
/// little. Nothing is asked for meanwhile. Then both are drawn, for good.
#[test]
fn a_blend_is_never_back_for_less_than_it_can_stay() {
    for order in [[0, 1], [1, 0]] {
        for held in [0, 1, 2] {
            // The pictures, one plain beside them, and what one display blends with.
            let mut room = Room::new(5);
            let look = |on| Cue::solid([9; 4], if on { mode(BlendMode::Add) } else { plain() });
            let mut seen = [String::new(), String::new()];
            let mut asked = 0;
            for frame in 0..40 {
                let shown = order.map(|display| {
                    let mut cues = vec![look(display == 0 || frame >= 7)];
                    if display == 0 && frame < 20 {
                        cues.push(look(false));
                    }
                    let l = layer(Room::size(display), 8 * display as u64 + 8, &cues);
                    (display, vec![on_stage(display as u128, l)])
                });
                let refused = room.painter.device().refused.get();
                match frame {
                    15 => asked = refused,
                    20 => {
                        assert_eq!(refused, asked, "asked on");
                        room.gone(9);
                    }
                    30 => {
                        room.painter.device().most.set(9);
                        room.show(&[]);
                    }
                    _ => {}
                }
                let did = room.frame_blended(frame, held, &shown);
                for ((display, _), (did, blends)) in shown.iter().zip(did) {
                    assert_eq!(did, Did::Drew);
                    seen[*display].push(if blends == 1 { 'B' } else { '.' });
                }
            }
            let what = format!("order {order:?}, held {held}: {seen:?}");
            let settled = 7 + 2 * held + 2;
            let [first, second] = order.map(|d| &seen[d]);
            assert!(first[settled..].chars().all(|c| c == 'B'), "{what}");
            assert!(second[settled..30].chars().all(|c| c == '.'), "{what}");
            assert!(second[30 + held + 2..].chars().all(|c| c == 'B'), "{what}");
            assert!(seen[0].starts_with("BBBBBBB"), "{what}");
            for seen in &seen {
                assert!(!seen.contains(".B.") && !seen.contains("BB.B"), "{what}");
            }
        }
    }
}

/// Pictures go one after another on a display that blends, each perhaps leaving room to blend
/// again, while another display waits for the room of its new picture: it gets it first, and
/// misses no more than without blend modes but for a few frames.
#[test]
fn pictures_that_go_do_not_keep_a_display_waiting() {
    let run = |every: usize, held: usize, order: [usize; 2], blend: bool| {
        // The four pictures and one more: not a blend's two.
        let mut room = Room::new(5);
        let look = if blend { mode(BlendMode::Add) } else { plain() };
        let one = [Cue::solid([9; 4], plain())];
        let mut second = 100;
        let mut missed = 0;
        for frame in 0..600 {
            if frame > 0 && frame % every == 0 {
                room.gone(second);
                second += 1;
            }
            let mut zero = layer(Room::size(0), 0, &[Cue::solid([9; 4], look)]);
            zero.cues.extend(layer(Room::size(0), second, &one).cues);
            let mut other = layer(Room::size(1), 10, &one);
            if frame >= 10 {
                other.cues.extend(layer(Room::size(1), 11, &one).cues);
            }
            let shown = [(0, vec![zero]), (1, vec![on_stage(1, other)])];
            let did = room.frame(frame, held, &order.map(|d| shown[d].clone()));
            // Before that the blend has just the room, once the picture that went is drawn no more:
            // its display waits for that each time.
            if frame >= 10 {
                missed += did.iter().filter(|d| **d != Did::Drew).count();
            }
        }
        (missed, room.broken.len())
    };
    for every in [1, 2, 3, 4, 6] {
        for held in [1, 2, 3] {
            for order in [[0, 1], [1, 0]] {
                let what = format!("every {every}, held {held}, {order:?}");
                let (without, with) = (
                    run(every, held, order, false),
                    run(every, held, order, true),
                );
                assert!(
                    with.0 <= without.0 + 2 * held + 2,
                    "{what}: {with:?} with, {without:?} without"
                );
                assert!(with.1 <= without.1, "{what}: {with:?}, {without:?}");
            }
        }
    }
}

/// A display that waits for room goes, blending or not: the blends of the other are back as soon
/// as the frames under way are done.
#[test]
fn a_display_that_goes_as_it_waits_keeps_no_blend_off() {
    for look in [plain(), mode(BlendMode::Add)] {
        let mut room = Room::new(4);
        let of = |display: usize, look| {
            let l = layer(
                Room::size(display),
                display as u64,
                &[Cue::solid([9; 4], look)],
            );
            (display, vec![on_stage(display as u128, l)])
        };
        // Its blends come after the other's.
        let stays = of(1, mode(BlendMode::Add));
        let mut goes = of(0, look);
        goes.1[0] = masked(goes.1[0].clone());
        room.frame(0, 2, std::slice::from_ref(&stays));
        assert_eq!(room.frame(1, 2, &[goes, stays.clone()])[0], Did::Skipped);
        room.gone(0);
        let blends = (2..12).map(|f| room.frame_blended(f, 2, std::slice::from_ref(&stays))[0].1);
        let blends: Vec<usize> = blends.collect();
        assert!(blends[4..].iter().all(|n| *n == 1), "{look:?}: {blends:?}");
    }
}

/// An audition holds the memory a blend of the show needs, on a display that stays or none: it is
/// over as soon as the show's blend starts, which is drawn once the frames under way are done.
#[test]
fn a_blend_of_the_show_takes_the_room_of_an_audition() {
    for plugged in [true, false] {
        let mut room = Room::new(3);
        let of = |n: usize, look| {
            let l = layer(Room::size(n), n as u64, &[Cue::solid([9; 4], look)]);
            on_stage(n as u128, l)
        };
        let (blends, tried) = (of(0, mode(BlendMode::Add)), auditioned(of(1, plain())));
        let tried = (1, vec![tried]);
        room.frame(0, 1, std::slice::from_ref(&tried));
        let mut drawn = Vec::new();
        for frame in 1..8 {
            let mut shown = vec![(0, vec![blends.clone()])];
            shown.extend((plugged && room.broken.is_empty()).then(|| tried.clone()));
            drawn.push(room.frame_blended(frame, 1, &shown)[0].1);
        }
        assert_eq!(room.broken, [1], "{plugged}");
        assert!(drawn[3..].iter().all(|n| *n == 1), "{plugged}: {drawn:?}");
    }
}

/// Whatever came and went before, in whatever order: displays, blends, masks, auditions. The same
/// things on show end up drawn the same as on a stage host that has shown nothing else.
#[test]
fn what_is_drawn_depends_on_what_is_on_show_alone() {
    /// What is on one display: its cue blends, its stage is masked, a plain cue is beside it, and
    /// an audition is on a stage of its own there, which blends.
    type On = [bool; 5];
    let layers = |display: usize, on: &On, over: &[u64], run: u64| {
        let [blends, masks, beside, tried, tried_blends] = *on;
        let look = |on| if on { mode(BlendMode::Add) } else { plain() };
        let first = 10 * display as u64;
        let mut cues = vec![Cue::solid([9; 4], look(blends))];
        cues.extend(beside.then(|| Cue::solid([9; 4], plain())));
        let mut l = layer(Room::size(display), first, &cues);
        l = on_stage(display as u128, if masks { masked(l) } else { l });
        let mut all = vec![l];
        if tried {
            let of = &[Cue::solid([9; 4], look(tried_blends))];
            // Each start of an audition is a picture of its own.
            let l = layer(Room::size(display), first + 5 + 100 * run, of);
            all.push(auditioned(on_stage(10 + display as u128, l)));
        }
        for l in &mut all {
            l.cues.retain(|c| !over.contains(&c.picture));
        }
        all.retain(|l| !l.guest || !l.cues.is_empty());
        all
    };
    let mut seed = 7u64;
    let mut next = |n: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963);
        (seed >> 33) % n
    };
    for round in 0..200 {
        // Always enough for what the show draws whatever is blended.
        let most = 12 + next(10) as usize;
        let held = next(3) as usize;
        let mut room = Room::new(most);
        let mut on: [Option<On>; 3] = [None; 3];
        let mut runs = [0u64; 3];
        let mut frame = 0;
        let mut last = Vec::new();
        let mut shown = Vec::new();
        for change in 0..12 {
            let d = next(3) as usize;
            match &mut on[d] {
                Some(is) if next(4) > 0 => {
                    let what = next(5) as usize;
                    is[what] = !is[what];
                    runs[d] += u64::from(what == 3);
                }
                is @ Some(_) => *is = None,
                is => *is = Some(std::array::from_fn(|_| next(2) == 1)),
            }
            // What comes next may come before all is settled, but for the last.
            let frames = if change == 11 { 30 } else { next(4) as usize };
            for _ in 0..frames {
                shown = (0..3)
                    .filter_map(|d| Some((d, layers(d, on[d].as_ref()?, &room.broken, runs[d]))))
                    .collect();
                let there: Vec<u64> = (shown.iter().flat_map(|(_, l)| l))
                    .flat_map(|l| l.cues.iter().map(|c| c.picture))
                    .collect();
                room.pictures.retain(|p, _| there.contains(p));
                last = room.frame_blended(frame, held, &shown);
                frame += 1;
            }
        }
        let mut fresh = Room::new(most);
        let over = room.broken.clone();
        let mut want = Vec::new();
        for frame in 0..30 {
            for (_, layers) in &mut shown {
                for l in layers.iter_mut() {
                    l.cues.retain(|c| !fresh.broken.contains(&c.picture));
                }
                layers.retain(|l| !l.guest || !l.cues.is_empty());
            }
            want = fresh.frame_blended(frame, held, &shown);
        }
        assert_eq!(
            last, want,
            "round {round}, room {most}, held {held}: {on:?}, over {over:?}"
        );
        assert!(fresh.broken.is_empty(), "round {round}: {:?}", fresh.broken);
    }
}

/// Where a texture let go keeps its memory until that is asked back (Direct3D), a new picture
/// still gets a blend's room at once, or once the draw that holds it is done.
#[test]
fn a_blends_room_is_asked_back_where_letting_go_puts_it_off() {
    let size = Room::size(0);
    let cues = [
        Cue::solid([9; 4], mode(BlendMode::Add)),
        Cue::solid([9; 4], plain()),
    ];
    for under_way in [false, true] {
        let mut room = Room::new(3);
        room.painter.device().put_off.set(true);
        let first = room.draw(0, &[layer(size, 0, &cues[..1])]).1.unwrap();
        assert_eq!(blended(&first), 1);
        let flight = under_way.then(|| sent(&mut room.painter, first));
        let both = [layer(size, 0, &cues)];
        if let Some(flight) = flight {
            assert_eq!(room.draw(0, &both).0, Did::Skipped);
            drop(flight);
        }
        assert_eq!(room.draw(0, &both).0, Did::Drew, "{under_way}");
        assert!(room.broken.is_empty(), "{under_way}");
    }
}

/// Blending with no room is tried again, once, when a picture goes, a display does or what is
/// blended changes, and not while a display fails for want of room.
#[test]
fn a_blend_with_no_room_is_tried_again_once_when_that_may_have_changed() {
    let cue = |look| Cue::solid([9; 4], look);
    let blend = cue(mode(BlendMode::Add));
    let of = |display: usize, cues: &[Cue]| {
        let l = layer(Room::size(display), 10 * display as u64, cues);
        (display, vec![on_stage(display as u128, l)])
    };
    // Its picture and one more, or as many more as the pictures beside it.
    let mut room = Room::new(5);
    let mut frame = 0;
    let mut refused = |room: &mut Room, shown: &[(usize, Vec<Layer>)]| {
        let before = room.painter.device().refused.get();
        for _ in 0..5 {
            assert_eq!(room.frame_blended(frame, 0, shown)[0], (Did::Drew, 0));
            frame += 1;
        }
        room.painter.device().refused.get() - before
    };
    let beside = of(1, &[cue(plain()), cue(plain()), cue(plain())]);
    let one = of(0, std::slice::from_ref(&blend));
    assert_eq!(refused(&mut room, &[one.clone(), beside.clone()]), 1);
    assert_eq!(refused(&mut room, &[one.clone(), beside.clone()]), 0);
    room.painter.device().most.set(4);
    room.gone(12);
    let beside = of(1, &[cue(plain()), cue(plain())]);
    assert_eq!(
        refused(&mut room, &[one, beside.clone()]),
        1,
        "a picture gone"
    );
    room.painter.device().most.set(5);
    let two = of(0, &[blend.clone(), blend]);
    assert_eq!(
        refused(&mut room, &[two.clone(), beside]),
        1,
        "another cue blends"
    );
    room.painter.device().most.set(3);
    room.gone(10);
    room.gone(11);
    assert_eq!(
        refused(&mut room, std::slice::from_ref(&two)),
        1,
        "a display gone"
    );
    // One that needs two textures whatever the modes.
    let mut masks = of(2, &[]);
    masks.1 = vec![
        masked(masks.1[0].clone()),
        masked(on_stage(9, masks.1[0].clone())),
    ];
    refused(&mut room, &[two.clone(), masks.clone()]);
    assert_eq!(
        room.frame(100, 0, &[two.clone(), masks.clone()])[1],
        Did::Failed
    );
    let made = room.painter.device().made.get();
    room.frame(101, 0, &[two.clone(), masks]);
    assert_eq!(
        room.painter.device().made.get(),
        made,
        "a display that fails"
    );
    room.painter.device().most.set(9);
    room.show(&[]);
    assert_eq!(room.frame_blended(102, 0, &[two])[0], (Did::Drew, 2));
    // What blends no more leaves no texture of its blend behind.
    let kept = |room: &Room| room.painter.warp_targets.iter().filter(|k| k.extra).count();
    assert_eq!(kept(&room), 2);
    room.show(&[]);
    assert_eq!(kept(&room), 0);
}

/// A picture that starts where a blend has taken the last room gets it: its cue is never broken
/// for a blend mode, and is where it cannot be drawn without one either.
#[test]
fn a_new_picture_takes_the_room_of_a_blend() {
    let size = (64, 36);
    for most in 0..=4 {
        for look in [plain(), mode(BlendMode::Add)] {
            let mut room = Room::new(most);
            let cues = [Cue::solid([9; 4], look), Cue::solid([9; 4], plain())];
            for up in [1, 1, 2, 2] {
                let mut l = layer(size, 0, &cues[..up]);
                l.cues.retain(|c| !room.broken.contains(&c.picture));
                assert_eq!(room.draw(0, &[l]).0, Did::Drew, "{most}, {look:?}");
            }
            let want: Vec<u64> = (most as u64..2).collect();
            assert_eq!(room.broken, want, "{most}, {look:?}");
        }
    }
}

/// `layer`, there for its cues alone, all auditioned beside the show's.
fn auditioned(mut layer: Layer) -> Layer {
    layer.cues.iter_mut().for_each(|c| c.guest = true);
    layer.guest = true;
    layer
}

/// Room for the show's blend and not for one of an audition too, on another display or another
/// stage of the same one, whichever comes first and with the last frames still under way: the
/// show's stays blended (or is as soon as those are done), the audition is drawn as Normal and
/// told once, and nothing is asked for at every frame. Once there is room it blends too.
#[test]
fn an_auditioned_blend_gives_way_to_the_shows() {
    let show = layer(
        Room::size(0),
        1,
        &[Cue::solid([9; 4], mode(BlendMode::Add))],
    );
    for beside in [false, true] {
        for most in [4, 5] {
            for first in ["show", "audition"] {
                let what = format!("beside {beside}, {most} textures, {first} first");
                let size = Room::size(usize::from(!beside));
                let tried = auditioned(on_stage(1, layer(size, 2, &show_cue())));
                let mut room = Room::new(most);
                let mut told = Vec::new();
                let mut asked = 0;
                let shown = |frame: usize| {
                    let shows = first == "show" || frame >= 3;
                    let tries = first == "audition" || frame >= 3;
                    let show = shows.then(|| show.clone());
                    let tried = tries.then(|| tried.clone());
                    if beside {
                        vec![(0, show.into_iter().chain(tried).collect())]
                    } else {
                        let on = |l: Option<Layer>| l.into_iter().collect::<Vec<_>>();
                        vec![(0, on(show)), (1, on(tried))]
                    }
                };
                for frame in 0..40 {
                    let did = room.frame_blended(frame, 2, &shown(frame));
                    assert!(did.iter().all(|(did, _)| *did == Did::Drew), "{what}");
                    if first == "show" || frame > 6 {
                        assert_eq!(did[0].1, 1, "{what}, frame {frame}");
                    }
                    if frame > 6 {
                        assert_eq!(did.iter().map(|(_, n)| n).sum::<usize>(), 1, "{what}");
                    }
                    let events = room.painter.effects_events::<()>(None);
                    told.extend(events.into_iter().map(|(p, _)| p));
                    if frame == 10 {
                        asked = room.painter.device().refused.get();
                    }
                }
                assert_eq!(told, [Some(2)], "{what}");
                assert!(room.broken.is_empty(), "{what}");
                assert_eq!(
                    room.painter.device().refused.get(),
                    asked,
                    "{what}: asked on"
                );

                room.painter.device().most.set(usize::MAX);
                room.show(&[]);
                let did = room.frame_blended(40, 2, &shown(40));
                assert_eq!(did.iter().map(|(_, n)| n).sum::<usize>(), 2, "{what}");
            }
        }
    }
}

fn show_cue() -> [Cue; 1] {
    [Cue::solid([9; 4], mode(BlendMode::Multiply))]
}

/// No room for the picture of an audition itself: it is over, alone, and the show's cue below it
/// goes on blended.
#[test]
fn an_auditioned_picture_with_no_room_is_over_and_the_shows_blend_stays() {
    let size = Room::size(0);
    let mut room = Room::new(3);
    let mut one = layer(size, 1, &show_cue());
    let (_, first) = room.draw(0, std::slice::from_ref(&one));
    assert_eq!(first.map(|p| blended(&p)), Some(1));
    let of_audition = auditioned(layer(size, 2, &[Cue::solid([9; 4], plain())]));
    one.cues.extend(of_audition.cues);
    let (_, both) = room.draw(0, &[one]);
    assert_eq!(both.map(|p| blended(&p)), Some(1));
    assert_eq!(room.broken, [2]);
    assert!(room.painter.effects_events::<()>(None).is_empty());
}

/// However large what an audition blends, or has masked, on a display of the show's: on another
/// stage, above or below, or on the show's own stage, the show's picture is drawn at the size it
/// has alone. An audition on a stage of its own is drawn smaller; one on the show's stage as
/// Normal, which is told once.
#[test]
fn an_audition_never_makes_the_shows_picture_smaller() {
    let size = (5120, 2880);
    let blending = || [Cue::solid([9; 4], mode(BlendMode::Add))];
    let show = |cues: &[Cue]| on_stage(1, layer(size, 1, cues));
    let tried = |cues: &[Cue]| auditioned(on_stage(2, layer(size, 50, cues)));
    let plains = [Cue::solid([9; 4], plain())];
    // How many textures are of the display's size, the others' sizes, and what is blended.
    let sizes = |layers: &[Layer]| {
        let mut painter = Counting::painter(usize::MAX);
        let plan = planned(&mut painter, size, layers, true);
        let (whole, small): (Vec<_>, Vec<_>) = (painter.warp_targets.iter().filter(|k| !k.guest))
            .map(|k| k.size)
            .partition(|s| *s == size);
        let told = painter.effects_events::<()>(None).len();
        (whole.len(), small, blended(&plan), told)
    };
    assert_eq!(sizes(&[show(&blending())]), (2, vec![], 1, 0));
    for showed_first in [true, false] {
        for made in [|l| l, masked, edges, warped] as [fn(Layer) -> Layer; 4] {
            let mut layers = [show(&blending()), made(tried(&blending()))];
            if !showed_first {
                layers.reverse();
            }
            let (whole, small, blends, told) = sizes(&layers);
            assert_eq!((whole, blends, told), (2, 2, 0));
            assert!(
                small.iter().all(|s| s.0 < size.0 && s.0 > 1000),
                "{small:?}"
            );
        }
    }
    // Two stages of the show's, masked, take nearly all there is.
    let both = [masked(show(&plains)), masked(on_stage(3, show(&plains)))];
    let three = [both[0].clone(), both[1].clone(), masked(tried(&plains))];
    assert_eq!(sizes(&both).0, 2);
    assert_eq!(sizes(&three).0, 2);

    // On the show's stage, beside its other one: a texture more would not fit.
    let mut shared = show(&plains);
    let other = on_stage(3, layer(size, 9, &blending()));
    shared.cues.extend(tried(&blending()).cues);
    let mut painter = Counting::painter(usize::MAX);
    for _ in 0..3 {
        let plan = planned(&mut painter, size, &[other.clone(), shared.clone()], true);
        assert_eq!(blended(&plan), 1, "the show's alone");
        assert!(painter.warp_targets.iter().all(|k| k.size == size));
    }
    let told = painter.effects_events::<()>(None);
    let told: Vec<_> = told.into_iter().map(|(p, _)| p).collect();
    assert_eq!(told, [Some(50)]);
    // One on a stage of its own beside them still is.
    let own = tried(&blending());
    let mut painter = Counting::painter(usize::MAX);
    let three = [other.clone(), shared.clone(), on_stage(4, own)];
    assert_eq!(blended(&planned(&mut painter, size, &three, true)), 2);
    // With room for both they are both blended.
    let small = |mut l: Layer| {
        l.place.screen = None;
        l
    };
    let plan = planned(
        &mut Counting::painter(usize::MAX),
        (1920, 1080),
        &[small(other), small(shared)],
        true,
    );
    assert_eq!(blended(&plan), 2);
}

/// Room that the frames under way give back is waited for: an audition that holds some is not
/// over for it. The show's mask is changed while the frame with the old one is drawn.
#[test]
fn an_audition_is_not_over_for_room_the_frames_under_way_give_back() {
    let size = Room::size(0);
    let plains = [Cue::solid([9; 4], plain())];
    let mut show = masked(on_stage(1, layer(size, 1, &plains)));
    let tried = auditioned(on_stage(2, layer(size, 5, &plains)));
    // Two pictures, the mask and what is drawn through it.
    let mut room = Room::new(4);
    let mut skipped = 0;
    for frame in 0..10 {
        if let (3, Some(mask)) = (frame, &mut show.mask) {
            mask.generation = 2;
        }
        let did = room.frame(frame, 2, &[(0, vec![show.clone(), tried.clone()])]);
        assert_ne!(did, [Did::Failed], "frame {frame}");
        skipped += usize::from(did == [Did::Skipped]);
    }
    assert!((1..=3).contains(&skipped), "{skipped}");
    assert!(room.broken.is_empty());
}

/// Every kind of stage and cue there is a texture of its own for; whether the cue blends.
type Kind = (&'static str, bool, fn(Layer) -> Layer);
const KINDS: [Kind; 6] = [
    ("plain", false, |l| l),
    ("blending", true, |l| l),
    ("masked", false, masked),
    ("warped", false, warped),
    ("edge blended", false, edges),
    ("masked and blending", true, masked),
];

/// Where an audition is as the show's cue starts.
#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    /// On a stage of its own on the show's display.
    Beside,
    /// On the show's stage.
    Mixed,
    /// On another display.
    Apart,
    /// On another display, which is unplugged.
    Unplugged,
    /// On a stage of its own on the show's display, stopped as the show's cue starts or soon
    /// after: what it was drawn with is left.
    Stopped,
}

/// Fourteen frames of `show`'s cue on display 0, from the fourth on if an audition is first,
/// with `tried` auditioned `at`: what display 0 did last and drew of the show, as text, and
/// whether the show's picture is over, or was told to lose its blend mode.
fn beside_the_show(
    most: usize,
    held: usize,
    show: Kind,
    tried: Option<(Kind, At)>,
    tried_first: bool,
) -> (Did, String, bool, bool) {
    let size = Room::size(0);
    let make = |(_, blends, made): Kind, stage, picture| {
        let look = if blends {
            mode(BlendMode::Add)
        } else {
            plain()
        };
        on_stage(
            stage,
            made(layer(size, picture, &[Cue::solid([9; 4], look)])),
        )
    };
    let show = make(show, 1, 1);
    let tried = tried.map(|(kind, at)| (auditioned(make(kind, 2, 5)), at));
    let mut room = Room::new(most);
    let mut last = (Did::Failed, String::new(), false, false);
    for frame in 0..14 {
        room.flying.retain(|(done, _)| *done > frame);
        let shows = !tried_first || frame >= 3;
        let mut on = [Vec::new(), Vec::new()];
        if shows {
            on[0].push(show.clone());
        }
        let stop = if tried_first { 3 } else { 5 };
        if frame == stop && matches!(tried, Some((_, At::Stopped))) {
            room.gone(5);
        }
        match &tried {
            _ if room.broken.contains(&5) || (!tried_first && frame < 3) => {}
            Some((l, At::Mixed)) if shows => on[0][0].cues.extend(l.cues.clone()),
            Some((l, At::Beside | At::Mixed)) => on[0].push(l.clone()),
            Some((l, At::Apart)) => on[1].push(l.clone()),
            Some((l, At::Unplugged)) if frame < 5 => on[1].push(l.clone()),
            Some((l, At::Stopped)) if frame < stop => on[0].push(l.clone()),
            _ => {}
        }
        for l in on.iter_mut().flatten() {
            l.cues.retain(|c| !room.broken.contains(&c.picture));
        }
        let shown: Vec<_> = (on.into_iter().enumerate().rev())
            .filter(|(_, layers)| !layers.is_empty())
            .collect();
        room.show(&shown);
        for (display, layers) in shown {
            let (did, plan) = room.plan(display, &layers);
            if display == 0 && shows {
                let kept = (room.painter.warp_targets.iter()).filter(|k| !k.guest && !k.extra);
                let mut drawn: Vec<String> = kept.map(|k| format!("{:?}", k.size)).collect();
                drawn.sort();
                if let Some(plan) = &plan {
                    let looks =
                        |i: &Item<_>| matches!(i, Item::Look { chain, .. } if chain.blends());
                    // The show's stage is drawn first: what goes into its own texture, if any.
                    let own = match &plan.items[0] {
                        Item::Quad(_, t, _) | Item::Mesh { texture: t, .. } => t,
                        _ => panic!("a stage put there otherwise"),
                    };
                    let pass = plan.passes.iter().find(|(t, _)| t == own);
                    let blends = pass.is_some_and(|(_, inside)| inside.iter().any(looks));
                    drawn.push(format!("{} blends {blends}", words(&plan.items[..1])[0]));
                }
                let told = room.painter.effects_events::<()>(None);
                let told = last.3 || told.iter().any(|(p, _)| *p == Some(1));
                let over = room.broken.contains(&1);
                last = (did, drawn.join(", "), over, told && !over);
            }
            if let Some(plan) = plan {
                let flight = sent(&mut room.painter, plan);
                room.flying.push((frame + held, flight));
            }
        }
    }
    last
}

/// Whatever is auditioned, wherever, before the show's cue or after it, and however little
/// graphics memory there is: once the frames under way are done the show draws what it draws
/// alone, at the size it does, and its picture and display are over only where they are alone. A
/// new kind of texture belongs in `KINDS`.
#[test]
fn with_auditions_the_show_draws_what_it_draws_alone() {
    let ats = [At::Beside, At::Mixed, At::Apart, At::Unplugged, At::Stopped];
    for show in KINDS {
        for most in 1..=5 {
            for held in [0, 2] {
                for tried_first in [true, false] {
                    let want = beside_the_show(most, held, show, None, tried_first);
                    for tried in KINDS {
                        for at in ats {
                            let mut got =
                                beside_the_show(most, held, show, Some((tried, at)), tried_first);
                            if at == At::Mixed && got.0 == want.0 {
                                // What the stage is drawn with is the audition's look too.
                                got.1.clone_from(&want.1);
                            }
                            assert_eq!(
                                got, want,
                                "{} with {} {at:?}, first {tried_first}, held {held}, room {most}",
                                show.0, tried.0
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Blending past its own bound is not for want of memory: no audition is over for it.
#[test]
fn an_audition_is_not_over_for_blending_past_its_bound() {
    let blends = [Cue::solid([9; 4], mode(BlendMode::Add))];
    let plains = [Cue::solid([9; 4], plain())];
    let mut r = Room::new(usize::MAX);
    r.wide = true;
    let tried = auditioned(on_stage(2, layer((64, 36), 5, &plains)));
    // A display's blend takes 2^25 pixels: a third is past the bound.
    let shown = [0, 1, 2].map(|d| {
        let show = on_stage(1, layer(r.size_of(d), d as u64 + 10, &blends));
        (d, vec![show, tried.clone()])
    });
    let did = r.frame_blended(0, 0, &shown);
    assert_eq!(did.iter().map(|(_, n)| *n).collect::<Vec<_>>(), [1, 1, 0]);
    assert!(r.broken.is_empty());
}

/// However many regions blend on one display, their textures and the copies of what is below
/// hold no more together than warped ones may.
#[test]
fn the_textures_of_many_blending_regions_are_bounded() {
    let blended = layer((16, 9), 0, &[Cue::solid([255; 4], mode(BlendMode::Add))]);
    let mut painter = Counting::painter(usize::MAX);
    let size = (7680, 4320);
    let plan = planned(&mut painter, size, &vec![blended; 6], true);
    let total: u64 = (painter.warp_targets.iter())
        .map(|k| u64::from(k.size.0) * u64::from(k.size.1))
        .sum();
    assert_eq!((plan.passes.len(), painter.warp_targets.len()), (6, 12));
    assert!(total <= 1 << 25, "{total} pixels");
    // Drawn smaller, still put where the region lands.
    for item in &plan.items {
        assert!(
            matches!(item, Item::Quad(_, _, clip) if (clip.width, clip.height) == (7680, 4320))
        );
    }
}

/// Whatever numbers a picture comes with, only finite ones go to the graphics card, and a copy
/// never reaches past the texture.
#[test]
fn only_finite_numbers_reach_the_graphics_card() {
    let looks = [
        mode(BlendMode::Difference),
        Chain::new(
            &[
                Effect::Exposure { stops: f64::NAN },
                Effect::Gamma {
                    power: f64::INFINITY,
                },
                Effect::Shutter {
                    shape: Shape::Ellipse,
                    left: -1e300,
                    right: f64::NAN,
                    top: 1e300,
                    bottom: f64::NEG_INFINITY,
                    softness: f64::NAN,
                },
            ],
            BlendMode::Add,
        ),
    ];
    for v in [f64::NAN, f64::INFINITY, -1e300, 1e300, 1e30, -4e4, 0.0] {
        for look in looks {
            for geometry in [
                VideoGeometry {
                    opacity: v,
                    ..stretched()
                },
                VideoGeometry {
                    fill_stage: false,
                    scale: Pair { x: v, y: 1.0 },
                    translation: Pair { x: 1.0, y: v },
                    ..stretched()
                },
                VideoGeometry {
                    fill_stage: false,
                    anchor: Pair { x: v, y: v },
                    orientation: Orientation::about_axis(openlab_core::Axis::Y, 89.0),
                    ..stretched()
                },
            ] {
                let cue = Cue::solid([255; 4], look).at(geometry).faded(v as f32);
                let whole = Cue::solid([255; 4], look).at(geometry);
                let mut painter = Counting::painter(usize::MAX);
                let layers = [layer((64, 36), 0, &[cue, whole])];
                let plan = planned(&mut painter, (64, 36), &layers, true);
                for item in plan.passes.iter().flat_map(|p| &p.1) {
                    match item {
                        Item::Look { quad, chain, .. } => {
                            assert!(quad.is_finite(), "{v}: {quad:?}");
                            assert!(chain.is_finite(), "{v}: {chain:?}");
                        }
                        Item::Copy { from, .. } => {
                            assert!(from.x + from.width <= 64 && from.y + from.height <= 36);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// The GPU with what draws effects built.
fn gpu() -> Gpu {
    let mut gpu = Gpu::new().unwrap();
    gpu.build_effects();
    gpu.wait_for_effects().unwrap();
    gpu
}

fn textures(gpu: &Gpu, cues: &[Cue]) -> Vec<Texture> {
    (cues.iter())
        .map(|c| {
            let mut px: Vec<u8> = (c.px.iter())
                .flat_map(|[r, g, b, a]| [*b, *g, *r, *a])
                .collect();
            let (w, h) = (c.size.0 as usize, c.size.1 as usize);
            gpu.device().texture(w, h, &mut px).unwrap()
        })
        .collect()
}

/// The colours at `points` of `layers` on a target of `size`; the layers' cues are `cues`.
fn draw(
    gpu: &mut Gpu,
    size: (u32, u32),
    layers: &[Layer],
    cues: &[Cue],
    points: &[[f32; 2]],
) -> Vec<Px> {
    let made = textures(gpu, cues);
    gpu.probe(
        size,
        layers,
        &[],
        points,
        &mut given(|c, _| {
            let i = c.picture as usize;
            Ok(Some((made[i].clone(), cues[i].size, cues[i].colour)))
        }),
    )
    .unwrap()
}

/// Every pixel of `cues` on one stage of `size` filling a target of that size.
fn drawn(gpu: &mut Gpu, size: (u32, u32), cues: &[Cue]) -> Vec<Px> {
    draw(gpu, size, &[layer(size, 0, cues)], cues, &centres(size))
}

/// The two pictures differ by at most `by` in any channel.
fn assert_near(got: &[Px], want: &[Px], by: u8, what: &str) {
    assert_within(got, want, |_| by, what);
}

/// The two pictures differ by at most what `by` allows each point, in any channel.
fn assert_within(got: &[Px], want: &[Px], by: impl Fn(usize) -> u8, what: &str) {
    assert_eq!(got.len(), want.len());
    let far: Vec<(u8, usize)> = (got.iter().zip(want).enumerate())
        .filter_map(|(i, (g, w))| {
            let off = g.iter().zip(w).map(|(g, w)| g.abs_diff(*w)).max()?;
            (off > by(i)).then_some((off, i))
        })
        .collect();
    if let Some((_, i)) = far.iter().max() {
        panic!(
            "{what}: {} points too far off, most of all point {i}: {:?}, not {:?} within {}",
            far.len(),
            got[*i],
            want[*i],
            by(*i)
        );
    }
}

/// Colours with their ends, greys and mixes; no two channels add up near white, where Hard Mix
/// jumps.
const COLOURS: [[u8; 3]; 12] = [
    [0, 0, 0],
    [255, 255, 255],
    [255, 0, 0],
    [0, 255, 0],
    [0, 0, 255],
    [255, 255, 0],
    [40, 40, 40],
    [110, 110, 110],
    [190, 190, 190],
    [40, 110, 190],
    [230, 110, 40],
    [110, 190, 0],
];

/// Every mode, each colour over each colour, opaque, half see-through and clear, at full and
/// part opacity, is the maths' colour.
#[test]
fn every_blend_mode_is_drawn_as_the_maths_has_it() {
    let mut gpu = gpu();
    let n = COLOURS.len() as u32;
    let alphas = [255u8, 128, 0];
    let size = (n, n * alphas.len() as u32);
    let below: Vec<Px> = COLOURS.map(|[r, g, b]| [r, g, b, 255]).to_vec();
    // Each source colour a row, once for each alpha.
    let over: Vec<Px> = (alphas.iter())
        .flat_map(|a| COLOURS.map(|c| (c, *a)))
        .map(|(c, a)| {
            let [r, g, b] = c.map(|v| byte(f32::from(v) * f32::from(a) / 255.0 / 255.0));
            [r, g, b, a]
        })
        .collect();
    for m in BlendMode::ALL {
        for opacity in [1.0f32, 0.4] {
            let cues = [
                Cue::new((n, 1), below.clone(), plain()),
                Cue::new((1, size.1), over.clone(), mode(m)).faded(opacity),
            ];
            let want: Vec<Px> = (over.iter())
                .flat_map(|o| below.iter().map(move |b| (*b, *o)))
                .map(|(b, o)| {
                    let [r, g, b, _] = unit(b);
                    let [r, g, b] = m.composite([r, g, b], unit(o), opacity).map(byte);
                    [r, g, b, 255]
                })
                .collect();
            let got = drawn(&mut gpu, size, &cues);
            assert_near(&got, &want, 2, &format!("{m:?} at {opacity}"));
        }
    }
}

/// Every effect with each of its numbers at `value(its range)`, and every choice of it.
fn every(value: impl Fn(Range) -> f64) -> Vec<Effect> {
    let mut out = vec![
        Effect::Colour {
            brightness: value(r::BRIGHTNESS),
            contrast: value(r::CONTRAST),
            hue: value(r::HUE),
            saturation: value(r::SATURATION),
        },
        Effect::Colour {
            brightness: 0.0,
            contrast: 1.0,
            hue: value(r::HUE),
            saturation: 1.0,
        },
        Effect::Colour {
            brightness: 0.0,
            contrast: 1.0,
            hue: 0.0,
            saturation: value(r::SATURATION),
        },
        Effect::Exposure {
            stops: value(r::EXPOSURE),
        },
        Effect::Gamma {
            power: value(r::GAMMA),
        },
        Effect::Invert {
            min: value(r::INVERT_MIN),
            max: value(r::INVERT_MAX),
        },
        invert(),
        Effect::Temperature {
            kelvin: value(r::TEMPERATURE),
        },
    ];
    for mode in [TintMode::Sepia, TintMode::Colour] {
        out.push(Effect::Tint {
            mode,
            rgb: [value(r::TINT_CHANNEL), 0.3, 0.8],
            amount: value(r::TINT_AMOUNT),
        });
    }
    for screen in [Screen::Green, Screen::Blue] {
        for threshold in [0.1, value(r::KEY_THRESHOLD)] {
            out.push(Effect::Key {
                screen,
                threshold,
                softness: value(r::KEY_SOFTNESS),
                spill: value(r::KEY_SPILL),
            });
        }
    }
    for shape in [Shape::Rectangle, Shape::Ellipse] {
        for side in [0.0, 0.2, value(r::SHUTTER_SIDE)] {
            out.push(Effect::Shutter {
                shape,
                left: side,
                right: 0.1,
                top: 0.0,
                bottom: side / 2.0,
                softness: value(r::SHUTTER_SOFTNESS),
            });
        }
    }
    out
}

/// A picture with every pixel another colour, and see-through in its right part.
fn varied() -> ((u32, u32), Vec<Px>) {
    let size = (12, 12);
    let px = (0..size.1 as usize)
        .flat_map(|y| (0..size.0 as usize).map(move |x| (x, y)))
        .map(|(x, y)| {
            let [r, g, b] = COLOURS[(x * 5 + y * 7) % COLOURS.len()];
            let a = [255u8, 255, 200, 90][x / 3];
            let [r, g, b] = [r, g, b].map(|v| byte(f32::from(v) * f32::from(a) / 65025.0));
            [r, g, b, a]
        })
        .collect();
    (size, px)
}

/// What the maths makes of `cue` (a picture as large as its stage) over `below`, all of it.
fn worked(size: (u32, u32), below: &[Px], cue: &Cue, m: BlendMode) -> Vec<Px> {
    (cue.px.iter().zip(below).zip(centres(size)))
        .map(|((px, below), uv)| {
            let [r, g, b, _] = unit(*below);
            let c = cue.look.apply(unit(*px), uv);
            let [r, g, b] = m.composite([r, g, b], c, cue.opacity).map(byte);
            [r, g, b, 255]
        })
        .collect()
}

/// Every effect at both ends and inside of its numbers' ranges, on a picture partly see-through,
/// is the maths' colour, over what is below.
#[test]
fn every_effect_is_drawn_as_the_maths_has_it() {
    let mut gpu = gpu();
    let (size, px) = varied();
    let below = [20, 120, 220, 255];
    type Pick = fn(Range) -> f64;
    let picks: [(&str, Pick); 4] = [
        ("least", |r| r.min),
        ("most", |r| r.max),
        ("a third", |r| r.min + (r.max - r.min) * 0.33),
        ("past the end", |r| r.max * 10.0 + 1.0),
    ];
    for (name, pick) in picks {
        for effect in every(pick) {
            let look = Chain::new(&[effect], BlendMode::Normal);
            let cue = Cue::new(size, px.clone(), look);
            let want = worked(size, &vec![below; px.len()], &cue, BlendMode::Normal);
            let got = drawn(&mut gpu, size, &[Cue::solid(below, plain()), cue]);
            assert_near(&got, &want, 2, &format!("{effect:?} ({name})"));
        }
    }
}

/// Eight effects run in list order, then the blend mode; a second blended cue combines with what
/// the first made, and a cue of effects alone between them is under it.
#[test]
fn a_full_chain_and_several_blended_cues_in_one_frame_are_drawn_in_order() {
    let mut gpu = gpu();
    let (size, px) = varied();
    let eight = [
        Effect::Exposure { stops: 0.5 },
        invert(),
        Effect::Gamma { power: 1.7 },
        Effect::Colour {
            brightness: 0.1,
            contrast: 1.2,
            hue: 40.0,
            saturation: 1.5,
        },
        Effect::Tint {
            mode: TintMode::Sepia,
            rgb: [1.0; 3],
            amount: 0.3,
        },
        Effect::Temperature { kelvin: 5000.0 },
        Effect::Key {
            screen: Screen::Blue,
            threshold: 0.2,
            softness: 0.3,
            spill: 0.5,
        },
        Effect::Shutter {
            shape: Shape::Ellipse,
            left: 0.05,
            right: 0.1,
            top: 0.0,
            bottom: 0.0,
            softness: 0.2,
        },
    ];
    let turned: Vec<Px> = px.iter().rev().copied().collect();
    let modes = [
        BlendMode::Difference,
        BlendMode::Normal,
        BlendMode::Screen,
        BlendMode::Luminosity,
    ];
    let cues = [
        Cue::solid([200, 120, 60, 255], plain()),
        Cue::new(size, px.clone(), Chain::new(&eight, modes[0])),
        Cue::new(size, turned.clone(), Chain::new(&eight[..3], modes[1])).faded(0.5),
        Cue::new(size, turned, Chain::new(&[], modes[2])).faded(0.7),
        Cue::new(size, px, Chain::new(&eight[3..], modes[3])).faded(0.9),
    ];
    let mut want = vec![[200, 120, 60, 255]; 144];
    for (cue, m) in cues[1..].iter().zip(modes) {
        want = worked(size, &want, cue, m);
    }
    // Each cue's own rounding adds to the last's.
    assert_near(&drawn(&mut gpu, size, &cues), &want, 4, "the pile");
}

/// A blended cue's fade ends at what is below: no jump at the end, and nothing at 0. Over
/// nothing at all it combines with the stage's black.
#[test]
fn a_blended_cue_fades_to_what_is_below_and_combines_with_black_over_nothing() {
    let mut gpu = gpu();
    let below = [200, 120, 60, 255];
    let mut at = |opacity: f32, m: BlendMode| {
        let cues = [
            Cue::solid(below, plain()),
            Cue::solid([255, 255, 255, 255], mode(m)).faded(opacity),
        ];
        drawn(&mut gpu, (2, 2), &cues)[0]
    };
    for m in [BlendMode::Difference, BlendMode::HardMix, BlendMode::Color] {
        assert_eq!(at(0.0, m), below, "{m:?}");
        assert_near(&[at(0.004, m)], &[below], 1, "nearly out");
    }
    let alone =
        |gpu: &mut Gpu, m| drawn(gpu, (2, 2), &[Cue::solid([90, 120, 60, 255], mode(m))])[0];
    assert_eq!(alone(&mut gpu, BlendMode::Multiply), [0, 0, 0, 255]);
    assert_eq!(alone(&mut gpu, BlendMode::Difference), [90, 120, 60, 255]);
}

/// How far, in pixels of a stage of 160 x 90, one graphics card may draw a hard edge of a picture
/// from where another does. A sampler that takes the nearest texel may round the place it is given to
/// a 256th of a texel first (Intel's does), so it changes texels up to a 512th of one early: 0.088
/// pixels where one of the picture's 2 rows is 45 high. A corner is put on a 256th of a
/// pixel of the target: 0.007 more on the smallest target here. The effects' shader picks its texel
/// itself and rounds nothing.
const EDGE: f64 = 0.1;

/// `geometry` of a picture of `size` on a stage of 160 x 90, `by` stage pixels to the right and up.
fn moved(geometry: VideoGeometry, size: (u32, u32), by: [f64; 2]) -> VideoGeometry {
    let mut moved = geometry;
    if geometry.fill_stage {
        moved.fill_stage = false;
        moved.scale = Pair {
            x: 160.0 / f64::from(size.0),
            y: 90.0 / f64::from(size.1),
        };
    }
    moved.translation.x += by[0];
    moved.translation.y += by[1];
    moved
}

fn is_near(a: &Px, b: &Px, by: u8) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= by)
}

/// The stage as it is with `cue` blended by `m` over the opaque colour `below`, and as it is
/// with the colours that makes drawn as an opaque picture: the two look the same wherever and
/// however the stage and the picture land. Every pixel of the target is held against it but those
/// where an edge moved by [`EDGE`] would show another colour: those are the graphics card's to say.
/// What is left tells a cue that is a little over half a pixel off.
fn assert_same_as_worked(
    gpu: &mut Gpu,
    target: (u32, u32),
    geometry: VideoGeometry,
    shape: impl Fn(&mut Layer),
    what: &str,
) {
    let (below, m) = ([200, 120, 60, 255], BlendMode::Difference);
    let px: Vec<Px> = vec![
        [255, 255, 255, 255],
        [40, 110, 190, 255],
        [60, 0, 30, 128],
        [0, 0, 0, 0],
        [230, 110, 40, 255],
        [110, 190, 0, 255],
        [90, 90, 90, 90],
        [255, 0, 0, 255],
    ];
    let size = (4, 2);
    let cue = Cue::new(size, px, mode(m)).at(geometry);
    let opaque = Cue::new(size, worked(size, &[below; 8], &cue, m), plain()).at(geometry);
    let points = centres(target);
    let mut read = |cue: Cue| {
        let cues = [Cue::solid(below, plain()), cue];
        let mut layer = layer((160, 90), 0, &cues);
        shape(&mut layer);
        draw(gpu, target, &[layer], &cues, &points)
    };
    let (got, want) = (read(cue.clone()), read(opaque.clone()));
    assert!(
        want.iter().any(|c| *c != want[0]),
        "{what}: something shows"
    );
    let mut sure = vec![true; points.len()];
    for by in [[EDGE, 0.0], [-EDGE, 0.0], [0.0, EDGE], [0.0, -EDGE]] {
        let there = read(opaque.clone().at(moved(geometry, size, by)));
        for ((sure, there), want) in sure.iter_mut().zip(&there).zip(&want) {
            *sure &= is_near(there, want, 3);
        }
    }
    let left_out = sure.iter().filter(|s| !**s).count();
    assert!(left_out * 20 < sure.len(), "{what}: {left_out} left out");
    let off = |got: &[Px]| {
        let seen = sure.iter().zip(got.iter().zip(&want));
        (seen.enumerate())
            .find(|(_, (sure, (got, want)))| **sure && !is_near(got, want, 3))
            .map(|(i, (_, (got, want)))| {
                let at = (i % target.0 as usize, i / target.0 as usize);
                format!("pixel {at:?} is {got:?}, not {want:?}")
            })
    };
    assert_eq!(off(&got), None, "{what}");
    // 0.26 pixels of the stage are 0.52 of this target.
    if target == (320, 180) && what.ends_with("the whole stage") {
        for by in [[-0.26, 0.0], [0.0, 0.26]] {
            let there = read(cue.clone().at(moved(geometry, size, by)));
            assert!(off(&there).is_some(), "{what}: {by:?} off is not seen");
        }
    }
}

#[test]
fn a_blended_cue_lands_as_a_plain_one_whatever_the_region_route_and_geometry() {
    let mut gpu = gpu();
    let hd = (320, 180);
    let whole = |_: &mut Layer| {};
    let region = |region, rotation, mirror, part| {
        move |l: &mut Layer| {
            l.place = Placement {
                region,
                route: (region[2], region[3]),
                rotation,
                scaling: RouteScaling::Fit,
                mirror,
                screen: None,
                part,
            };
        }
    };
    let warp: std::sync::Arc<[openlab_core::WarpVertex]> = openlab_core::Warp::identity(2, 2)
        .triangles(openlab_core::WarpKind::Linear)
        .into();
    let warped = |l: &mut Layer| {
        l.warp = Some(
            (warp.iter())
                .map(|v| openlab_core::WarpVertex {
                    // Leaning over, and smaller than its route.
                    at: [v.at[0] * 0.8 + v.at[1] * 0.1, v.at[1] * 0.9],
                    ..*v
                })
                .collect(),
        );
    };
    let masked = |l: &mut Layer| {
        l.mask = Some(crate::mask::Mask {
            width: 2,
            height: 1,
            pixels: vec![255, 60].into(),
            generation: 1,
        });
    };
    let edged = |l: &mut Layer| {
        l.blend = Some(LayerBlend {
            rects: vec![openlab_core::BlendRect {
                edges: [0.0, 0.0, 160.0, 90.0],
                widths: [0.0, 40.0, 0.0, 0.0],
                auto: false,
            }],
            own: 0,
            gamma: 1.8,
        });
    };
    let full = stretched();
    let turned = VideoGeometry {
        fill_stage: false,
        scale: Pair { x: 20.0, y: 25.0 },
        translation: Pair { x: -30.0, y: 10.0 },
        orientation: Orientation::about_axis(openlab_core::Axis::Y, 50.0),
        ..full
    };
    let cropped = VideoGeometry {
        fill_stage: false,
        scale: Pair { x: 30.0, y: 30.0 },
        crop: Crop {
            left: 1.0,
            ..Crop::default()
        },
        opacity: 1.0,
        ..full
    };
    for (what, geometry) in [("full", full), ("turned", turned), ("cropped", cropped)] {
        let mut check = |shape: &dyn Fn(&mut Layer), target, how: &str| {
            assert_same_as_worked(&mut gpu, target, geometry, shape, &format!("{what}, {how}"));
        };
        check(&whole, hd, "the whole stage");
        check(&whole, (90, 200), "with bars");
        check(
            &region([40, 0, 120, 90], 90, true, [0.5, 0.0, 1.0, 1.0]),
            hd,
            "a region turned and mirrored on half a display",
        );
        check(&warped, hd, "warped");
        check(&masked, hd, "masked");
        check(&edged, hd, "with an edge blend");
    }
}

/// A cue that blends leaves the others on its stage as they are without it, though the stage is
/// then drawn in a texture first.
#[test]
fn a_blended_cue_changes_no_other_cues_pixels() {
    let mut gpu = gpu();
    let (size, px) = varied();
    let turned = VideoGeometry {
        fill_stage: false,
        scale: Pair { x: 6.3, y: 5.7 },
        translation: Pair { x: 7.4, y: -3.3 },
        // No pixel's centre is within a 128th of a pixel of its edges, so rounding the corners to a
        // 256th says of none whether it is in it.
        orientation: Orientation::about_axis(openlab_core::Axis::Z, 25.0),
        smooth: true,
        ..stretched()
    };
    let cues = [
        Cue::solid([200, 120, 60, 255], plain()),
        Cue::new(size, px, plain()).at(turned).faded(0.8),
        // Adds nothing.
        Cue::solid([0, 0, 0, 255], mode(BlendMode::Add)),
    ];
    let target = (131, 77);
    let points = centres(target);
    let mut read = |n: usize| {
        let layers = [layer((160, 90), 0, &cues[..n])];
        draw(&mut gpu, target, &layers, &cues, &points)
    };
    assert_near(&read(3), &read(2), 1, "with it");
}

/// A stage above another on one display blends with its own black, not with that other stage.
#[test]
fn a_blend_never_reaches_a_stage_below() {
    let mut gpu = gpu();
    let cues = [
        Cue::solid([200, 120, 60, 255], plain()),
        Cue::solid([90, 90, 90, 255], mode(BlendMode::Add)),
    ];
    let mut upper = layer((8, 8), 1, &cues[1..]);
    upper.place.part = [0.0, 0.0, 0.5, 1.0];
    let layers = [layer((8, 8), 0, &cues[..1]), upper];
    let got = draw(
        &mut gpu,
        (8, 8),
        &layers,
        &cues,
        &[[0.25, 0.5], [0.75, 0.5]],
    );
    assert_eq!(got, [[90, 90, 90, 255], [200, 120, 60, 255]]);
}

/// Effects see the whole picture: a side brought in is a side of the picture, wherever crop,
/// place and turn put it.
#[test]
fn a_shutters_edge_moves_with_the_picture() {
    let mut gpu = gpu();
    let shutter = Effect::Shutter {
        shape: Shape::Rectangle,
        left: 0.75,
        right: 0.0,
        top: 0.0,
        bottom: 0.0,
        softness: 0.0,
    };
    let white = Cue::new(
        (8, 8),
        vec![[255; 4]; 64],
        Chain::new(&[shutter], BlendMode::Normal),
    );
    let half_cropped = VideoGeometry {
        fill_stage: false,
        scale: Pair { x: 4.0, y: 4.0 },
        crop: Crop {
            left: 4.0,
            ..Crop::default()
        },
        ..stretched()
    };
    let upside_down = VideoGeometry {
        fill_stage: false,
        scale: Pair { x: 8.0, y: 8.0 },
        orientation: Orientation::about_axis(openlab_core::Axis::Z, 180.0),
        ..stretched()
    };
    let mut row = |geometry| {
        let cues = [white.clone().at(geometry)];
        let points: Vec<[f32; 2]> = (0..8).map(|i| [(i as f32 + 0.5) / 8.0, 0.5]).collect();
        draw(
            &mut gpu,
            (64, 64),
            &[layer((64, 64), 0, &cues)],
            &cues,
            &points,
        )
        .iter()
        .map(|c| c[0] == 255)
        .collect::<Vec<_>>()
    };
    let lit = |at: std::ops::Range<usize>| (0..8).map(|i| at.contains(&i)).collect::<Vec<_>>();
    // The picture's right quarter: 8 of its 32 pixels across, at the stage's 40 to 48.
    assert_eq!(row(half_cropped), lit(5..6));
    assert_eq!(row(upside_down), lit(0..2));
}

/// The effects' shader reads a texture as the plain draw does: each way of holding colour, smooth
/// and not, larger and smaller than it is.
#[test]
fn a_picture_with_an_effect_too_small_to_see_is_drawn_as_a_plain_one() {
    let mut gpu = gpu();
    let (size, px) = varied();
    let nothing = Chain::new(
        &[Effect::Invert {
            min: 1e-9,
            max: 1.0,
        }],
        BlendMode::Normal,
    );
    assert!(!nothing.is_plain());
    for colour in [
        Colour::Premultiplied,
        Colour::Opaque,
        Colour::Straight,
        Colour::ScaledYCoCg,
    ] {
        for smooth in [true, false] {
            // Where the nearest texel is taken no pixel's centre is on the edge of one of the 12, where
            // rounding would say which it shows: none is on a side of 12 or of a multiple of 4.
            let targets = if smooth {
                [(50, 34), (12, 12), (7, 5)]
            } else {
                [(52, 36), (12, 12), (8, 4)]
            };
            for target in targets {
                let mut read = |look| {
                    let mut cue = Cue::new(size, px.clone(), look).at(VideoGeometry {
                        smooth,
                        ..stretched()
                    });
                    cue.colour = colour;
                    drawn(
                        &mut gpu,
                        target,
                        &[Cue::solid([20, 120, 220, 255], plain()), cue],
                    )
                };
                let what = format!("{colour:?}, smooth {smooth}, {target:?}");
                // A sampler places its weights to 1/256 of a pixel.
                assert_near(&read(nothing), &read(plain()), 3, &what);
            }
        }
    }
}

/// While what draws effects is not built, and when it cannot be, cues with effects and blend
/// modes are drawn plain, never black, and the building's end is told once.
#[test]
fn without_what_draws_effects_pictures_are_drawn_plain() {
    let cues = [
        Cue::solid([200, 120, 60, 255], plain()),
        Cue::solid(
            [60, 0, 30, 128],
            Chain::new(&[invert()], BlendMode::Multiply),
        ),
    ];
    let mut bare = cues.clone();
    bare[1].look = plain();
    let mut gpu = Gpu::new().unwrap();
    let want = drawn(&mut gpu, (4, 4), &bare);
    assert_eq!(drawn(&mut gpu, (4, 4), &cues), want, "not asked for");
    assert!(gpu.take_effects_events().is_empty());
    gpu.build_effects_from("this is no shader");
    assert!(gpu.wait_for_effects().is_err());
    assert_eq!(drawn(&mut gpu, (4, 4), &cues), want, "it cannot be built");
    let events = gpu.take_effects_events();
    assert!(matches!(&events[..], [(None, Err(_))]), "{events:?}");
    assert!(gpu.take_effects_events().is_empty());
    gpu.build_effects();
    gpu.wait_for_effects().unwrap();
    assert_ne!(drawn(&mut gpu, (4, 4), &cues), want, "built");
    assert_eq!(gpu.take_effects_events(), [(None, Ok(()))]);
}

/// The sizes the two shaders' texts were made for.
#[test]
fn the_bytes_of_a_picture_with_effects_are_the_shaders() {
    assert_eq!(size_of::<super::paint::CoveredQuad>(), 128);
    assert_eq!(size_of::<crate::effects::ChainBytes>(), 544);
    assert_eq!(size_of::<crate::effects::AreaBytes>(), 48);
}
