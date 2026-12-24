// SPDX-License-Identifier: GPL-3.0-or-later

//! Effects and blend modes as they are drawn: what `Painter::plan` makes of them on a graphics
//! device that only counts, and what this machine's GPU draws, read back and held against the
//! maths in Rust (`effects`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use openlab_core::{Crop, FillStyle, Orientation, Pair, RouteScaling, StageId, VideoGeometry};

use super::native::{Gpu, Texture};
use super::paint::{Colour, Graphics, Item, Painter, Plan, TextureFormat};
use super::pictures::{self, Shown, given};
use crate::effects::{BlendMode, Chain, Effect, Range, Screen, Shape, TintMode, ranges as r};
use crate::host::{CuePicture, Layer, LayerBlend, Picture, Placement};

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
    fn target(&self, (w, h): (u32, u32)) -> Result<Rc<u32>, String> {
        let texture = self.counted(w as usize * h as usize)?;
        self.targets.set(self.targets.get() + 1);
        Ok(texture)
    }
    fn label(_: &str, _: u32, _: [u8; 3]) -> Result<((u32, u32), Vec<u8>), String> {
        Err("no text".into())
    }
}

/// The plan of `layers`, each cue's picture one of 4 x 4 pixels.
fn try_planned(
    painter: &mut Painter<Counting>,
    size: (u32, u32),
    layers: &[Layer],
    effects: bool,
) -> Result<Plan<Rc<u32>>, String> {
    painter.plan(
        size,
        layers,
        &[],
        effects,
        &mut given(|c, _| {
            let texture = Rc::new(1000 + c.picture as u32);
            Ok(Some((texture, (4, 4), Colour::Premultiplied)))
        }),
    )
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
    let kinds: [(&str, usize, Make<'_>); 5] = [
        ("masked", 2, &|l| vec![masked(l)]),
        ("whole", 2, &|l| vec![l]),
        ("edge blended", 2, &|l| vec![edges(l)]),
        ("warped", 2, &|l| vec![warped(l)]),
        ("beside a masked one", 3, &|l| {
            let other = layer((l.width, l.height), 50, &[Cue::solid([9; 4], plain())]);
            vec![l, masked(on_stage(1, other))]
        }),
    ];
    for size in [(1920, 1080), (7680, 4320)] {
        for (kind, needs, make) in &kinds {
            let asked = make(layer(size, 5, &cues(true)));
            let as_normal = make(layer(size, 5, &cues(false)));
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
                assert_eq!(told, if most < *needs { both } else { none }, "{what}");

                painter.device().most.set(usize::MAX);
                painter.picture_gone();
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
                        let again = frame > 0 && painter.device().refused.get() > refused;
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

    fn size(display: usize) -> (u32, u32) {
        [(1920, 1080), (1280, 720), (1024, 768)][display]
    }

    fn draw(&mut self, display: usize, layers: &[Layer]) -> (Did, Option<Plan<Rc<u32>>>) {
        self.draw_at(display, Self::size(display), layers)
    }

    fn draw_at(
        &mut self,
        display: usize,
        size: (u32, u32),
        layers: &[Layer],
    ) -> (Did, Option<Plan<Rc<u32>>>) {
        self.painter.draw_on(display);
        let device = self.painter.device().clone();
        for cue in layers.iter().flat_map(|l| &l.cues) {
            if !self.pictures.contains_key(&cue.picture) && !self.broken.contains(&cue.picture) {
                let side = self.sides.get(&cue.picture).copied().unwrap_or(1);
                let pixels = vec![9; (side * side * 4) as usize];
                let up = pictures::Picture::drawn((side, side), pixels).of_guest(cue.guest);
                self.pictures.insert(cue.picture, up);
            }
        }
        let mut failed = Vec::new();
        let mut shown = Shown::new(&device, &mut self.pictures, &mut failed, 0.0, false);
        let got = (self.painter).plan(size, layers, &[], true, &mut shown);
        (self.broken).extend(failed.iter().map(|e| match e {
            crate::host::PictureEvent::Failed(picture, _) => *picture,
            e => panic!("{e:?}"),
        }));
        match got {
            Ok(plan) => (Did::Drew, Some(plan)),
            Err(_) if self.painter.may_fit_next() => (Did::Skipped, None),
            Err(_) => {
                self.painter.target_gone(display);
                (Did::Failed, None)
            }
        }
    }

    /// The picture is over.
    fn gone(&mut self, picture: u64) {
        self.pictures.remove(&picture);
        self.painter.picture_gone();
    }

    /// Draws each display's layers in `frame`, each draw held for `held` frames after its own.
    fn frame(&mut self, frame: usize, held: usize, shown: &[(usize, Vec<Layer>)]) -> Vec<Did> {
        (shown.iter())
            .map(|(display, layers)| {
                self.flying.retain(|(done, _)| *done > frame);
                let (did, plan) = self.draw(*display, layers);
                if let Some(plan) = plan {
                    let flight = sent(&mut self.painter, plan);
                    self.flying.push((frame + held, flight));
                }
                did
            })
            .collect()
    }

    /// `frames` frames of `run`, with its blend modes or without: what each display did in each.
    fn run(&mut self, run: Run<'_>, blend: bool, frames: usize) -> Vec<Vec<Did>> {
        let mut all = Vec::new();
        for frame in 0..frames {
            let mut did = vec![Did::Drew; run.blends.len()];
            for &display in run.order {
                self.flying
                    .retain(|(done, _)| run.held > 0 && *done > frame);
                let layers = self.layers(run, blend, display, frame);
                let (what, plan) = self.draw(display, &layers);
                did[display] = what;
                if what == Did::Skipped && run.held > 1 {
                    // Asked for again at once, nothing done meanwhile.
                    assert_eq!(self.draw(display, &layers).0, Did::Skipped, "{run:?}");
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

/// Two displays of different sizes blend with room for one: the blend that ran goes as the other
/// starts, and neither is back for a frame it cannot stay, also when a picture has gone that
/// leaves too little. Nothing more is asked for meanwhile. Once there is room both are back, for
/// good.
#[test]
fn a_blend_is_never_back_for_less_than_it_can_stay() {
    for order in orders(2) {
        for held in [0, 1, 2] {
            // The pictures, one plain beside them, and what one display blends with.
            let mut room = Room::new(5);
            let look = |on| Cue::solid([9; 4], if on { mode(BlendMode::Add) } else { plain() });
            let mut seen = [String::new(), String::new()];
            let mut asked = 0;
            for frame in 0..40 {
                room.flying.retain(|(done, _)| *done > frame);
                match frame {
                    15 => asked = room.painter.device().refused.get(),
                    20 => {
                        assert_eq!(room.painter.device().refused.get(), asked, "asked on");
                        room.gone(9);
                    }
                    30 => {
                        room.painter.device().most.set(9);
                        room.painter.picture_gone();
                    }
                    _ => {}
                }
                for &display in &order {
                    let size = Room::size(display);
                    let mut cues = vec![look(display == 0 || frame >= 7)];
                    if display == 0 && frame < 20 {
                        cues.push(look(false));
                    }
                    let mut l = layer(size, 8 * display as u64 + 8, &cues);
                    l.stage = StageId(uuid::Uuid::from_u128(display as u128));
                    let (did, plan) = room.draw(display, &[l]);
                    let mark = plan
                        .as_ref()
                        .map_or('s', |p| [".", "B"][blended(p)].chars().next().unwrap());
                    assert_ne!(did, Did::Failed);
                    seen[display].push(mark);
                    if let Some(plan) = plan {
                        let flight = sent(&mut room.painter, plan);
                        room.flying.push((frame + held, flight));
                    }
                }
            }
            for (display, seen) in seen.iter().enumerate() {
                let what = format!("display {display}, order {order:?}, held {held}: {seen}");
                let runs = seen[7..].trim_start_matches('B');
                let off = runs.trim_end_matches('B');
                assert!(!off.contains('B'), "{what}");
                assert!(seen.ends_with("BBBBBB") && off.len() >= 21, "{what}");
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
            missed += did.iter().filter(|d| **d != Did::Drew).count();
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

/// A target that waited for room and is planned no more (a monitor put away) keeps the others
/// from blending for a while only.
#[test]
fn a_target_no_longer_planned_does_not_keep_blending_off() {
    let mut room = Room::new(4);
    let of = |display: usize, n, look| {
        let l = layer(Room::size(display), n, &[Cue::solid([9; 4], look)]);
        vec![on_stage(display as u128, l)]
    };
    let blends = of(0, 0, mode(BlendMode::Add));
    room.frame(0, 1, &[(0, blends.clone())]);
    let mut masks = of(1, 1, plain());
    masks[0] = masked(masks[0].clone());
    assert_eq!(room.draw(1, &masks).0, Did::Skipped);
    room.gone(1);
    let mut blended_at = None;
    for frame in 1..600 {
        room.flying.clear();
        let plan = room.draw(0, &blends).1.unwrap();
        if blended(&plan) == 1 {
            blended_at.get_or_insert(frame);
        }
        room.flying.push((frame, sent(&mut room.painter, plan)));
    }
    let at = blended_at.expect("blends again");
    assert!((100..300).contains(&at), "after {at} frames");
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
/// blended changes; a display that itself fails for want of room, closed and tried again and
/// again, tries none.
#[test]
fn a_blend_with_no_room_is_tried_again_once_when_that_may_have_changed() {
    let size = (1280, 720);
    let cue = Cue::solid([9; 4], mode(BlendMode::Add));
    let one = [layer(size, 0, std::slice::from_ref(&cue))];
    let two = [layer(size, 0, &[cue.clone(), cue])];
    let mut painter = Counting::painter(1);
    let refused = |painter: &mut Painter<Counting>, layers: &[Layer]| {
        let before = painter.device().refused.get();
        for _ in 0..5 {
            painter.draw_on(0);
            assert_eq!(blended(&planned(painter, size, layers, true)), 0);
        }
        painter.device().refused.get() - before
    };
    assert_eq!(refused(&mut painter, &one), 1);
    painter.picture_gone();
    assert_eq!(refused(&mut painter, &one), 1);
    assert_eq!(refused(&mut painter, &two), 1, "another cue blends");
    painter.draw_on(1);
    planned(&mut painter, size, &[layer(size, 9, &[])], true);
    painter.target_gone(1);
    assert_eq!(refused(&mut painter, &two), 1, "a display gone");
    // One that needs two textures whatever the modes.
    for _ in 0..3 {
        painter.draw_on(2);
        let masks = [masked(layer(size, 9, &[])), masked(layer(size, 9, &[]))];
        assert!(try_planned(&mut painter, size, &masks, true).is_err());
        assert!(!painter.may_fit_next());
        painter.target_gone(2);
        assert_eq!(refused(&mut painter, &two), 0, "a display that failed");
    }
    painter.device().most.set(9);
    painter.picture_gone();
    painter.draw_on(0);
    assert_eq!(blended(&planned(&mut painter, size, &two, true)), 2);
    // A display that goes, or blends no more, leaves no texture of its blend behind.
    let kept = |painter: &Painter<Counting>| {
        painter
            .warp_targets
            .iter()
            .map(|k| k.size)
            .collect::<Vec<_>>()
    };
    assert_eq!(kept(&painter), [size; 3], "and the failed display's");
    painter.target_gone(0);
    assert_eq!(kept(&painter).len(), 1);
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
    let size = (64, 36);
    let show = layer(size, 1, &[Cue::solid([9; 4], mode(BlendMode::Add))]);
    let tried = auditioned(on_stage(1, layer(size, 2, &show_cue())));
    for beside in [false, true] {
        for most in [2, 3] {
            for first in ["show", "audition"] {
                let what = format!("beside {beside}, {most} textures, {first} first");
                let mut painter = Counting::painter(most);
                let mut told = Vec::new();
                let mut flights: Vec<Flight> = Vec::new();
                let (mut skipped, mut asked) = (0, 0);
                for frame in 0..40 {
                    let shows = first == "show" || frame >= 3;
                    let tries = first == "audition" || frame >= 3;
                    let show = shows.then(|| show.clone());
                    let tried = tries.then(|| tried.clone());
                    let targets: Vec<Vec<Layer>> = if beside {
                        vec![show.into_iter().chain(tried).collect()]
                    } else {
                        vec![show.into_iter().collect(), tried.into_iter().collect()]
                    };
                    for (target, layers) in targets.iter().enumerate() {
                        painter.draw_on(target);
                        // Displays of one size blend with the same textures in turn.
                        let size = [size, (128, 72)][target];
                        match try_planned(&mut painter, size, layers, true) {
                            Ok(plan) => {
                                let of_show = layers.iter().any(|l| !l.cues[0].guest);
                                if of_show {
                                    assert_eq!(blended(&plan), 1, "{what}, frame {frame}");
                                } else if shows {
                                    assert_eq!(blended(&plan), 0, "{what}, frame {frame}");
                                }
                                flights.push(sent(&mut painter, plan));
                            }
                            Err(_) => {
                                assert!(painter.may_fit_next(), "{what}, frame {frame}");
                                skipped += 1;
                            }
                        }
                    }
                    // The graphics card is two draws behind.
                    let done = flights.len().saturating_sub(2);
                    flights.drain(..done);
                    let events = painter.effects_events::<()>(None);
                    told.extend(events.into_iter().map(|(p, _)| p));
                    if frame == 10 {
                        asked = painter.device().refused.get();
                    }
                }
                assert_eq!(told, [Some(2)], "{what}");
                assert!(skipped <= 6, "{what}: {skipped} skipped");
                assert_eq!(painter.device().refused.get(), asked, "{what}: asked on");

                painter.device().most.set(usize::MAX);
                painter.picture_gone();
                painter.draw_on(0);
                let both = [show.clone(), tried.clone()];
                assert_eq!(
                    blended(&planned(&mut painter, size, &both, true)),
                    2,
                    "{what}"
                );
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
    let sizes = |layers: &[Layer], of: u128| {
        let mut painter = Counting::painter(usize::MAX);
        let plan = planned(&mut painter, size, layers, true);
        let at = (layers.iter()).position(|l| l.stage.0.as_u128() == of);
        let drawn = painter.warp_targets.iter().map(|k| k.size);
        let drawn: Vec<_> = drawn.collect();
        let told = painter.effects_events::<()>(None).len();
        // Each layer here has a pair of textures of its own, or one, in the order of the layers.
        let each = drawn.len() / layers.len();
        (drawn[at.unwrap() * each], blended(&plan), told)
    };
    let alone = sizes(&[show(&blending())], 1);
    assert_eq!(alone, (size, 1, 0));
    for showed_first in [true, false] {
        for made in [|l| l, masked, edges, warped] as [fn(Layer) -> Layer; 4] {
            let mut layers = [show(&blending()), made(tried(&blending()))];
            if !showed_first {
                layers.reverse();
            }
            assert_eq!(sizes(&layers, 1), (size, 2, 0));
            let small = sizes(&layers, 2).0;
            assert!(small.0 < size.0 && small.0 > 1000, "{small:?}");
        }
    }
    // Two stages of the show's, masked, take nearly all there is.
    let both = [masked(show(&plains)), masked(on_stage(3, show(&plains)))];
    let three = [both[0].clone(), both[1].clone(), masked(tried(&plains))];
    assert_eq!(sizes(&both, 3).0, size);
    assert_eq!(sizes(&three, 3).0, size);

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
        if frame == 5 && matches!(tried, Some((_, At::Unplugged))) {
            room.painter.target_gone(1);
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
        for display in [1, 0] {
            let mut layers = std::mem::take(&mut on[display]);
            for l in &mut layers {
                l.cues.retain(|c| !room.broken.contains(&c.picture));
            }
            if layers.is_empty() {
                continue;
            }
            let (did, plan) = room.draw(display, &layers);
            if display == 0 && shows {
                let kept = room.painter.warp_targets.iter().filter(|k| !k.guest);
                let mut drawn: Vec<String> =
                    kept.map(|k| format!("{:?} {}", k.size, k.extra)).collect();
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
    let tried = auditioned(on_stage(2, layer((64, 36), 5, &plains)));
    r.draw(0, std::slice::from_ref(&tried));
    let mut blended_on = |display: usize| {
        // Of a size of its own: displays of one size blend with the same textures in turn.
        let size = (8192, 4096 - 2 * display as u32);
        let show = on_stage(1, layer(size, display as u64 + 10, &blends));
        let (_, plan) = r.draw_at(display, size, &[show, tried.clone()]);
        plan.map(|p| blended(&p))
    };
    assert_eq!([1, 2, 3].map(&mut blended_on), [Some(1), Some(1), Some(0)]);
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
    assert_eq!(got.len(), want.len());
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert!(
            g.iter().zip(w).all(|(g, w)| g.abs_diff(*w) <= by),
            "{what}: point {i} is {g:?}, not {w:?}"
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

/// The stage as it is with `cue` blended by `m` over the opaque colour `below`, and as it is
/// with the colours that makes drawn as an opaque picture: the two look the same wherever and
/// however the stage and the picture land.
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
    let points = centres((37, 23));
    let mut read = |cue: Cue| {
        let cues = [Cue::solid(below, plain()), cue];
        let mut layer = layer((160, 90), 0, &cues);
        shape(&mut layer);
        draw(gpu, target, &[layer], &cues, &points)
    };
    let (got, want) = (read(cue), read(opaque));
    assert!(
        want.iter().any(|c| *c != want[0]),
        "{what}: something shows"
    );
    assert_near(&got, &want, 3, what);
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
        orientation: Orientation::about_axis(openlab_core::Axis::Z, 21.0),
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
            for target in [(50, 34), (12, 12), (7, 5)] {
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
    assert_eq!(size_of::<crate::effects::ChainBytes>(), 528);
}
