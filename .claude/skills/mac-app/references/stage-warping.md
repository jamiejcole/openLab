# The stage editor's Warping tab (VID-08)

- `tabControl` switches Layout and Warping (`showTab`, `tabChosen`); the region table and the selected region are shared.
- Warping (`StageWarpingTab`; qlab-behaviour Q1170-Q1184; UI map `window.video-stage-editor.warping.demo`) shows its own box: the middle and the chosen point in route pixels from the route's centre (y up), mesh cells with power-of-two steppers, the two resets.
- Under it the route row (`routeLabel`, `kindPopup`, the gear `linkMenu`); `WarpCanvasView` in its own scroll view (sized by `layoutCanvas` from the route); `guidesPopup` at the foot beside the shared scale.
- `RegionRow.warp` is the region's raw warp, kept through `resizeStage`. `RegionWarp` and `WarpGesture` are the app's copy of core `video_warp.rs`'s map plus the drag, key and link edits; every point is held on the raster.
- A drag sends whole warps with one coalesce key (one undo step), folding steps while one is on its way; a linked point's partners on the route go in the same `transaction`. Keys and typed values are a step each.
- A region with no route shows `stageEditor.warp.noRoute` on the canvas and disables the box.
- Tests: `VideoSettingsTests` `testWarping*` (one per flow, real engine, V1 read back) and `testRegionWarpRules`. Scenario `video-stage-warping`.
