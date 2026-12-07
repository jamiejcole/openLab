// SPDX-License-Identifier: GPL-3.0-or-later

//! Video stages and output routes (VID-01, VID-02, VID-12). QLab 5's chain (manual pp. 207,
//! 225-238): a stage is the named raster Video cues are drawn on; its regions are rectangles of
//! it, each sent to one output route (or none); a route is drawn on one display, turned and
//! scaled to it. Which display a route uses is per machine (`settings.rs`), as audio patch
//! mappings are, so a show file names no display.

use serde::{Deserialize, Serialize};

use crate::cue::MediaRef;
use crate::model::{RegionId, RouteId, StageId};
use crate::video_blend::{BlendGamma, EdgeBlend, mask_problem};
use crate::video_warp::{Warp, WarpKind};

/// Largest stage side in pixels (QLab 5 manual p. 208).
pub const MAX_STAGE_PIXELS: u32 = 16_384;
/// Most stages one workspace holds. A file with more keeps the first ones.
pub const MAX_STAGES: usize = 64;
/// The highest stage layer (QLab's layers run 0 to 1000).
pub const MAX_STAGE_LAYER: u16 = 1000;
/// A new stage's layer.
pub const DEFAULT_STAGE_LAYER: u16 = 1;

/// One stage of a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stage {
    pub id: StageId,
    pub name: String,
    /// Pixel size, 1 to [`MAX_STAGE_PIXELS`] each.
    pub width: u32,
    pub height: u32,
    /// Black stays up on the stage's display while no cue plays on it, once a picture has
    /// played there, until a panic (QLab's "keep rendering between cues", p. 227). On by default
    /// and for a file that does not say: what QLab shows after a cue's media ends. Off: the
    /// stage's window is hidden while nothing plays.
    #[serde(default = "default_keep_black")]
    pub keep_black: bool,
    /// Stacking order among stages on the same display (p. 227): a higher layer is drawn on
    /// top; on the same layer, the stage whose name sorts first is on top. 0 to
    /// [`MAX_STAGE_LAYER`].
    #[serde(default = "default_layer")]
    pub layer: u16,
    /// Its regions (p. 228), at most [`MAX_REGIONS`]: each a rectangle inside the stage sent to
    /// one route. Absent from a file: none (the stage is drawn on no display). Each region's
    /// letter and colour come from its place in this list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<Region>,
    /// The curve of every edge blend of its regions (`video_blend`); absent: the default.
    #[serde(default, skip_serializing_if = "BlendGamma::is_default")]
    pub blend_gamma: BlendGamma,
    /// A still image whose grey level is how much of the stage shows (white all, black none),
    /// stored as a media path is; `None`: no mask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<MediaRef>,
}

/// Largest output route side in pixels (QLab 5 manual p. 233). No buffer of a route's size is
/// ever made: a route only says how its regions are placed on its display.
pub const MAX_ROUTE_PIXELS: u32 = 30_000;
/// Most output routes one workspace holds. A file with more keeps the first ones.
pub const MAX_ROUTES: usize = 64;
/// Most regions one stage holds. A file with more keeps the first ones.
pub const MAX_REGIONS: usize = 16;

/// How a route's picture is put on its display (p. 233).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteScaling {
    /// One route pixel per display pixel, centred; what does not fit is cut off.
    Centre,
    /// As large as fits whole, shape kept, centred; black elsewhere.
    Fit,
    /// Squeezed or stretched to the display's shape.
    Stretch,
    /// Covers the display, shape kept, centred; what overhangs is cut off.
    #[default]
    Fill,
}

/// One output route of a workspace (QLab 5 manual pp. 232-234): a raster of its own size that
/// its regions fill, turned by `rotation` and put on its display by `scaling`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputRoute {
    pub id: RouteId,
    pub name: String,
    /// Pixel size, 1 to [`MAX_ROUTE_PIXELS`] each.
    pub width: u32,
    pub height: u32,
    /// Clockwise quarter turns in degrees: 0, 90, 180 or 270.
    #[serde(default)]
    pub rotation: u16,
    #[serde(default)]
    pub scaling: RouteScaling,
    /// Rear projection: what the route shows is mirrored left to right on its display (the
    /// picture is seen from behind a translucent screen). Not saved when off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rear_projection: bool,
    /// The colour its alignment guides are drawn in (p. 233), as the operator picked it on the
    /// Output Routing page. A route is given one when it is added to a workspace or loaded
    /// without one ([`next_guide_colour`]) and keeps it whatever happens to the other routes;
    /// `None` only before that. Whether the guides show is not saved: the engine keeps it while
    /// the workspace is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide_colour: Option<GuideColour>,
    /// How the regions on it are warped (QLab 5 manual p. 232): one kind for every region on the
    /// route. Not saved when Perspective, the default.
    #[serde(default, skip_serializing_if = "WarpKind::is_default")]
    pub warp: WarpKind,
}

/// An alignment guide's colour (red, green, blue); `"#rrggbb"` in show files and on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GuideColour(pub [u8; 3]);

impl GuideColour {
    /// `"#rrggbb"` (either case) as a colour; `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let part = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
        Some(Self([part(0)?, part(2)?, part(4)?]))
    }
}

impl std::fmt::Display for GuideColour {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

impl Serialize for GuideColour {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for GuideColour {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text)
            .ok_or_else(|| serde::de::Error::custom("a guide colour is written #rrggbb"))
    }
}

/// The guide colours a new route takes by default, in turn, so the guides of routes can be told
/// apart.
pub const GUIDE_COLOURS: [GuideColour; 8] = [
    GuideColour([0x00, 0xc8, 0xff]),
    GuideColour([0xff, 0x3c, 0xc8]),
    GuideColour([0xff, 0xd2, 0x00]),
    GuideColour([0x3c, 0xdc, 0x50]),
    GuideColour([0xff, 0x82, 0x00]),
    GuideColour([0x96, 0x6e, 0xff]),
    GuideColour([0xff, 0x46, 0x46]),
    GuideColour([0xff, 0xff, 0xff]),
];

/// The default colour for a route added to `routes`: the first of [`GUIDE_COLOURS`] no route
/// there has, or, with all in use, the one the fewest have (the earliest on a tie).
pub fn next_guide_colour(routes: &[OutputRoute]) -> GuideColour {
    next_guide_colour_except(routes, usize::MAX)
}

/// [`next_guide_colour`] for the route at `except` (its own colour does not count).
pub fn next_guide_colour_except(routes: &[OutputRoute], except: usize) -> GuideColour {
    let uses = |c: &GuideColour| {
        (routes.iter().enumerate())
            .filter(|(at, r)| *at != except && r.guide_colour == Some(*c))
            .count()
    };
    GUIDE_COLOURS
        .iter()
        .min_by_key(|c| uses(c))
        .copied()
        .unwrap_or(GUIDE_COLOURS[0])
}

/// Gives each route with no colour one, in list order (a stable repair for routes saved
/// without).
pub fn fill_guide_colours(routes: &mut [OutputRoute]) {
    for at in 0..routes.len() {
        if routes.get(at).is_some_and(|r| r.guide_colour.is_none()) {
            let colour = next_guide_colour(routes);
            if let Some(r) = routes.get_mut(at) {
                r.guide_colour = Some(colour);
            }
        }
    }
}

impl OutputRoute {
    /// A route sized as `width` x `height`, not turned, filling its display.
    pub fn new(id: RouteId, name: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            id,
            name: name.into(),
            width: width.clamp(1, MAX_ROUTE_PIXELS),
            height: height.clamp(1, MAX_ROUTE_PIXELS),
            rotation: 0,
            scaling: RouteScaling::Fill,
            rear_projection: false,
            guide_colour: None,
            warp: WarpKind::Perspective,
        }
    }

    /// The colour its guides are drawn in: the one it was given when it was created or loaded
    /// (never changed by its place in the list). A route not yet in a workspace has none.
    pub fn shown_guide_colour(&self) -> GuideColour {
        self.guide_colour.unwrap_or(GUIDE_COLOURS[0])
    }

    /// Puts size and rotation within their limits; `(size, rotation)` say which changed.
    pub fn repair(&mut self) -> (bool, bool) {
        let (w, h) = (
            self.width.clamp(1, MAX_ROUTE_PIXELS),
            self.height.clamp(1, MAX_ROUTE_PIXELS),
        );
        let size = (w, h) != (self.width, self.height);
        self.width = w;
        self.height = h;
        let rotation = !rotation_ok(self.rotation);
        if rotation {
            self.rotation = 0;
        }
        (size, rotation)
    }
}

/// Whether `degrees` is a route rotation: 0, 90, 180 or 270.
pub fn rotation_ok(degrees: u16) -> bool {
    matches!(degrees, 0 | 90 | 180 | 270)
}

/// Whether `side` is a route side length in pixels.
pub fn route_side_ok(side: u32) -> bool {
    (1..=MAX_ROUTE_PIXELS).contains(&side)
}

/// Why a route's size or rotation is refused, if it is: what an edit of its size, rotation or
/// scaling is checked by, so a route loaded with a blank name can still be edited.
pub(crate) fn route_shape_problem(route: &OutputRoute) -> Option<&'static str> {
    if !route_side_ok(route.width) || !route_side_ok(route.height) {
        return Some("an output route is 1 to 30000 pixels a side");
    }
    if !rotation_ok(route.rotation) {
        return Some("an output route turns by 0, 90, 180 or 270 degrees");
    }
    None
}

/// Why `route` cannot be added or become what it is.
pub(crate) fn route_problem(route: &OutputRoute) -> Option<&'static str> {
    if let Some(why) = route_shape_problem(route) {
        return Some(why);
    }
    if route.name.trim().is_empty() {
        return Some("an output route needs a name");
    }
    crate::validate::name_problem(&route.name)
}

/// The name of a new route: "Output N", N one past the highest such number in use.
pub fn next_route_name(routes: &[OutputRoute]) -> String {
    let highest = routes
        .iter()
        .filter_map(|r| r.name.strip_prefix("Output ")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    format!("Output {}", highest.saturating_add(1))
}

/// One region of a stage (p. 229): a rectangle of the stage, in whole stage pixels from its top
/// left, sent to one route (`None`: drawn nowhere). It fills its route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    pub id: RegionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<RouteId>,
    pub x: u32,
    pub y: u32,
    /// At least 1; the region lies wholly inside its stage.
    pub width: u32,
    pub height: u32,
    /// How its edges blend; absent: auto with nothing set.
    #[serde(default, skip_serializing_if = "EdgeBlend::is_default")]
    pub blend: EdgeBlend,
    /// How its picture is warped on its route (VID-08); `None`: unwarped, filling the route. Read
    /// leniently: a warp a file holds in a shape no warp has loads as one load drops with a
    /// warning, so the show still opens.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::video_warp::lenient_warp"
    )]
    pub warp: Option<Warp>,
}

impl Region {
    /// A region covering a stage of `width` x `height`.
    pub fn whole(id: RegionId, route: Option<RouteId>, width: u32, height: u32) -> Self {
        Self {
            id,
            route,
            x: 0,
            y: 0,
            width,
            height,
            blend: EdgeBlend::default(),
            warp: None,
        }
    }

    /// Whether the region lies wholly inside a stage of `width` x `height`.
    pub fn inside(&self, (width, height): (u32, u32)) -> bool {
        self.width >= 1
            && self.height >= 1
            && self.x.checked_add(self.width).is_some_and(|r| r <= width)
            && self.y.checked_add(self.height).is_some_and(|b| b <= height)
    }

    /// Moves the region inside a stage of `width` x `height`, shrinking it first if it is
    /// larger; `true` if it changed.
    pub fn move_inside(&mut self, (width, height): (u32, u32)) -> bool {
        let before = self.clone();
        self.width = self.width.clamp(1, width.max(1));
        self.height = self.height.clamp(1, height.max(1));
        self.x = self.x.min(width.saturating_sub(self.width));
        self.y = self.y.min(height.saturating_sub(self.height));
        *self != before
    }

    /// The region scaled with its stage from `from` to `to` pixels (regions follow a stage's
    /// resize), its edges rounded to whole pixels, at least one pixel, inside the stage.
    pub fn scaled(&self, from: (u32, u32), to: (u32, u32)) -> Self {
        // Nearest whole pixel of v * t / f.
        let edge = |v: u32, f: u32, t: u32| -> u32 {
            let f = u64::from(f.max(1));
            let scaled = (u64::from(v) * u64::from(t) * 2 + f) / (2 * f);
            u32::try_from(scaled).unwrap_or(t)
        };
        let (left, right) = (
            edge(self.x, from.0, to.0),
            edge(self.x.saturating_add(self.width), from.0, to.0),
        );
        let (top, bottom) = (
            edge(self.y, from.1, to.1),
            edge(self.y.saturating_add(self.height), from.1, to.1),
        );
        let mut out = Self {
            id: self.id,
            route: self.route,
            x: left,
            y: top,
            width: right.saturating_sub(left),
            height: bottom.saturating_sub(top),
            blend: self.blend,
            warp: self.warp.clone(),
        };
        out.move_inside(to);
        let (w, h) = (out.width, out.height);
        out.blend.clamp_to(w, h);
        out
    }
}

fn default_keep_black() -> bool {
    true
}

fn default_layer() -> u16 {
    DEFAULT_STAGE_LAYER
}

impl Stage {
    /// A stage sized as `width` x `height`, keeping black between cues.
    pub fn new(id: StageId, name: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            id,
            name: name.into(),
            width: clamp_side(width),
            height: clamp_side(height),
            keep_black: true,
            layer: DEFAULT_STAGE_LAYER,
            regions: Vec::new(),
            blend_gamma: BlendGamma::default(),
            mask: None,
        }
    }

    /// Whether the stage's size is one a stage may have.
    pub fn size_ok(&self) -> bool {
        side_ok(self.width) && side_ok(self.height)
    }

    /// Puts the layer within 0 to [`MAX_STAGE_LAYER`]; `true` if it changed.
    pub fn clamp_layer(&mut self) -> bool {
        let layer = self.layer.min(MAX_STAGE_LAYER);
        std::mem::replace(&mut self.layer, layer) != layer
    }

    /// Puts the size within 1 to [`MAX_STAGE_PIXELS`]; `true` if it changed.
    pub fn clamp_size(&mut self) -> bool {
        let (w, h) = (clamp_side(self.width), clamp_side(self.height));
        let changed = (w, h) != (self.width, self.height);
        self.width = w;
        self.height = h;
        changed
    }
}

/// Most columns or rows a display is split into (QLab 5 manual p. 234: splitters present two,
/// three or four outputs a side).
pub const MAX_PARTIAL_SIDE: u8 = 4;

/// One part of a display that is cut into `columns` x `rows` equal parts, as a display splitter
/// makes one large display of several outputs (QLab 5 manual p. 234): a route shown on it
/// behaves as though that part were a whole display. `index` counts from 0 along the first row,
/// then the next (2 wide: left, right; 2 x 2: top left, top right, bottom left, bottom right).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Partial {
    pub columns: u8,
    pub rows: u8,
    pub index: u8,
}

impl Partial {
    /// Why this is not a part of a display, if it is not: a split into at least two parts, each
    /// side at most [`MAX_PARTIAL_SIDE`], `index` one of them.
    pub fn problem(&self) -> Option<&'static str> {
        let side = |n: u8| (1..=MAX_PARTIAL_SIDE).contains(&n);
        if !side(self.columns) || !side(self.rows) {
            return Some("a display splits into 1 to 4 columns and rows");
        }
        let parts = u16::from(self.columns) * u16::from(self.rows);
        if parts < 2 {
            return Some("a part of a display needs a split into at least two");
        }
        if u16::from(self.index) >= parts {
            return Some("no such part of the display");
        }
        None
    }

    /// The part's left, top, right and bottom edges in pixels of a display of `width` x
    /// `height`, neighbouring parts sharing an edge (each at its share of the side, rounded
    /// down), so the parts tile the display with nothing left over. A `Partial` that is not
    /// valid gives the whole display.
    pub fn rect(&self, width: u32, height: u32) -> [u32; 4] {
        if self.problem().is_some() {
            return [0, 0, width, height];
        }
        let (cols, rows) = (u32::from(self.columns), u32::from(self.rows));
        let (col, row) = (u32::from(self.index) % cols, u32::from(self.index) / cols);
        let edge = |n: u32, of: u32, side: u32| {
            u32::try_from(u64::from(n) * u64::from(side) / u64::from(of)).unwrap_or(side)
        };
        [
            edge(col, cols, width),
            edge(row, rows, height),
            edge(col + 1, cols, width),
            edge(row + 1, rows, height),
        ]
    }
}

/// Whether `side` is a stage side length in pixels.
pub fn side_ok(side: u32) -> bool {
    (1..=MAX_STAGE_PIXELS).contains(&side)
}

fn clamp_side(side: u32) -> u32 {
    side.clamp(1, MAX_STAGE_PIXELS)
}

/// One editable property of a stage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StageProperty {
    Name {
        value: String,
    },
    /// Pixel size, 1 to [`MAX_STAGE_PIXELS`] each. Its regions scale with it, unless `regions`
    /// is given: then they become exactly those (an undo putting back regions a resize rounded).
    Size {
        width: u32,
        height: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        regions: Option<Vec<Region>>,
    },
    KeepBlack {
        value: bool,
    },
    /// 0 to [`MAX_STAGE_LAYER`].
    Layer {
        value: u16,
    },
    /// [`crate::MIN_BLEND_GAMMA`] to [`crate::MAX_BLEND_GAMMA`].
    BlendGamma {
        value: BlendGamma,
    },
    /// The mask image; `None`: none.
    Mask {
        #[serde(default)]
        value: Option<MediaRef>,
    },
}

impl StageProperty {
    pub(crate) fn current(&self, stage: &Stage) -> Self {
        match self {
            Self::Name { .. } => Self::Name {
                value: stage.name.clone(),
            },
            Self::Size { .. } => Self::Size {
                width: stage.width,
                height: stage.height,
                regions: Some(stage.regions.clone()),
            },
            Self::KeepBlack { .. } => Self::KeepBlack {
                value: stage.keep_black,
            },
            Self::Layer { .. } => Self::Layer { value: stage.layer },
            Self::BlendGamma { .. } => Self::BlendGamma {
                value: stage.blend_gamma,
            },
            Self::Mask { .. } => Self::Mask {
                value: stage.mask.clone(),
            },
        }
    }

    pub(crate) fn write(&self, stage: &mut Stage) {
        match self {
            Self::Name { value } => stage.name.clone_from(value),
            Self::Size {
                width,
                height,
                regions,
            } => {
                let from = (stage.width, stage.height);
                stage.width = *width;
                stage.height = *height;
                match regions {
                    Some(regions) => stage.regions.clone_from(regions),
                    None => {
                        for region in &mut stage.regions {
                            *region = region.scaled(from, (*width, *height));
                        }
                    }
                }
            }
            Self::KeepBlack { value } => stage.keep_black = *value,
            Self::Layer { value } => stage.layer = *value,
            Self::BlendGamma { value } => stage.blend_gamma = *value,
            Self::Mask { value } => stage.mask.clone_from(value),
        }
    }
}

/// Why `stage` cannot be added or become what it is (size, layer or name out of their limits).
pub(crate) fn stage_problem(stage: &Stage) -> Option<&'static str> {
    if !stage.size_ok() {
        return Some("a stage is 1 to 16384 pixels a side");
    }
    if stage.layer > MAX_STAGE_LAYER {
        return Some("a stage layer is 0 to 1000");
    }
    if let Some(why) = regions_problem(stage) {
        return Some(why);
    }
    if !stage.blend_gamma.ok() {
        return Some("a blend gamma is 0.1 to 5");
    }
    if let Some(why) = stage.mask.as_ref().and_then(mask_problem) {
        return Some(why);
    }
    crate::validate::name_problem(&stage.name)
}

/// Why `stage`'s regions cannot be what they are: too many, one outside the stage, one id
/// twice, or a warp no region may have. Which routes they name is the workspace's question ([`region_routes_problem`]).
pub(crate) fn regions_problem(stage: &Stage) -> Option<&'static str> {
    if stage.regions.len() > MAX_REGIONS {
        return Some("a stage has at most 16 regions");
    }
    if stage
        .regions
        .iter()
        .any(|r| !r.inside((stage.width, stage.height)))
    {
        return Some("a region lies wholly inside its stage");
    }
    if let Some(why) = (stage.regions.iter()).find_map(|r| r.blend.problem(r.width, r.height)) {
        return Some(why);
    }
    let mut ids: Vec<RegionId> = stage.regions.iter().map(|r| r.id).collect();
    ids.sort();
    if ids.windows(2).any(|w| w.first() == w.get(1)) {
        return Some("a region id is used twice");
    }
    stage
        .regions
        .iter()
        .find_map(|r| r.warp.as_ref().and_then(Warp::problem))
}

/// Why `regions` cannot be in a workspace whose routes are `routes`: one names a route it lacks.
pub(crate) fn region_routes_problem<'a>(
    regions: impl IntoIterator<Item = &'a Region>,
    routes: &[OutputRoute],
) -> Option<&'static str> {
    regions
        .into_iter()
        .filter_map(|r| r.route)
        .any(|id| !routes.iter().any(|r| r.id == id))
        .then_some("a region names an output route the workspace does not have")
}

/// One editable property of an output route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RouteProperty {
    Name {
        value: String,
    },
    /// Pixel size, 1 to [`MAX_ROUTE_PIXELS`] each.
    Size {
        width: u32,
        height: u32,
    },
    /// 0, 90, 180 or 270 (clockwise).
    Rotation {
        value: u16,
    },
    Scaling {
        value: RouteScaling,
    },
    /// Mirrored left to right on its display (rear projection).
    RearProjection {
        value: bool,
    },
    /// The colour its guides are drawn in; `None`: a default no other route has
    /// ([`next_guide_colour`]). Saved with the show but no undo step (`Command::is_view_aid`).
    GuideColour {
        #[serde(default)]
        value: Option<GuideColour>,
    },
    /// How every region on the route is warped.
    WarpKind {
        value: WarpKind,
    },
}

impl RouteProperty {
    pub(crate) fn current(&self, route: &OutputRoute) -> Self {
        match self {
            Self::Name { .. } => Self::Name {
                value: route.name.clone(),
            },
            Self::Size { .. } => Self::Size {
                width: route.width,
                height: route.height,
            },
            Self::Rotation { .. } => Self::Rotation {
                value: route.rotation,
            },
            Self::Scaling { .. } => Self::Scaling {
                value: route.scaling,
            },
            Self::RearProjection { .. } => Self::RearProjection {
                value: route.rear_projection,
            },
            Self::GuideColour { .. } => Self::GuideColour {
                value: route.guide_colour,
            },
            Self::WarpKind { .. } => Self::WarpKind { value: route.warp },
        }
    }

    pub(crate) fn write(&self, route: &mut OutputRoute) {
        match self {
            Self::Name { value } => route.name.clone_from(value),
            Self::Size { width, height } => {
                route.width = *width;
                route.height = *height;
            }
            Self::Rotation { value } => route.rotation = *value,
            Self::Scaling { value } => route.scaling = *value,
            Self::RearProjection { value } => route.rear_projection = *value,
            Self::GuideColour { value } => route.guide_colour = *value,
            Self::WarpKind { value } => route.warp = *value,
        }
    }
}

/// One editable property of a region.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RegionProperty {
    /// Where it is on its stage, in stage pixels from the top left; wholly inside the stage.
    Bounds {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        /// Its edge blends put back with the bounds (an undo of a resize that cut them); either
        /// way the widths are then cut to the new size.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blend: Option<EdgeBlend>,
    },
    /// The route it is sent to; `None`: none.
    Route { value: Option<RouteId> },
    /// How its edges blend; each width at most the side it runs across.
    Blend { value: EdgeBlend },
    /// How its picture is warped on its route, whole (a drag's step, a typed point, a reset);
    /// `None`: unwarped.
    Warp {
        #[serde(default)]
        value: Option<Warp>,
    },
    /// Its mesh splits across and down (each 1, 2, 4, 8, 16 or 32): the warp re-meshed as its
    /// route's kind draws it (`Warp::split`). Its undo is `Warp`.
    MeshSplits { columns: u8, rows: u8 },
}

impl RegionProperty {
    pub(crate) fn current(&self, region: &Region) -> Self {
        match self {
            Self::Bounds { .. } => Self::Bounds {
                x: region.x,
                y: region.y,
                width: region.width,
                height: region.height,
                blend: Some(region.blend),
            },
            Self::Route { .. } => Self::Route {
                value: region.route,
            },
            Self::Blend { .. } => Self::Blend {
                value: region.blend,
            },
            Self::Warp { .. } | Self::MeshSplits { .. } => Self::Warp {
                value: region.warp.clone(),
            },
        }
    }

    pub(crate) fn write(&self, region: &mut Region) {
        match self {
            Self::Bounds {
                x,
                y,
                width,
                height,
                blend,
            } => {
                region.x = *x;
                region.y = *y;
                region.width = *width;
                region.height = *height;
                if let Some(blend) = blend {
                    region.blend = *blend;
                }
                region.blend.clamp_to(*width, *height);
            }
            Self::Route { value } => region.route = *value,
            Self::Blend { value } => region.blend = *value,
            Self::Warp { value } => region.warp.clone_from(value),
            // Worked out against the route's kind where the command is applied.
            Self::MeshSplits { .. } => {}
        }
    }
}

/// The stacking order of stages that share a display, bottom first. A higher layer is on top;
/// on the same layer the stage whose name sorts first is on top (QLab 5 manual p. 227); the id
/// breaks a tie of both.
pub fn stack_order<'a>(stages: impl IntoIterator<Item = &'a Stage>) -> Vec<StageId> {
    let mut all: Vec<&Stage> = stages.into_iter().collect();
    all.sort_by(|a, b| {
        a.layer
            .cmp(&b.layer)
            .then_with(|| b.name.cmp(&a.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    all.into_iter().map(|s| s.id).collect()
}

#[cfg(test)]
mod tests {
    /// #842 V3: a display cut into parts: each part's edges, the parts tiling the display, and a
    /// split or a part that is not one.
    #[test]
    fn the_parts_of_a_display_tile_it_and_a_bad_part_is_none() {
        let part = |columns, rows, index| Partial {
            columns,
            rows,
            index,
        };
        assert_eq!(part(2, 1, 0).rect(3840, 1080), [0, 0, 1920, 1080]);
        assert_eq!(part(2, 1, 1).rect(3840, 1080), [1920, 0, 3840, 1080]);
        assert_eq!(part(1, 3, 1).rect(1920, 1080), [0, 360, 1920, 720]);
        // Two across, two down, in rows: top left, top right, bottom left, bottom right.
        assert_eq!(part(2, 2, 2).rect(1000, 800), [0, 400, 500, 800]);
        assert_eq!(part(2, 2, 1).rect(1000, 800), [500, 0, 1000, 400]);
        // A side that does not divide: edges shared, nothing left over.
        let widths: Vec<u32> = (0..3)
            .map(|i| {
                let [l, _, r, _] = part(3, 1, i).rect(1000, 10);
                r - l
            })
            .collect();
        assert_eq!(widths.iter().sum::<u32>(), 1000, "{widths:?}");
        for bad in [
            part(1, 1, 0),
            part(0, 2, 0),
            part(5, 1, 0),
            part(2, 5, 0),
            part(2, 2, 4),
            part(3, 1, 255),
        ] {
            assert!(bad.problem().is_some(), "{bad:?}");
            assert_eq!(bad.rect(640, 480), [0, 0, 640, 480], "the whole display");
        }
        assert!(part(4, 4, 15).problem().is_none());
    }

    use super::*;
    use uuid::Uuid;

    #[test]
    fn sizes_are_kept_within_one_to_the_largest_stage() {
        let mut s = Stage::new(StageId(Uuid::nil()), "S", 0, 99_999);
        assert_eq!((s.width, s.height), (1, MAX_STAGE_PIXELS));
        assert!(s.size_ok());
        s.width = 0;
        assert!(!s.size_ok());
        assert!(s.clamp_size());
        assert!(!s.clamp_size());
        assert_eq!(s.width, 1);
    }

    /// p. 227: a higher layer is on top; on one layer the name sorting first is on top.
    #[test]
    fn stages_stack_by_layer_then_name() {
        let st = |n: u128, name: &str, layer: u16| {
            let mut s = Stage::new(StageId(Uuid::from_u128(n)), name, 8, 8);
            s.layer = layer;
            s
        };
        let stages = [
            st(1, "Angelica", 100),
            st(2, "Mary", 99),
            st(3, "Eliza", 50),
            st(4, "Abraham", 99),
        ];
        let id = |n: u128| StageId(Uuid::from_u128(n));
        // Bottom to top.
        assert_eq!(stack_order(&stages), [id(3), id(2), id(4), id(1)]);
    }

    #[test]
    fn a_stage_without_keep_black_in_its_file_keeps_black_between_cues() {
        let s: Stage = serde_json::from_str(
            r#"{"id":"00000000-0000-0000-0000-000000000001","name":"S","width":1920,"height":1080}"#,
        )
        .unwrap();
        assert!(s.keep_black);
        let new = Stage::new(s.id, "S", 1920, 1080);
        assert!(new.keep_black, "a new stage keeps black too");
        assert_eq!(s.layer, DEFAULT_STAGE_LAYER);
    }
}
